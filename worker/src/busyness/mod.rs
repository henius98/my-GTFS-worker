use std::borrow::Cow;

use chrono::{Datelike, Weekday};
use serde::{Deserialize, Serialize};
use worker::wasm_bindgen::JsValue;
use worker::{Cache, Context, Env, Method, Request, Response, Result, Url};

use crate::database;

const STATION_BUSYNESS_QUERY_SQL: &str = include_str!("sql/query.sql");
const SEGMENT_BUSYNESS_QUERY_SQL: &str = include_str!("sql/segments.sql");
const MAX_STOP_IDS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusynessKind {
  Stations,
  Segments,
  All,
}

impl BusynessKind {
  fn as_str(self) -> &'static str {
    match self {
      Self::Stations => "stations",
      Self::Segments => "segments",
      Self::All => "all",
    }
  }

  fn includes_stations(self) -> bool {
    matches!(self, Self::Stations | Self::All)
  }

  fn includes_segments(self) -> bool {
    matches!(self, Self::Segments | Self::All)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SegmentSort {
  BusyScore,
  Sequence,
}

impl SegmentSort {
  fn as_str(self) -> &'static str {
    match self {
      Self::BusyScore => "busy_score",
      Self::Sequence => "sequence",
    }
  }

  fn order_by_sql(self) -> &'static str {
    match self {
      Self::BusyScore => "seg.busy_score DESC, seg.utilization_pct DESC, seg.avg_daily_onboard_90d DESC, seg.route_id ASC, seg.direction_id ASC, seg.stop_sequence ASC",
      Self::Sequence => "seg.route_id ASC, seg.direction_id ASC, seg.stop_sequence ASC, seg.from_stop_id ASC, seg.to_stop_id ASC",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DayScope {
  All,
  Weekday,
  Weekend,
  Mon,
  Tue,
  Wed,
  Thu,
  Fri,
  Sat,
  Sun,
}

impl DayScope {
  fn parse(value: &str) -> Option<Self> {
    match value.trim().to_ascii_lowercase().as_str() {
      "all" => Some(Self::All),
      "weekday" => Some(Self::Weekday),
      "weekend" => Some(Self::Weekend),
      "mon" => Some(Self::Mon),
      "tue" => Some(Self::Tue),
      "wed" => Some(Self::Wed),
      "thu" => Some(Self::Thu),
      "fri" => Some(Self::Fri),
      "sat" => Some(Self::Sat),
      "sun" => Some(Self::Sun),
      _ => None,
    }
  }

  fn from_weekday(weekday: Weekday) -> Self {
    match weekday {
      Weekday::Mon => Self::Mon,
      Weekday::Tue => Self::Tue,
      Weekday::Wed => Self::Wed,
      Weekday::Thu => Self::Thu,
      Weekday::Fri => Self::Fri,
      Weekday::Sat => Self::Sat,
      Weekday::Sun => Self::Sun,
    }
  }

  fn as_str(self) -> &'static str {
    match self {
      Self::All => "all",
      Self::Weekday => "weekday",
      Self::Weekend => "weekend",
      Self::Mon => "mon",
      Self::Tue => "tue",
      Self::Wed => "wed",
      Self::Thu => "thu",
      Self::Fri => "fri",
      Self::Sat => "sat",
      Self::Sun => "sun",
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BusyLevel {
  Low,
  Moderate,
  High,
  VeryHigh,
}

impl BusyLevel {
  fn parse(value: &str) -> Option<Self> {
    match value.trim().to_ascii_lowercase().as_str() {
      "low" => Some(Self::Low),
      "moderate" => Some(Self::Moderate),
      "high" => Some(Self::High),
      "very_high" => Some(Self::VeryHigh),
      _ => None,
    }
  }

  fn as_str(self) -> &'static str {
    match self {
      Self::Low => "low",
      Self::Moderate => "moderate",
      Self::High => "high",
      Self::VeryHigh => "very_high",
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BusynessParams {
  kind: BusynessKind,
  day_scope: DayScope,
  stop_ids: Vec<String>,
  route_ids: Vec<String>,
  direction_id: Option<i64>,
  level: Option<BusyLevel>,
  sort: SegmentSort,
}

#[derive(Deserialize, Serialize)]
struct BusynessStation {
  stop_id: String,
  stop_name: Option<String>,
  route_id: Option<String>,
  stop_lat: Option<f64>,
  stop_lon: Option<f64>,
  source_station_code: String,
  busy_level: String,
  busy_score: i64,
  avg_daily_entries_30d: f64,
  avg_daily_exits_30d: f64,
  avg_daily_total_30d: f64,
  avg_daily_transfers_30d: f64,
  avg_daily_entries_90d: f64,
  avg_daily_exits_90d: f64,
  avg_daily_total_90d: f64,
  avg_daily_transfers_90d: f64,
  sample_days_30d: i64,
  sample_days_90d: i64,
  #[serde(skip_serializing)]
  data_as_of: String,
}

#[derive(Deserialize, Serialize)]
struct BusynessSegment {
  route_id: String,
  direction_id: i64,
  stop_sequence: i64,
  from_stop_id: String,
  from_stop_name: Option<String>,
  from_stop_lat: Option<f64>,
  from_stop_lon: Option<f64>,
  to_stop_id: String,
  to_stop_name: Option<String>,
  to_stop_lat: Option<f64>,
  to_stop_lon: Option<f64>,
  direction_headsign: String,
  busy_level: String,
  busy_score: i64,
  route_busy_score: i64,
  avg_daily_onboard_30d: f64,
  avg_daily_onboard_90d: f64,
  avg_train_load_30d: f64,
  avg_train_load_90d: f64,
  utilization_pct: f64,
  sample_days_30d: i64,
  sample_days_90d: i64,
  #[serde(skip_serializing)]
  data_as_of: String,
}

#[derive(Serialize)]
struct BusynessResponse {
  provider: String,
  day_scope: &'static str,
  data_as_of: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  stations: Option<Vec<BusynessStation>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  segments: Option<Vec<BusynessSegment>>,
}

fn parse_kind(value: &str) -> Option<BusynessKind> {
  match value.trim().to_ascii_lowercase().as_str() {
    "stations" => Some(BusynessKind::Stations),
    "segments" => Some(BusynessKind::Segments),
    "all" => Some(BusynessKind::All),
    _ => None,
  }
}

fn parse_sort(value: &str) -> Option<SegmentSort> {
  match value.trim().to_ascii_lowercase().as_str() {
    "busy_score" => Some(SegmentSort::BusyScore),
    "sequence" => Some(SegmentSort::Sequence),
    _ => None,
  }
}

fn parse_direction_id(value: &str) -> Option<i64> {
  match value.trim() {
    "0" => Some(0),
    "1" => Some(1),
    _ => None,
  }
}

fn parse_params(url: &Url, max_routes: usize) -> std::result::Result<BusynessParams, (u16, Cow<'static, str>)> {
  const INVALID_KIND: &str = "Invalid kind; expected stations, segments, or all";
  const INVALID_DAY: &str = "Invalid day; expected all, weekday, weekend, or mon..sun";
  const INVALID_DATE: &str = "Invalid date; expected YYYY-MM-DD or YYYYMMDD";
  const INVALID_STOP_ID: &str = "Expected at most one stop_id parameter with non-empty comma-separated stop IDs";
  const INVALID_ROUTE_ID: &str = "Expected at most one route_id parameter with non-empty comma-separated route IDs";
  const INVALID_DIRECTION: &str = "Invalid direction_id; expected 0 or 1";
  const INVALID_LEVEL: &str = "Invalid level; expected low, moderate, high, or very_high";
  const INVALID_SORT: &str = "Invalid sort; expected busy_score or sequence";

  let mut kind: Option<BusynessKind> = None;
  let mut day_scope: Option<DayScope> = None;
  let mut has_day = false;
  let mut has_date = false;
  let mut stop_ids: Option<Vec<String>> = None;
  let mut route_ids: Option<Vec<String>> = None;
  let mut direction_id: Option<i64> = None;
  let mut level: Option<BusyLevel> = None;
  let mut sort: Option<SegmentSort> = None;

  for (key, value) in url.query_pairs() {
    match key.as_ref() {
      "kind" => {
        if kind.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one kind")));
        }
        kind = Some(parse_kind(&value).ok_or((400, Cow::Borrowed(INVALID_KIND)))?);
      }
      "day" => {
        if has_day {
          return Err((400, Cow::Borrowed("Expected at most one day")));
        }
        has_day = true;
        day_scope = Some(DayScope::parse(&value).ok_or((400, Cow::Borrowed(INVALID_DAY)))?);
      }
      "date" => {
        if has_date {
          return Err((400, Cow::Borrowed("Expected at most one date")));
        }
        has_date = true;
        let parsed = crate::parse_date(&value).ok_or((400, Cow::Borrowed(INVALID_DATE)))?;
        day_scope = Some(DayScope::from_weekday(parsed.weekday()));
      }
      "stop_id" => {
        if stop_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_STOP_ID)));
        }
        stop_ids = Some(crate::parse_csv_ids(&value, MAX_STOP_IDS, INVALID_STOP_ID, "stop_id")?);
      }
      "route_id" => {
        if route_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_ROUTE_ID)));
        }
        route_ids = Some(crate::parse_csv_ids(&value, max_routes, INVALID_ROUTE_ID, "route_id")?);
      }
      "direction_id" => {
        if direction_id.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one direction_id")));
        }
        direction_id = Some(parse_direction_id(&value).ok_or((400, Cow::Borrowed(INVALID_DIRECTION)))?);
      }
      "level" => {
        if level.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one level")));
        }
        level = Some(BusyLevel::parse(&value).ok_or((400, Cow::Borrowed(INVALID_LEVEL)))?);
      }
      "sort" => {
        if sort.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one sort")));
        }
        sort = Some(parse_sort(&value).ok_or((400, Cow::Borrowed(INVALID_SORT)))?);
      }
      _ => return Err((400, Cow::Borrowed("Unexpected query parameter; expected kind, day, date, stop_id, route_id, direction_id, level, and/or sort"))),
    }
  }

  if has_day && has_date {
    return Err((400, Cow::Borrowed("Cannot specify both day and date parameters")));
  }

  let resolved_kind = kind.unwrap_or(BusynessKind::Stations);
  let resolved_sort = sort.unwrap_or(SegmentSort::BusyScore);

  if direction_id.is_some() && !resolved_kind.includes_segments() {
    return Err((400, Cow::Borrowed("direction_id is only supported when kind=segments or kind=all")));
  }
  if resolved_sort == SegmentSort::Sequence && !resolved_kind.includes_segments() {
    return Err((400, Cow::Borrowed("sort=sequence is only supported when kind=segments or kind=all")));
  }

  Ok(BusynessParams {
    kind: resolved_kind,
    day_scope: day_scope.unwrap_or(DayScope::All),
    stop_ids: stop_ids.unwrap_or_default(),
    route_ids: route_ids.unwrap_or_default(),
    direction_id,
    level,
    sort: resolved_sort,
  })
}

