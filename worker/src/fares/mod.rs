use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use worker::{Cache, Context, Date, Env, Method, Request, Response, Result, Url};

use crate::{ServiceDate, database};

pub(crate) mod custom;
pub(crate) mod gtfs_v2;
pub(crate) mod timetable;

const MAX_STOP_IDS: usize = 50;
const MAX_TAXONOMY_IDS: usize = 20;
static CACHE_EPOCH_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FareBackend {
  GtfsV2,
  Timetable,
  Custom,
}

impl FareBackend {
  pub(crate) fn source_label(self) -> &'static str {
    match self {
      Self::GtfsV2 => "gtfs_v2",
      Self::Timetable => "timetable",
      Self::Custom => "custom",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FaresParams {
  pub(crate) from_stop_ids: Vec<String>,
  pub(crate) to_stop_ids: Vec<String>,
  pub(crate) route_ids: Vec<String>,
  pub(crate) rider_categories: Vec<String>,
  pub(crate) fare_media: Vec<String>,
  pub(crate) operator_id: Option<String>,
  pub(crate) date: Option<ServiceDate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FareRiderCategory {
  pub(crate) id: String,
  pub(crate) name: Option<String>,
  pub(crate) is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FareMedia {
  pub(crate) id: String,
  pub(crate) name: Option<String>,
  #[serde(rename = "type")]
  pub(crate) media_type: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct FareItem {
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) operator_id: Option<String>,
  pub(crate) route_id: Option<String>,
  pub(crate) from_stop_id: Option<String>,
  pub(crate) to_stop_id: Option<String>,
  pub(crate) amount: f64,
  pub(crate) currency: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) rider_category: Option<FareRiderCategory>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) fare_media: Option<FareMedia>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(crate) bus_type: Option<String>,
}

#[derive(Serialize)]
struct FaresResponse {
  provider: String,
  source: &'static str,
  fares: Vec<FareItem>,
}

pub(crate) fn round_currency(value: f64) -> f64 {
  let rounded = (value * 100.0).round() / 100.0;
  if rounded == 0.0 { 0.0 } else { rounded }
}

pub(crate) fn resolve_backend(provider: &str) -> Option<FareBackend> {
  if crate::data::schema::has_gtfs_v2_fares(provider) {
    Some(FareBackend::GtfsV2)
  } else if crate::data::schema::is_timetable_schema(provider) {
    Some(FareBackend::Timetable)
  } else if crate::data::schema::has_custom_fares(provider) {
    Some(FareBackend::Custom)
  } else {
    None
  }
}

pub(crate) fn canonical_unfiltered_cache_key(url: &Url, provider: &str) -> String {
  crate::canonical_cache_url(url, provider, "fares").to_string()
}

fn cache_epoch_key(url: &Url, provider: &str) -> String {
  let mut cache_url = crate::canonical_cache_url(url, provider, "fares");
  cache_url.query_pairs_mut().append_pair("_cache_epoch", "1");
  cache_url.to_string()
}

async fn read_cache_epoch(url: &Url, provider: &str) -> Option<String> {
  let response = Cache::default().get(cache_epoch_key(url, provider), false).await.ok()??;
  response.headers().get("ETag").ok().flatten().filter(|value| !value.is_empty())
}

pub(crate) async fn bump_cache_epoch(url: &Url, provider: &str, cache_control: &str) {
  let epoch = format!("{}-{}", Date::now().as_millis(), CACHE_EPOCH_SEQ.fetch_add(1, Ordering::Relaxed));
  if let Ok(mut response) = Response::empty()
    && response.headers_mut().set("Cache-Control", cache_control).is_ok()
    && response.headers_mut().set("ETag", &epoch).is_ok()
  {
    let _ = Cache::default().put(cache_epoch_key(url, provider), response).await;
  }
  crate::purge_cache_keys(vec![canonical_unfiltered_cache_key(url, provider)]).await;
}

pub(crate) fn canonical_cache_key(url: &Url, provider: &str, params: &FaresParams) -> String {
  let mut cache_url = crate::canonical_cache_url(url, provider, "fares");
  {
    let mut query = cache_url.query_pairs_mut();
    if let Some(operator_id) = params.operator_id.as_deref() {
      query.append_pair("operator_id", operator_id);
    }
    if let Some(date) = params.date {
      query.append_pair("date", &date.yyyymmdd.to_string());
    }
    if !params.from_stop_ids.is_empty() {
      query.append_pair("from_stop_id", &params.from_stop_ids.join(","));
    }
    if !params.to_stop_ids.is_empty() {
      query.append_pair("to_stop_id", &params.to_stop_ids.join(","));
    }
    if !params.route_ids.is_empty() {
      query.append_pair("route_id", &params.route_ids.join(","));
    }
    if !params.rider_categories.is_empty() {
      query.append_pair("rider_category", &params.rider_categories.join(","));
    }
    if !params.fare_media.is_empty() {
      query.append_pair("fare_media", &params.fare_media.join(","));
    }
  }
  cache_url.to_string()
}

pub(crate) fn parse_params(url: &Url, max_routes: usize, backend: FareBackend) -> std::result::Result<FaresParams, (u16, Cow<'static, str>)> {
  const INVALID_FROM_STOP: &str = "Expected at most one from_stop_id parameter with non-empty comma-separated stop IDs";
  const INVALID_TO_STOP: &str = "Expected at most one to_stop_id parameter with non-empty comma-separated stop IDs";
  const INVALID_ROUTE_ID: &str = "Expected at most one route_id parameter with non-empty comma-separated route IDs";
  const INVALID_RIDER_CATEGORY: &str = "Expected at most one rider_category parameter with non-empty comma-separated IDs";
  const INVALID_FARE_MEDIA: &str = "Expected at most one fare_media parameter with non-empty comma-separated IDs";
  const INVALID_OPERATOR_ID: &str = "Expected at most one non-empty operator_id parameter";
  const INVALID_DATE: &str = "Invalid date; expected YYYY-MM-DD or YYYYMMDD";

  let allow_timetable_filters = backend == FareBackend::Timetable;
  let mut from_stop_ids: Option<Vec<String>> = None;
  let mut to_stop_ids: Option<Vec<String>> = None;
  let mut route_ids: Option<Vec<String>> = None;
  let mut rider_categories: Option<Vec<String>> = None;
  let mut fare_media: Option<Vec<String>> = None;
  let mut operator_id: Option<String> = None;
  let mut date: Option<ServiceDate> = None;

  for (key, value) in url.query_pairs() {
    match key.as_ref() {
      "from_stop_id" => {
        if from_stop_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_FROM_STOP)));
        }
        from_stop_ids = Some(crate::parse_csv_ids(&value, MAX_STOP_IDS, INVALID_FROM_STOP, "from_stop_id")?);
      }
      "to_stop_id" => {
        if to_stop_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_TO_STOP)));
        }
        to_stop_ids = Some(crate::parse_csv_ids(&value, MAX_STOP_IDS, INVALID_TO_STOP, "to_stop_id")?);
      }
      "route_id" => {
        if route_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_ROUTE_ID)));
        }
        route_ids = Some(crate::parse_csv_ids(&value, max_routes, INVALID_ROUTE_ID, "route_id")?);
      }
      "rider_category" => {
        if rider_categories.is_some() {
          return Err((400, Cow::Borrowed(INVALID_RIDER_CATEGORY)));
        }
        let mut parsed = crate::parse_csv_ids(&value, MAX_TAXONOMY_IDS, INVALID_RIDER_CATEGORY, "rider_category")?.into_iter().map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>();
        parsed.sort();
        parsed.dedup();
        rider_categories = Some(parsed);
      }
      "fare_media" => {
        if fare_media.is_some() {
          return Err((400, Cow::Borrowed(INVALID_FARE_MEDIA)));
        }
        let mut parsed = crate::parse_csv_ids(&value, MAX_TAXONOMY_IDS, INVALID_FARE_MEDIA, "fare_media")?.into_iter().map(|s| s.to_ascii_lowercase()).collect::<Vec<_>>();
        parsed.sort();
        parsed.dedup();
        fare_media = Some(parsed);
      }
      "operator_id" if allow_timetable_filters => {
        if operator_id.is_some() {
          return Err((400, Cow::Borrowed(INVALID_OPERATOR_ID)));
        }
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.len() > crate::MAX_IDENTIFIER_BYTES {
          return Err((400, Cow::Borrowed(INVALID_OPERATOR_ID)));
        }
        operator_id = Some(trimmed.to_owned());
      }
      "date" if allow_timetable_filters => {
        if date.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one date")));
        }
        let parsed = crate::parse_date(&value).ok_or((400, Cow::Borrowed(INVALID_DATE)))?;
        date = Some(ServiceDate::from_naive_date(parsed));
      }
      _ => {
        let message = if allow_timetable_filters {
          "Unexpected query parameter; expected from_stop_id, to_stop_id, route_id, rider_category, fare_media, operator_id, and/or date"
        } else {
          "Unexpected query parameter; expected from_stop_id, to_stop_id, route_id, rider_category, and/or fare_media"
        };
        return Err((400, Cow::Borrowed(message)));
      }
    }
  }

  let from_stop_ids = from_stop_ids.unwrap_or_default();
  let to_stop_ids = to_stop_ids.unwrap_or_default();
  let route_ids = route_ids.unwrap_or_default();

  if backend == FareBackend::GtfsV2 && from_stop_ids.is_empty() && to_stop_ids.is_empty() && route_ids.is_empty() {
    return Err((400, Cow::Borrowed("At least one of from_stop_id, to_stop_id, or route_id is required for this provider")));
  }

  Ok(FaresParams { from_stop_ids, to_stop_ids, route_ids, rider_categories: rider_categories.unwrap_or_default(), fare_media: fare_media.unwrap_or_default(), operator_id, date })
}

