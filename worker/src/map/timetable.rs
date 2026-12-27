use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use worker::wasm_bindgen::JsValue;
use worker::{Context, D1PreparedStatement, Env, Response, Result, Url};

use crate::database::{self, ProviderDb};

use super::{
  Feature, FeatureCollection, FeatureProperties, Geometry, MapParams, RouteCacheScope, ServiceDate, cache_and_merge_routes, coordinates, lookup_cached_routes, lookup_single_cached_route, take_result,
};

const TIMETABLE_ROUTES_SQL: &str = include_str!("sql/timetable_routes.sql");
const TIMETABLE_ROUTE_STOPS_SQL: &str = include_str!("sql/timetable_route_stops.sql");
const TIMETABLE_DEPARTURES_SQL: &str = include_str!("sql/timetable_departures.sql");

#[derive(Deserialize)]
pub(super) struct TimetableRouteRow {
  pub(super) operator_id: String,
  pub(super) route_id: String,
  pub(super) route_short_name: Option<String>,
  pub(super) route_long_name: Option<String>,
  pub(super) route_color: Option<String>,
  pub(super) duration_mins: Option<i64>,
  pub(super) has_active_departures: i64,
}

#[derive(Deserialize)]
pub(super) struct TimetableRouteStopRow {
  pub(super) operator_id: String,
  pub(super) route_id: String,
  pub(super) stop_sequence: i64,
  pub(super) stop_id: String,
  pub(super) offset_mins: Option<i64>,
  pub(super) stop_name: Option<String>,
  pub(super) lat: Option<f64>,
  pub(super) lng: Option<f64>,
}

#[derive(Deserialize)]
pub(super) struct TimetableDepartureRow {
  pub(super) operator_id: String,
  pub(super) route_id: String,
  pub(super) departure_id: String,
  pub(super) departure_time: String,
  pub(super) arrival_time: Option<String>,
  pub(super) duration_mins: Option<i64>,
}

struct TimetableData {
  routes: Vec<TimetableRouteRow>,
  route_stops: Vec<TimetableRouteStopRow>,
  departures: Vec<TimetableDepartureRow>,
}

enum TimetableQueryOutcome {
  Empty,
  Active(TimetableData),
  NoActiveTrips,
  NotFound,
}

pub(super) fn add_minutes_to_time(time: &str, offset_mins: i64) -> Option<String> {
  if offset_mins < 0 {
    return None;
  }
  let mut parts = time.trim().split(':');
  let hours: i64 = parts.next()?.parse().ok()?;
  let minutes: i64 = parts.next()?.parse().ok()?;
  let seconds: i64 = parts.next()?.parse().ok()?;
  if parts.next().is_some() || !(0..60).contains(&minutes) || !(0..60).contains(&seconds) || hours < 0 {
    return None;
  }
  let total_secs = hours.checked_mul(3600)?.checked_add(minutes * 60 + seconds)?.checked_add(offset_mins.checked_mul(60)?)?;
  let out_hours = total_secs / 3600;
  let out_minutes = (total_secs % 3600) / 60;
  let out_seconds = total_secs % 60;
  Some(format!("{out_hours:02}:{out_minutes:02}:{out_seconds:02}"))
}

pub(super) fn render_filter_clause(table: &str, has_operator: bool, has_routes: bool, leading_and: bool) -> String {
  let mut conditions = Vec::with_capacity(2);
  let mut param_idx = 1usize;
  if has_operator {
    conditions.push(format!("{table}.operator_id = ?{param_idx}"));
    param_idx += 1;
  }
  if has_routes {
    conditions.push(format!("{table}.route_id IN (SELECT value FROM json_each(?{param_idx}))"));
  }
  if conditions.is_empty() {
    String::new()
  } else if leading_and {
    format!("  AND {}", conditions.join("\n  AND "))
  } else {
    format!("WHERE {}", conditions.join("\n  AND "))
  }
}

fn render_date_sql(template: &str, date: ServiceDate) -> String {
  template.replace("__WEEKDAY__", date.weekday).replace("__DATE__", &date.yyyymmdd.to_string())
}

fn prepare_filtered_stmt(db: &ProviderDb, sql: &str, params: &[JsValue]) -> Result<D1PreparedStatement> {
  let stmt = db.prepare(sql);
  if params.is_empty() { Ok(stmt) } else { stmt.bind(params) }
}