fn canonical_cache_key(url: &Url, provider: &str, params: &BusynessParams) -> String {
  let mut cache_url = crate::canonical_cache_url(url, provider, "busyness");
  {
    let mut query = cache_url.query_pairs_mut();
    query.append_pair("kind", params.kind.as_str());
    query.append_pair("day", params.day_scope.as_str());
    if !params.stop_ids.is_empty() {
      query.append_pair("stop_id", &params.stop_ids.join(","));
    }
    if !params.route_ids.is_empty() {
      query.append_pair("route_id", &params.route_ids.join(","));
    }
    if let Some(direction_id) = params.direction_id {
      query.append_pair("direction_id", &direction_id.to_string());
    }
    if let Some(level) = params.level {
      query.append_pair("level", level.as_str());
    }
    if params.kind.includes_segments() && params.sort != SegmentSort::BusyScore {
      query.append_pair("sort", params.sort.as_str());
    }
  }
  cache_url.to_string()
}

fn append_common_filters(params: &BusynessParams, stop_filter_sql: fn(usize) -> String, route_col_sql: &str) -> Result<(String, Vec<JsValue>)> {
  let mut extra_filters = String::new();
  let mut bind_values = vec![JsValue::from_str(params.day_scope.as_str())];

  if !params.stop_ids.is_empty() {
    bind_values.push(JsValue::from_str(&serde_json::to_string(&params.stop_ids)?));
    extra_filters.push_str(&stop_filter_sql(bind_values.len()));
  }
  if !params.route_ids.is_empty() {
    bind_values.push(JsValue::from_str(&serde_json::to_string(&params.route_ids)?));
    extra_filters.push_str(&format!("\n  AND {route_col_sql} IN (SELECT value FROM json_each(?{}))", bind_values.len()));
  }
  Ok((extra_filters, bind_values))
}