async fn handle_get(env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  let Some(backend) = resolve_backend(provider) else {
    return crate::json_error(404, "Fare data is not available for this provider");
  };

  let max_routes = crate::map_max_routes(env)?;
  let params = match parse_params(url, max_routes, backend) {
    Ok(params) => params,
    Err((status, message)) => return crate::json_error(status, &message),
  };

  let cache_control = crate::api_cache_control(env)?;
  let mut cache_key = canonical_cache_key(url, provider, &params);
  if let Some(epoch) = read_cache_epoch(url, provider).await {
    let sep = if cache_key.contains('?') { '&' } else { '?' };
    cache_key.push_str(&format!("{sep}_v={epoch}"));
  }
  if let Ok(Some(response)) = Cache::default().get(&cache_key, false).await {
    let headers = response.headers().clone();
    headers.set("Cache-Control", &cache_control)?;
    return Ok(response.with_headers(headers));
  }

  let db = match database::for_provider(env, provider, "fares") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };

  let max_rows = crate::max_rows(env)? as usize;
  let fares = match backend {
    FareBackend::GtfsV2 => match gtfs_v2::query(&db, &params, max_rows).await? {
      Some(fares) => fares,
      None => return crate::json_error(503, "Fare data is unavailable"),
    },
    FareBackend::Timetable => match timetable::query(&db, &params, max_rows).await? {
      Some(fares) => fares,
      None => return crate::json_error(503, "Fare data is unavailable"),
    },
    FareBackend::Custom => match custom::query(&db, &params, max_rows).await? {
      Some(fares) => fares,
      None => return crate::json_error(503, "Fare data is unavailable"),
    },
  };

  let payload = FaresResponse { provider: provider.to_ascii_lowercase(), source: backend.source_label(), fares };
  let mut response = Response::from_json(&payload)?;
  crate::cache_response(&ctx, cache_key, &mut response, &cache_control)?;
  Ok(response)
}

pub async fn handle(req: &mut Request, env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  match req.method() {
    Method::Get => handle_get(env, ctx, url, provider).await,
    Method::Put => custom::handle_put(req, env, url, provider).await,
    _ => crate::method_not_allowed("GET, PUT", true),
  }
}

#[cfg(test)]
#[path = "../../../test/unit/worker/fares/mod.rs"]
mod tests;