pub(super) fn build_timetable_features<'a>(
  routes: &'a [TimetableRouteRow],
  route_stops: Vec<TimetableRouteStopRow>,
  departures: Vec<TimetableDepartureRow>,
  include_departure_times: bool,
  include_trip_ids: bool,
) -> Vec<Feature<'a>> {
  let mut stops_by_route: BTreeMap<(String, String), Vec<TimetableRouteStopRow>> = BTreeMap::new();
  for stop in route_stops {
    stops_by_route.entry((stop.operator_id.clone(), stop.route_id.clone())).or_default().push(stop);
  }

  let mut deps_by_route: BTreeMap<(String, String), Vec<TimetableDepartureRow>> = BTreeMap::new();
  for dep in departures {
    deps_by_route.entry((dep.operator_id.clone(), dep.route_id.clone())).or_default().push(dep);
  }

  let mut route_features = Vec::new();
  let mut stop_features = Vec::new();

  for route in routes {
    if route.has_active_departures == 0 {
      continue;
    }
    let key = (route.operator_id.clone(), route.route_id.clone());
    let Some(stops) = stops_by_route.get(&key) else {
      continue;
    };
    let Some(deps) = deps_by_route.get(&key) else {
      continue;
    };
    if deps.is_empty() {
      continue;
    }

    let mut segments: Vec<[[f64; 2]; 2]> = Vec::new();
    let mut seen_segments: BTreeSet<(String, String)> = BTreeSet::new();
    let mut prev_mappable: Option<(&str, [f64; 2])> = None;

    for stop in stops {
      let Some(pos) = coordinates(stop.lat, stop.lng) else {
        continue;
      };
      if let Some((prev_id, prev_pos)) = prev_mappable
        && prev_id != stop.stop_id
      {
        let edge_key = if prev_id < stop.stop_id.as_str() { (prev_id.to_owned(), stop.stop_id.clone()) } else { (stop.stop_id.clone(), prev_id.to_owned()) };
        if seen_segments.insert(edge_key) {
          segments.push([prev_pos, pos]);
        }
      }
      prev_mappable = Some((stop.stop_id.as_str(), pos));
    }

    if !segments.is_empty() {
      route_features.push(Feature {
        kind: "Feature",
        geometry: Geometry::MultiLineString(segments),
        properties: FeatureProperties::SegmentRoute {
          operator_id: Some(route.operator_id.clone()),
          route_id: route.route_id.clone(),
          geometry_source: "stop_sequence",
          route_short_name: route.route_short_name.as_deref(),
          route_long_name: route.route_long_name.as_deref(),
          route_color: route.route_color.as_deref(),
        },
      });
    }

    let min_seq = stops.first().map(|s| s.stop_sequence).unwrap_or(1);
    let max_seq = stops.last().map(|s| s.stop_sequence).unwrap_or(min_seq);

    for stop in stops {
      let Some(pos) = coordinates(stop.lat, stop.lng) else {
        continue;
      };
      let mut arrivals = Vec::with_capacity(deps.len());
      let mut departure_list = Vec::with_capacity(deps.len());
      let mut trip_ids = Vec::with_capacity(deps.len());

      for dep in deps {
        let computed_time = if stop.stop_sequence == min_seq {
          Some(dep.departure_time.clone())
        } else if stop.stop_sequence == max_seq && max_seq > min_seq {
          dep
            .arrival_time
            .clone()
            .or_else(|| stop.offset_mins.and_then(|m| add_minutes_to_time(&dep.departure_time, m)))
            .or_else(|| dep.duration_mins.or(route.duration_mins).and_then(|m| add_minutes_to_time(&dep.departure_time, m)))
        } else {
          stop.offset_mins.and_then(|m| add_minutes_to_time(&dep.departure_time, m))
        };

        if let Some(time) = computed_time {
          arrivals.push(time.clone());
          departure_list.push(time);
          if include_trip_ids {
            trip_ids.push(dep.departure_id.clone());
          }
        }
      }

      let arrival_times = (!arrivals.is_empty()).then(|| arrivals.join(", "));
      let departure_times = if include_departure_times { (!departure_list.is_empty()).then(|| departure_list.join(", ")) } else { None };
      stop_features.push(Feature {
        kind: "Feature",
        geometry: Geometry::Point(pos),
        properties: FeatureProperties::Stop {
          operator_id: Some(route.operator_id.clone()),
          route_id: route.route_id.clone(),
          stop_id: stop.stop_id.clone(),
          stop_name: stop.stop_name.clone(),
          trip_ids: (include_trip_ids && !trip_ids.is_empty()).then_some(trip_ids),
          arrival_times,
          departure_times,
        },
      });
    }
  }

  route_features.extend(stop_features);
  route_features
}