fn append_level_filter(params: &BusynessParams, table_alias: &str, extra_filters: &mut String, bind_values: &mut Vec<JsValue>) {
  if let Some(level) = params.level {
    bind_values.push(JsValue::from_str(level.as_str()));
    extra_filters.push_str(&format!("\n  AND {table_alias}.busy_level = ?{}", bind_values.len()));
  }
}

fn build_station_query(params: &BusynessParams) -> Result<(String, Vec<JsValue>)> {
  let (mut extra_filters, mut bind_values) = append_common_filters(params, |idx| format!("\n  AND sb.stop_id IN (SELECT value FROM json_each(?{idx}))"), "COALESCE(sb.route_id, s.route_id)")?;
  append_level_filter(params, "sb", &mut extra_filters, &mut bind_values);

  let sql = STATION_BUSYNESS_QUERY_SQL.replace("__EXTRA_FILTERS__", &extra_filters);
  Ok((sql, bind_values))
}

fn build_segment_query(params: &BusynessParams) -> Result<(String, Vec<JsValue>)> {
  let (mut extra_filters, mut bind_values) =
    append_common_filters(params, |idx| format!("\n  AND (seg.from_stop_id IN (SELECT value FROM json_each(?{idx})) OR seg.to_stop_id IN (SELECT value FROM json_each(?{idx})))"), "seg.route_id")?;
  if let Some(direction_id) = params.direction_id {
    bind_values.push(JsValue::from_f64(direction_id as f64));
    extra_filters.push_str(&format!("\n  AND seg.direction_id = ?{}", bind_values.len()));
  }
  append_level_filter(params, "seg", &mut extra_filters, &mut bind_values);

  let sql = SEGMENT_BUSYNESS_QUERY_SQL.replace("__EXTRA_FILTERS__", &extra_filters).replace("__ORDER_BY__", params.sort.order_by_sql());
  Ok((sql, bind_values))
}