async fn query_timetable(db: &ProviderDb, operator_id: Option<&str>, route_ids: &[String], date: ServiceDate) -> Result<Option<TimetableQueryOutcome>> {
  let has_operator = operator_id.is_some();
  let has_routes = !route_ids.is_empty();
  let mut params = Vec::with_capacity(2);
  if let Some(op) = operator_id {
    params.push(JsValue::from_str(op));
  }
  if has_routes {
    params.push(JsValue::from_str(&serde_json::to_string(route_ids)?));
  }

  let routes_sql = render_date_sql(TIMETABLE_ROUTES_SQL, date).replace("__FILTER_CLAUSE__", &render_filter_clause("routes", has_operator, has_routes, false));
  let routes_stmt = prepare_filtered_stmt(db, &routes_sql, &params)?;
  let routes_result = db.all("timetable_routes", &routes_stmt).await?;
  if !routes_result.success() {
    return Ok(None);
  }
  let routes = routes_result.results::<TimetableRouteRow>()?;
  let is_filtered = has_operator || has_routes;
  if routes.is_empty() {
    return Ok(Some(if is_filtered { TimetableQueryOutcome::NotFound } else { TimetableQueryOutcome::Empty }));
  }

  if !routes.iter().any(|r| r.has_active_departures != 0) {
    return Ok(Some(if is_filtered { TimetableQueryOutcome::NoActiveTrips } else { TimetableQueryOutcome::Empty }));
  }

  let route_stops_sql = TIMETABLE_ROUTE_STOPS_SQL.replace("__FILTER_CLAUSE__", &render_filter_clause("route_stops", has_operator, has_routes, false));
  let departures_sql = render_date_sql(TIMETABLE_DEPARTURES_SQL, date).replace("__AND_FILTER_CLAUSE__", &render_filter_clause("departures", has_operator, has_routes, true));
  let statements = vec![("timetable_route_stops", prepare_filtered_stmt(db, &route_stops_sql, &params)?), ("timetable_departures", prepare_filtered_stmt(db, &departures_sql, &params)?)];
  let mut batch = db.batch(statements).await?.into_iter();
  let stops_result = take_result(&mut batch, "timetable_route_stops")?;
  let departures_result = take_result(&mut batch, "timetable_departures")?;
  if !stops_result.success() || !departures_result.success() {
    return Ok(None);
  }

  Ok(Some(TimetableQueryOutcome::Active(TimetableData { routes, route_stops: stops_result.results::<TimetableRouteStopRow>()?, departures: departures_result.results::<TimetableDepartureRow>()? })))
}

pub(super) async fn handle(env: &Env, ctx: Context, url: &Url, provider: &str, params: MapParams, cache_control: String) -> Result<Response> {
  let MapParams { operator_id, route_ids, date } = params;
  let include_departure_times = crate::data::schema::include_map_departure_times(provider);

  let scope = RouteCacheScope { url, provider, operator_id: operator_id.as_deref(), date };
  if route_ids.len() > 1 {
    let db = match database::for_provider(env, provider, "map") {
      Ok(db) => db,
      Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
    };

    let (features_by_route, missing_route_ids) = lookup_cached_routes(&scope, &route_ids).await;
    let mut fetched_by_route: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    let mut has_inactive_route = false;

    if !missing_route_ids.is_empty() {
      match query_timetable(&db, operator_id.as_deref(), &missing_route_ids, date).await? {
        None => return crate::json_error(503, "Map data is unavailable"),
        Some(TimetableQueryOutcome::NotFound | TimetableQueryOutcome::Empty) => {}
        Some(TimetableQueryOutcome::NoActiveTrips) => has_inactive_route = true,
        Some(TimetableQueryOutcome::Active(data)) => {
          for route in &data.routes {
            if route.has_active_departures != 0 {
              fetched_by_route.entry(route.route_id.clone()).or_default();
            }
          }
          for feature in build_timetable_features(&data.routes, data.route_stops, data.departures, include_departure_times, false) {
            let route_id = match &feature.properties {
              FeatureProperties::ShapeRoute { route_id, .. } | FeatureProperties::SegmentRoute { route_id, .. } | FeatureProperties::Stop { route_id, .. } => route_id.clone(),
            };
            fetched_by_route.entry(route_id).or_default().push(serde_json::to_value(&feature)?);
          }
        }
      }
    }

    return cache_and_merge_routes(&ctx, &scope, &cache_control, features_by_route, fetched_by_route, has_inactive_route);
  }

  let cache_key = scope.key(route_ids.first().map(String::as_str));
  if let Some(response) = lookup_single_cached_route(&cache_key, &cache_control).await? {
    return Ok(response);
  }

  let db = match database::for_provider(env, provider, "map") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };

  let mut response = match query_timetable(&db, operator_id.as_deref(), &route_ids, date).await? {
    None => return crate::json_error(503, "Map data is unavailable"),
    Some(TimetableQueryOutcome::NotFound) => {
      let message = if route_ids.is_empty() && operator_id.is_some() { "Not found operator_id" } else { "Not found route_id" };
      return crate::json_error(404, message);
    }
    Some(TimetableQueryOutcome::NoActiveTrips) => return crate::json_error(404, "Route does not operate on the requested date"),
    Some(TimetableQueryOutcome::Empty) => Response::from_json(&FeatureCollection { kind: "FeatureCollection", features: Vec::<Feature<'_>>::new() })?,
    Some(TimetableQueryOutcome::Active(data)) => {
      let include_trip_ids = route_ids.is_empty();
      let features = build_timetable_features(&data.routes, data.route_stops, data.departures, include_departure_times, include_trip_ids);
      Response::from_json(&FeatureCollection { kind: "FeatureCollection", features })?
    }
  };

  crate::cache_response(&ctx, cache_key, &mut response, &cache_control)?;
  Ok(response)
}