pub async fn handle(req: &Request, env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  if req.method() != Method::Get {
    return crate::method_not_allowed("GET", true);
  }

  let max_routes = crate::map_max_routes(env)?;
  let params = match parse_params(url, max_routes) {
    Ok(params) => params,
    Err((status, message)) => return crate::json_error(status, &message),
  };

  let has_stations = crate::data::schema::has_column(provider, "station_busyness", "stop_id");
  let has_segments = crate::data::schema::has_column(provider, "segment_busyness", "route_id");
  if (params.kind.includes_stations() && !has_stations) || (params.kind.includes_segments() && !has_segments) {
    return crate::json_error(404, "Busyness data is not available for this provider");
  }

  let cache_control = crate::api_cache_control(env)?;
  let cache_key = canonical_cache_key(url, provider, &params);
  if let Ok(Some(response)) = Cache::default().get(&cache_key, false).await {
    let headers = response.headers().clone();
    headers.set("Cache-Control", &cache_control)?;
    return Ok(response.with_headers(headers));
  }

  let db = match database::for_provider(env, provider, "busyness") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };

  let (data_as_of, stations, segments) = match params.kind {
    BusynessKind::Stations => {
      let (sql, bind_values) = build_station_query(&params)?;
      let stmt = db.prepare(&sql).bind(&bind_values)?;
      let result = db.all("station_busyness", &stmt).await?;
      if !result.success() {
        return crate::json_error(503, "Busyness data is unavailable");
      }
      let stations = result.results::<BusynessStation>()?;
      let as_of = stations.first().map(|row| row.data_as_of.clone());
      (as_of, Some(stations), None)
    }
    BusynessKind::Segments => {
      let (sql, bind_values) = build_segment_query(&params)?;
      let stmt = db.prepare(&sql).bind(&bind_values)?;
      let result = db.all("segment_busyness", &stmt).await?;
      if !result.success() {
        return crate::json_error(503, "Busyness data is unavailable");
      }
      let segments = result.results::<BusynessSegment>()?;
      let as_of = segments.first().map(|row| row.data_as_of.clone());
      (as_of, None, Some(segments))
    }
    BusynessKind::All => {
      let (station_sql, station_binds) = build_station_query(&params)?;
      let (segment_sql, segment_binds) = build_segment_query(&params)?;
      let station_stmt = db.prepare(&station_sql).bind(&station_binds)?;
      let segment_stmt = db.prepare(&segment_sql).bind(&segment_binds)?;
      let mut results = db.batch(vec![("station_busyness", station_stmt), ("segment_busyness", segment_stmt)]).await?.into_iter();
      let station_res = results.next().ok_or_else(|| worker::Error::RustError("Missing station_busyness result".into()))?;
      let segment_res = results.next().ok_or_else(|| worker::Error::RustError("Missing segment_busyness result".into()))?;
      if !station_res.success() || !segment_res.success() {
        return crate::json_error(503, "Busyness data is unavailable");
      }
      let stations = station_res.results::<BusynessStation>()?;
      let segments = segment_res.results::<BusynessSegment>()?;
      let as_of = stations.first().map(|row| row.data_as_of.clone()).or_else(|| segments.first().map(|row| row.data_as_of.clone()));
      (as_of, Some(stations), Some(segments))
    }
  };

  let payload = BusynessResponse { provider: provider.to_ascii_lowercase(), day_scope: params.day_scope.as_str(), data_as_of, stations, segments };
  let mut response = Response::from_json(&payload)?;
  crate::cache_response(&ctx, cache_key, &mut response, &cache_control)?;
  Ok(response)
}

#[cfg(test)]
#[path = "../../../test/unit/worker/busyness/mod.rs"]
mod tests;
