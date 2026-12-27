use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveTime, TimeZone, Weekday};
use chrono_tz::Tz;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use worker::{Cache, Context, D1PreparedStatement, D1Result, D1Type, Env, Method, Request, Response, Result, Url};

mod sql_render;
mod timetable;

use crate::database::{self, ProviderDb};

#[derive(Deserialize)]
struct MapRoute {
  route_id: String,
  route_short_name: Option<String>,
  route_long_name: Option<String>,
  route_color: Option<String>,
}

#[derive(Deserialize)]
struct RouteWithTrips {
  route_id: String,
  route_short_name: Option<String>,
  route_long_name: Option<String>,
  route_color: Option<String>,
  trip_ids_json: String,
  shape_ids_json: String,
}

#[derive(Deserialize)]
struct ShapePoint {
  route_id: Option<String>,
  shape_id: String,
  trip_ids_json: Option<String>,
  lat: Option<f64>,
  lng: Option<f64>,
}

#[derive(Deserialize)]
struct StopPoint {
  route_id: String,
  stop_id: String,
  stop_name: Option<String>,
  lat: Option<f64>,
  lng: Option<f64>,
  #[serde(default)]
  trip_ids_json: Option<String>,
  arrival_times: Option<String>,
  #[serde(default)]
  departure_times: Option<String>,
}

#[derive(Deserialize)]
struct StopSegment {
  route_id: String,
  lat: Option<f64>,
  lng: Option<f64>,
  to_lat: Option<f64>,
  to_lng: Option<f64>,
}

#[derive(Deserialize)]
#[serde(tag = "row_kind")]
enum SegmentOrStop {
  #[serde(rename = "segment")]
  Segment(StopSegment),
  #[serde(rename = "stop")]
  Stop(StopPoint),
}

#[derive(Serialize)]
struct FeatureCollection<T> {
  #[serde(rename = "type")]
  kind: &'static str,
  features: T,
}

#[derive(Deserialize)]
struct CachedFeatureCollection {
  features: Vec<serde_json::Value>,
}

#[derive(Serialize)]
struct Feature<'a> {
  #[serde(rename = "type")]
  kind: &'static str,
  geometry: Geometry,
  properties: FeatureProperties<'a>,
}

#[derive(Serialize)]
#[serde(tag = "type", content = "coordinates")]
enum Geometry {
  LineString(Vec<[f64; 2]>),
  MultiLineString(Vec<[[f64; 2]; 2]>),
  Point([f64; 2]),
}

#[derive(Serialize)]
#[serde(tag = "kind")]
enum FeatureProperties<'a> {
  #[serde(rename = "route")]
  ShapeRoute {
    route_id: String,
    shape_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    trip_ids: Option<Vec<String>>,
    geometry_source: &'static str,
    route_short_name: Option<&'a str>,
    route_long_name: Option<&'a str>,
    route_color: Option<&'a str>,
  },
  #[serde(rename = "route")]
  SegmentRoute {
    #[serde(skip_serializing_if = "Option::is_none")]
    operator_id: Option<String>,
    route_id: String,
    geometry_source: &'static str,
    route_short_name: Option<&'a str>,
    route_long_name: Option<&'a str>,
    route_color: Option<&'a str>,
  },
  #[serde(rename = "stop")]
  Stop {
    #[serde(skip_serializing_if = "Option::is_none")]
    operator_id: Option<String>,
    route_id: String,
    stop_id: String,
    stop_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trip_ids: Option<Vec<String>>,
    arrival_times: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    departure_times: Option<String>,
  },
}

fn coordinates(lat: Option<f64>, lng: Option<f64>) -> Option<[f64; 2]> {
  match (lat, lng) {
    (Some(lat), Some(lng)) if lat.is_finite() && lng.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng) => Some([lng, lat]),
    _ => None,
  }
}

const ACTIVE_SERVICES_CALENDAR_SQL: &str = include_str!("sql/active_services_calendar.sql");
const ACTIVE_SERVICES_WITH_EXCEPTIONS_SQL: &str = include_str!("sql/active_services_with_exceptions.sql");
const ROUTES_SQL: &str = include_str!("sql/routes.sql");
const ROUTE_TRIPS_SQL: &str = include_str!("sql/route_trips.sql");
const SHAPES_SQL: &str = include_str!("sql/shapes.sql");
const SHAPES_BY_ROUTE_SQL: &str = include_str!("sql/shapes_by_route.sql");
const SEGMENTS_AND_STOPS_SQL: &str = include_str!("sql/segments_and_stops.sql");
const SEGMENTS_AND_STOPS_BY_ROUTE_SQL: &str = include_str!("sql/segments_and_stops_by_route.sql");
const STOPS_SQL: &str = include_str!("sql/stops.sql");
const STOPS_BY_ROUTE_SQL: &str = include_str!("sql/stops_by_route.sql");

fn route_select_sql(provider: &str) -> String {
  let route_columns = crate::data::schema::optional_columns(provider, "routes", "", &["route_short_name", "route_long_name", "route_color"]);
  ROUTES_SQL.replace("__ROUTE_COLUMNS__", &route_columns).trim_end().to_owned()
}

fn route_trips_sql(provider: &str, active_services: &str, has_shapes: bool) -> String {
  let route_columns = crate::data::schema::optional_columns(provider, "routes", "routes.", &["route_short_name", "route_long_name", "route_color"]);
  let shape_ids_expr =
    if has_shapes { "json_group_array(DISTINCT trips.shape_id) FILTER (WHERE trips.shape_id IS NOT NULL AND trips.shape_id <> '') AS shape_ids_json" } else { "'[]' AS shape_ids_json" };
  ROUTE_TRIPS_SQL.replace("__ACTIVE_SERVICES__", active_services).replace("__ROUTE_COLUMNS__", &route_columns).replace("__SHAPE_IDS_EXPR__", shape_ids_expr)
}

fn stops_sql(active_services: &str, include_departure_times: bool) -> String {
  sql_render::render_stops_sql(STOPS_SQL, active_services, include_departure_times)
}

fn stops_by_route_sql(include_departure_times: bool) -> String {
  sql_render::render_stops_by_route_sql(STOPS_BY_ROUTE_SQL, include_departure_times)
}

fn segments_and_stops_sql(active_services: &str, include_departure_times: bool) -> String {
  sql_render::render_segments_and_stops_sql(SEGMENTS_AND_STOPS_SQL, active_services, include_departure_times)
}

fn segments_and_stops_by_route_sql(include_departure_times: bool) -> String {
  sql_render::render_segments_and_stops_by_route_sql(SEGMENTS_AND_STOPS_BY_ROUTE_SQL, include_departure_times)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ServiceDate {
  yyyymmdd: i32,
  weekday: &'static str,
}

impl ServiceDate {
  fn from_naive_date(date: NaiveDate) -> Self {
    let weekday = match date.weekday() {
      Weekday::Mon => "monday",
      Weekday::Tue => "tuesday",
      Weekday::Wed => "wednesday",
      Weekday::Thu => "thursday",
      Weekday::Fri => "friday",
      Weekday::Sat => "saturday",
      Weekday::Sun => "sunday",
    };
    Self { yyyymmdd: crate::date_to_yyyymmdd(date), weekday }
  }
}

#[derive(Debug, PartialEq, Eq)]
struct MapParams {
  operator_id: Option<String>,
  route_ids: Vec<String>,
  date: ServiceDate,
}

fn parse_service_date(value: &str) -> std::result::Result<ServiceDate, (u16, &'static str)> {
  const INVALID_DATE: (u16, &str) = (400, "Invalid date; expected YYYY-MM-DD or YYYYMMDD");
  let date = crate::parse_date(value).ok_or(INVALID_DATE)?;
  Ok(ServiceDate::from_naive_date(date))
}

fn active_services_cte(date: ServiceDate, has_calendar_dates: bool) -> String {
  let template = if has_calendar_dates { ACTIVE_SERVICES_WITH_EXCEPTIONS_SQL } else { ACTIVE_SERVICES_CALENDAR_SQL };
  template.trim_end().replace("__WEEKDAY__", date.weekday).replace("__DATE__", &date.yyyymmdd.to_string())
}

fn parse_params(url: &Url, default_date: ServiceDate, max_routes: usize, allow_operator_id: bool) -> std::result::Result<MapParams, (u16, Cow<'static, str>)> {
  const INVALID_ROUTE_ID: &str = "Expected at most one route_id parameter with non-empty comma-separated route IDs";
  const INVALID_OPERATOR_ID: &str = "Expected at most one non-empty operator_id parameter";
  let mut operator_id: Option<String> = None;
  let mut route_ids: Option<Vec<String>> = None;
  let mut date = None;
  for (key, value) in url.query_pairs() {
    match key.as_ref() {
      "operator_id" if allow_operator_id => {
        if operator_id.is_some() {
          return Err((400, Cow::Borrowed(INVALID_OPERATOR_ID)));
        }
        let trimmed = value.trim();
        if trimmed.is_empty() || trimmed.len() > crate::MAX_IDENTIFIER_BYTES {
          return Err((400, Cow::Borrowed(INVALID_OPERATOR_ID)));
        }
        operator_id = Some(trimmed.to_owned());
      }
      "route_id" => {
        if route_ids.is_some() {
          return Err((400, Cow::Borrowed(INVALID_ROUTE_ID)));
        }
        route_ids = Some(crate::parse_csv_ids(&value, max_routes, INVALID_ROUTE_ID, "route_id")?);
      }
      "date" => {
        if date.is_some() {
          return Err((400, Cow::Borrowed("Expected at most one date")));
        }
        date = Some(parse_service_date(&value).map_err(|(status, message)| (status, Cow::Borrowed(message)))?);
      }
      _ => {
        let message = if allow_operator_id { "Unexpected query parameter; expected operator_id, route_id, and/or date" } else { "Unexpected query parameter; expected route_id and/or date" };
        return Err((400, Cow::Borrowed(message)));
      }
    }
  }
  Ok(MapParams { operator_id, route_ids: route_ids.unwrap_or_default(), date: date.unwrap_or(default_date) })
}

pub(crate) fn cache_key_for_date(url: &Url, provider: &str, operator_id: Option<&str>, route_id: Option<&str>, date: NaiveDate) -> String {
  route_cache_key(url, provider, operator_id, route_id, ServiceDate::from_naive_date(date))
}

fn route_cache_key(url: &Url, provider: &str, operator_id: Option<&str>, route_id: Option<&str>, date: ServiceDate) -> String {
  let mut cache_url = crate::canonical_cache_url(url, provider, "map");
  if let Some(operator_id) = operator_id {
    cache_url.query_pairs_mut().append_pair("operator_id", operator_id);
  }
  if let Some(route_id) = route_id {
    cache_url.query_pairs_mut().append_pair("route_id", route_id);
  }
  cache_url.query_pairs_mut().append_pair("date", &date.yyyymmdd.to_string());
  cache_url.to_string()
}

fn cache_responses(ctx: &Context, entries: Vec<(String, Response)>) {
  if entries.is_empty() {
    return;
  }
  ctx.wait_until(async move {
    let _ = join_all(entries.into_iter().map(|(key, response)| async move {
      let _ = Cache::default().put(key, response).await;
    }))
    .await;
  });
}

fn prepare_ids_query(db: &ProviderDb, sql: &str, ids_json: &str) -> Result<D1PreparedStatement> {
  db.prepare(sql).bind_refs(&D1Type::Text(ids_json))
}

fn take_result(results: &mut std::vec::IntoIter<D1Result>, label: &str) -> Result<D1Result> {
  results.next().ok_or_else(|| worker::Error::RustError(format!("Missing {label} result")))
}

#[derive(Debug, Default, PartialEq)]
struct ShapePath {
  points: Vec<[f64; 2]>,
  trip_ids: Option<Vec<String>>,
}

fn collect_paths(shape_points: Vec<ShapePoint>) -> Result<RoutePaths> {
  let mut paths: RoutePaths = BTreeMap::new();
  for point in shape_points {
    let Some(route_id) = point.route_id else {
      continue;
    };
    let entry = paths.entry((route_id, point.shape_id)).or_default();
    if entry.trip_ids.is_none()
      && let Some(trip_ids_json) = point.trip_ids_json
    {
      let mut trip_ids: Vec<String> = serde_json::from_str(&trip_ids_json)?;
      trip_ids.sort_unstable();
      entry.trip_ids = Some(trip_ids);
    }
    if let Some(position) = coordinates(point.lat, point.lng) {
      entry.points.push(position);
    }
  }
  paths.retain(|_, path| !path.points.is_empty());
  Ok(paths)
}

fn collect_paths_by_shape(shape_points: Vec<ShapePoint>, shape_routes: &BTreeMap<String, Vec<String>>) -> RoutePaths {
  let mut by_shape: BTreeMap<String, Vec<[f64; 2]>> = BTreeMap::new();
  for point in shape_points {
    let Some(position) = coordinates(point.lat, point.lng) else {
      continue;
    };
    by_shape.entry(point.shape_id).or_default().push(position);
  }
  let mut paths: RoutePaths = BTreeMap::new();
  for (shape_id, points) in by_shape {
    let Some(route_ids) = shape_routes.get(&shape_id) else {
      continue;
    };
    if let Some((last_route_id, other_route_ids)) = route_ids.split_last() {
      for route_id in other_route_ids {
        paths.insert((route_id.clone(), shape_id.clone()), ShapePath { points: points.clone(), trip_ids: None });
      }
      paths.insert((last_route_id.clone(), shape_id), ShapePath { points, trip_ids: None });
    }
  }
  paths
}

type RouteSegments = BTreeMap<String, Vec<[[f64; 2]; 2]>>;
type RoutePaths = BTreeMap<(String, String), ShapePath>;

struct MapData {
  routes: Vec<MapRoute>,
  paths: RoutePaths,
  segments: RouteSegments,
  stops: Vec<StopPoint>,
}

enum FilteredRoutes {
  Active(MapData),
  NoActiveTrips,
  NotFound,
}

fn collect_segments_and_stops(rows: Vec<SegmentOrStop>) -> (RouteSegments, Vec<StopPoint>) {
  let mut segments: RouteSegments = BTreeMap::new();
  let mut stops = Vec::new();
  for row in rows {
    match row {
      SegmentOrStop::Segment(segment) => {
        if let (Some(from), Some(to)) = (coordinates(segment.lat, segment.lng), coordinates(segment.to_lat, segment.to_lng)) {
          segments.entry(segment.route_id).or_default().push([from, to]);
        }
      }
      SegmentOrStop::Stop(stop) => stops.push(stop),
    }
  }
  (segments, stops)
}

fn build_features<'a>(routes: &'a HashMap<String, MapRoute>, paths: RoutePaths, segments: RouteSegments, stops: Vec<StopPoint>) -> Vec<Feature<'a>> {
  let mut features = Vec::with_capacity(paths.len() + segments.len() + stops.len());
  for ((route_id, shape_id), path) in paths {
    if path.points.len() < 2 {
      continue;
    }
    let route = routes.get(&route_id);
    features.push(Feature {
      kind: "Feature",
      geometry: Geometry::LineString(path.points),
      properties: FeatureProperties::ShapeRoute {
        route_id,
        shape_id,
        trip_ids: path.trip_ids,
        geometry_source: "shape",
        route_short_name: route.and_then(|r| r.route_short_name.as_deref()),
        route_long_name: route.and_then(|r| r.route_long_name.as_deref()),
        route_color: route.and_then(|r| r.route_color.as_deref()),
      },
    });
  }
  for (route_id, lines) in segments {
    let route = routes.get(&route_id);
    features.push(Feature {
      kind: "Feature",
      geometry: Geometry::MultiLineString(lines),
      properties: FeatureProperties::SegmentRoute {
        operator_id: None,
        route_id,
        geometry_source: "stop_sequence",
        route_short_name: route.and_then(|r| r.route_short_name.as_deref()),
        route_long_name: route.and_then(|r| r.route_long_name.as_deref()),
        route_color: route.and_then(|r| r.route_color.as_deref()),
      },
    });
  }
  for stop in stops {
    if let Some(position) = coordinates(stop.lat, stop.lng) {
      let trip_ids = stop.trip_ids_json.as_deref().and_then(|json| serde_json::from_str::<Vec<String>>(json).ok());
      features.push(Feature {
        kind: "Feature",
        geometry: Geometry::Point(position),
        properties: FeatureProperties::Stop {
          operator_id: None,
          route_id: stop.route_id,
          stop_id: stop.stop_id,
          stop_name: stop.stop_name,
          trip_ids,
          arrival_times: stop.arrival_times,
          departure_times: stop.departure_times,
        },
      });
    }
  }
  features
}

fn group_features_by_route<'a>(routes: &'a HashMap<String, MapRoute>, paths: RoutePaths, segments: RouteSegments, stops: Vec<StopPoint>) -> BTreeMap<String, Vec<Feature<'a>>> {
  let mut by_route: BTreeMap<String, Vec<Feature<'a>>> = routes.keys().map(|route_id| (route_id.clone(), Vec::new())).collect();
  for feature in build_features(routes, paths, segments, stops) {
    let route_id = match &feature.properties {
      FeatureProperties::ShapeRoute { route_id, .. } | FeatureProperties::SegmentRoute { route_id, .. } | FeatureProperties::Stop { route_id, .. } => route_id.clone(),
    };
    by_route.entry(route_id).or_default().push(feature);
  }
  by_route
}

fn merge_route_features(by_route: BTreeMap<String, Vec<serde_json::Value>>) -> Vec<serde_json::Value> {
  let total: usize = by_route.values().map(Vec::len).sum();
  let mut route_features = Vec::with_capacity(total);
  let mut stop_features = Vec::new();
  for features in by_route.into_values() {
    for feature in features {
      if feature.get("properties").and_then(|properties| properties.get("kind")).and_then(serde_json::Value::as_str) == Some("route") {
        route_features.push(feature);
      } else {
        stop_features.push(feature);
      }
    }
  }
  route_features.extend(stop_features);
  route_features
}

struct RouteCacheScope<'a> {
  url: &'a Url,
  provider: &'a str,
  operator_id: Option<&'a str>,
  date: ServiceDate,
}

impl RouteCacheScope<'_> {
  fn key(&self, route_id: Option<&str>) -> String {
    route_cache_key(self.url, self.provider, self.operator_id, route_id, self.date)
  }
}

async fn lookup_single_cached_route(cache_key: &str, cache_control: &str) -> Result<Option<Response>> {
  if let Ok(Some(response)) = Cache::default().get(cache_key, false).await {
    let headers = response.headers().clone();
    headers.set("Cache-Control", cache_control)?;
    return Ok(Some(response.with_headers(headers)));
  }
  Ok(None)
}

async fn lookup_cached_routes(scope: &RouteCacheScope<'_>, route_ids: &[String]) -> (BTreeMap<String, Vec<serde_json::Value>>, Vec<String>) {
  let cache_lookups = join_all(route_ids.iter().map(|route_id| {
    let key = scope.key(Some(route_id));
    async move {
      let response = Cache::default().get(&key, false).await.ok().flatten();
      (route_id.as_str(), response)
    }
  }))
  .await;

  let mut features_by_route: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
  let mut missing_route_ids = Vec::new();
  for (route_id, cached) in cache_lookups {
    if let Some(mut response) = cached
      && let Ok(collection) = response.json::<CachedFeatureCollection>().await
    {
      features_by_route.insert(route_id.to_owned(), collection.features);
    } else {
      missing_route_ids.push(route_id.to_owned());
    }
  }
  (features_by_route, missing_route_ids)
}

fn cache_and_merge_routes(
  ctx: &Context,
  scope: &RouteCacheScope<'_>,
  cache_control: &str,
  mut features_by_route: BTreeMap<String, Vec<serde_json::Value>>,
  fetched_by_route: BTreeMap<String, Vec<serde_json::Value>>,
  has_inactive_route: bool,
) -> Result<Response> {
  if !fetched_by_route.is_empty() {
    let mut cache_writes = Vec::with_capacity(fetched_by_route.len());
    for (route_id, route_values) in fetched_by_route {
      let mut route_response = Response::from_json(&FeatureCollection { kind: "FeatureCollection", features: &route_values })?;
      route_response.headers_mut().set("Cache-Control", cache_control)?;
      cache_writes.push((scope.key(Some(&route_id)), route_response));
      features_by_route.insert(route_id, route_values);
    }
    cache_responses(ctx, cache_writes);
  }

  if features_by_route.is_empty() {
    let message = if has_inactive_route { "Route does not operate on the requested date" } else { "Not found route_id" };
    return crate::json_error(404, message);
  }
  let features = merge_route_features(features_by_route);
  let mut response = Response::from_json(&FeatureCollection { kind: "FeatureCollection", features })?;
  response.headers_mut().set("Cache-Control", cache_control)?;
  Ok(response)
}

async fn query_filtered_routes(db: &ProviderDb, provider: &str, route_ids: &[String], active_services: &str, has_shapes: bool) -> Result<Option<FilteredRoutes>> {
  let query_sql = route_trips_sql(provider, active_services, has_shapes);
  let route_ids_json = serde_json::to_string(route_ids)?;
  // Validate the requested route_ids via primary key before scanning trips, and fetch active trip_id/shape_id once for reuse.
  let route_stmt = prepare_ids_query(db, &query_sql, &route_ids_json)?;
  let route_result = db.all("route_trips", &route_stmt).await?;
  if !route_result.success() {
    return Ok(None);
  }
  let matched_routes = route_result.results::<RouteWithTrips>()?;
  if matched_routes.is_empty() {
    return Ok(Some(FilteredRoutes::NotFound));
  }

  let mut route_rows = Vec::with_capacity(matched_routes.len());
  let mut shape_routes: BTreeMap<String, Vec<String>> = BTreeMap::new();
  let mut trips_by_shaped_route: HashMap<String, Vec<String>> = HashMap::new();
  let mut shaped_trip_pairs: Vec<(String, String)> = Vec::new();
  let mut fallback_trip_pairs: Vec<(String, String)> = Vec::new();

  for route in matched_routes {
    let trip_ids: Vec<String> = serde_json::from_str(&route.trip_ids_json)?;
    if trip_ids.is_empty() {
      continue;
    }
    let shape_ids: Vec<String> = if has_shapes { serde_json::from_str(&route.shape_ids_json)? } else { Vec::new() };
    if !shape_ids.is_empty() {
      for shape_id in shape_ids {
        shape_routes.entry(shape_id).or_default().push(route.route_id.clone());
      }
      for trip_id in &trip_ids {
        shaped_trip_pairs.push((route.route_id.clone(), trip_id.clone()));
      }
      trips_by_shaped_route.insert(route.route_id.clone(), trip_ids);
    } else {
      for trip_id in trip_ids {
        fallback_trip_pairs.push((route.route_id.clone(), trip_id));
      }
    }
    route_rows.push(MapRoute { route_id: route.route_id, route_short_name: route.route_short_name, route_long_name: route.route_long_name, route_color: route.route_color });
  }

  if route_rows.is_empty() {
    return Ok(Some(FilteredRoutes::NoActiveTrips));
  }

  let include_departure_times = crate::data::schema::include_map_departure_times(provider);
  if !shape_routes.is_empty() {
    let shape_ids: Vec<&str> = shape_routes.keys().map(String::as_str).collect();
    let shape_ids_json = serde_json::to_string(&shape_ids)?;
    let shaped_trips_json = serde_json::to_string(&shaped_trip_pairs)?;
    let stop_sql = stops_by_route_sql(include_departure_times);
    let mut statements = vec![("shapes_by_route", prepare_ids_query(db, SHAPES_BY_ROUTE_SQL, &shape_ids_json)?), ("stops_by_route", prepare_ids_query(db, &stop_sql, &shaped_trips_json)?)];
    let has_unshaped = !fallback_trip_pairs.is_empty();
    if has_unshaped {
      let unshaped_trips_json = serde_json::to_string(&fallback_trip_pairs)?;
      let unshaped_sql = segments_and_stops_by_route_sql(include_departure_times);
      statements.push(("segments_and_stops_by_route", prepare_ids_query(db, &unshaped_sql, &unshaped_trips_json)?));
    }
    let mut second_batch = db.batch(statements).await?.into_iter();
    let geometry_result = take_result(&mut second_batch, "geometry")?;
    let stop_result = take_result(&mut second_batch, "stops")?;
    let unshaped_result = if has_unshaped { Some(take_result(&mut second_batch, "segments_and_stops")?) } else { None };
    if !geometry_result.success() || !stop_result.success() || unshaped_result.as_ref().is_some_and(|r| !r.success()) {
      return Ok(None);
    }
    let paths = collect_paths_by_shape(geometry_result.results::<ShapePoint>()?, &shape_routes);
    let mut stops = stop_result.results::<StopPoint>()?;
    let mut segments = if let Some(unshaped) = unshaped_result {
      let (unshaped_segments, unshaped_stops) = collect_segments_and_stops(unshaped.results::<SegmentOrStop>()?);
      stops.extend(unshaped_stops);
      stops.sort_by(|a, b| a.route_id.cmp(&b.route_id).then_with(|| a.stop_id.cmp(&b.stop_id)));
      unshaped_segments
    } else {
      BTreeMap::new()
    };

    let routes_with_paths: HashSet<&str> = paths.iter().filter(|(_, path)| path.points.len() >= 2).map(|((rid, _), _)| rid.as_str()).collect();
    let missing_shape_trip_pairs: Vec<(&str, &str)> =
      trips_by_shaped_route.iter().filter(|(rid, _)| !routes_with_paths.contains(rid.as_str())).flat_map(|(rid, tids)| tids.iter().map(move |tid| (rid.as_str(), tid.as_str()))).collect();
    if !missing_shape_trip_pairs.is_empty() {
      let missing_trips_json = serde_json::to_string(&missing_shape_trip_pairs)?;
      let fallback_sql = segments_and_stops_by_route_sql(false);
      let fallback_stmt = prepare_ids_query(db, &fallback_sql, &missing_trips_json)?;
      let fallback_result = db.all("segments_and_stops_by_route_fallback", &fallback_stmt).await?;
      if !fallback_result.success() {
        return Ok(None);
      }
      segments.extend(collect_segments_and_stops(fallback_result.results::<SegmentOrStop>()?).0);
    }
    Ok(Some(FilteredRoutes::Active(MapData { routes: route_rows, paths, segments, stops })))
  } else {
    let all_trips_json = serde_json::to_string(&fallback_trip_pairs)?;
    let merged_sql = segments_and_stops_by_route_sql(include_departure_times);
    let merged_stmt = prepare_ids_query(db, &merged_sql, &all_trips_json)?;
    let merged_result = db.all("segments_and_stops_by_route", &merged_stmt).await?;
    if !merged_result.success() {
      return Ok(None);
    }
    let (segments, stops) = collect_segments_and_stops(merged_result.results::<SegmentOrStop>()?);
    Ok(Some(FilteredRoutes::Active(MapData { routes: route_rows, paths: BTreeMap::new(), segments, stops })))
  }
}

fn seconds_until_next_expire_time(now: DateTime<Tz>, expire_time: NaiveTime) -> i64 {
  let tz = now.timezone();
  let today = now.date_naive();
  let Some(target_date) = (if now.time() < expire_time { Some(today) } else { today.succ_opt() }) else {
    return 0;
  };
  let naive_target = target_date.and_time(expire_time);
  let target = match tz.from_local_datetime(&naive_target) {
    LocalResult::Single(dt) => dt,
    LocalResult::Ambiguous(earliest, latest) => {
      if earliest > now {
        earliest
      } else {
        latest
      }
    }
    LocalResult::None => naive_target.checked_add_signed(Duration::hours(1)).and_then(|dt| tz.from_local_datetime(&dt).earliest()).unwrap_or(now),
  };
  (target - now).num_seconds().max(0)
}

fn map_cache_control(now: DateTime<Tz>, expire_time: NaiveTime) -> String {
  format!("public, max-age={}, immutable", seconds_until_next_expire_time(now, expire_time))
}

pub async fn handle(req: &Request, env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  if req.method() != Method::Get {
    return crate::method_not_allowed("GET", true);
  }

  let now = crate::current_time(env)?.with_timezone(&crate::default_timezone(env)?);
  let today = ServiceDate::from_naive_date(now.date_naive());
  let max_routes = crate::map_max_routes(env)?;
  let is_timetable = crate::data::schema::is_timetable_schema(provider);
  let params = match parse_params(url, today, max_routes, is_timetable) {
    Ok(params) => params,
    Err((status, message)) => return crate::json_error(status, &message),
  };
  let cache_control = map_cache_control(now, crate::map_cache_expire_time(env)?);

  if is_timetable {
    return timetable::handle(env, ctx, url, provider, params, cache_control).await;
  }
  let MapParams { route_ids, date, .. } = params;

  if route_ids.len() > 1 {
    let db = match database::for_provider(env, provider, "map") {
      Ok(db) => db,
      Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
    };

    let scope = RouteCacheScope { url, provider, operator_id: None, date };
    let (features_by_route, missing_route_ids) = lookup_cached_routes(&scope, &route_ids).await;
    let mut fetched_by_route = BTreeMap::new();
    let mut has_inactive_route = false;
    if !missing_route_ids.is_empty() {
      let active_services = active_services_cte(date, crate::data::schema::has_column(provider, "calendar_dates", "service_id"));
      let has_shapes = crate::data::schema::has_column(provider, "shapes", "shape_id") && crate::data::schema::has_column(provider, "trips", "shape_id");
      match query_filtered_routes(&db, provider, &missing_route_ids, &active_services, has_shapes).await? {
        None => return crate::json_error(503, "Map data is unavailable"),
        Some(FilteredRoutes::NotFound) => {}
        Some(FilteredRoutes::NoActiveTrips) => has_inactive_route = true,
        Some(FilteredRoutes::Active(MapData { routes, paths, segments, stops })) => {
          let routes_map: HashMap<String, MapRoute> = routes.into_iter().map(|route| (route.route_id.clone(), route)).collect();
          for (route_id, route_features) in group_features_by_route(&routes_map, paths, segments, stops) {
            let route_values = route_features.iter().map(serde_json::to_value).collect::<std::result::Result<_, _>>()?;
            fetched_by_route.insert(route_id, route_values);
          }
        }
      }
    }

    return cache_and_merge_routes(&ctx, &scope, &cache_control, features_by_route, fetched_by_route, has_inactive_route);
  }

  let cache_key = RouteCacheScope { url, provider, operator_id: None, date }.key(route_ids.first().map(String::as_str));
  if let Some(response) = lookup_single_cached_route(&cache_key, &cache_control).await? {
    return Ok(response);
  }

  let db = match database::for_provider(env, provider, "map") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };
  let active_services = active_services_cte(date, crate::data::schema::has_column(provider, "calendar_dates", "service_id"));
  let has_shapes = crate::data::schema::has_column(provider, "shapes", "shape_id") && crate::data::schema::has_column(provider, "trips", "shape_id");

  let MapData { routes: route_result, paths, segments, stops } = if !route_ids.is_empty() {
    match query_filtered_routes(&db, provider, &route_ids, &active_services, has_shapes).await? {
      None => return crate::json_error(503, "Map data is unavailable"),
      Some(FilteredRoutes::NotFound) => return crate::json_error(404, "Not found route_id"),
      Some(FilteredRoutes::NoActiveTrips) => return crate::json_error(404, "Route does not operate on the requested date"),
      Some(FilteredRoutes::Active(data)) => data,
    }
  } else {
    let route_sql = route_select_sql(provider);
    let include_departure_times = crate::data::schema::include_map_departure_times(provider);
    if has_shapes {
      let shape_sql = SHAPES_SQL.replace("__ACTIVE_SERVICES__", &active_services);
      let stop_sql = stops_sql(&active_services, include_departure_times);
      let mut batch = db.batch(vec![("routes", db.prepare(&route_sql)), ("shapes", db.prepare(&shape_sql)), ("stops", db.prepare(&stop_sql))]).await?.into_iter();
      let route_result = take_result(&mut batch, "routes")?;
      let geometry_result = take_result(&mut batch, "geometry")?;
      let stop_result = take_result(&mut batch, "stops")?;
      if !route_result.success() || !geometry_result.success() || !stop_result.success() {
        return crate::json_error(503, "Map data is unavailable");
      }
      let paths = collect_paths(geometry_result.results::<ShapePoint>()?)?;
      let segments = if paths.is_empty() {
        let fallback_sql = segments_and_stops_sql(&active_services, false);
        let fallback_stmt = db.prepare(&fallback_sql);
        let fallback_result = db.all("segments_and_stops_fallback", &fallback_stmt).await?;
        if !fallback_result.success() {
          return crate::json_error(503, "Map data is unavailable");
        }
        collect_segments_and_stops(fallback_result.results::<SegmentOrStop>()?).0
      } else {
        BTreeMap::new()
      };
      MapData { routes: route_result.results::<MapRoute>()?, paths, segments, stops: stop_result.results::<StopPoint>()? }
    } else {
      let merged_sql = segments_and_stops_sql(&active_services, include_departure_times);
      let mut batch = db.batch(vec![("routes", db.prepare(&route_sql)), ("segments_and_stops", db.prepare(&merged_sql))]).await?.into_iter();
      let route_result = take_result(&mut batch, "routes")?;
      let merged_result = take_result(&mut batch, "segments_and_stops")?;
      if !route_result.success() || !merged_result.success() {
        return crate::json_error(503, "Map data is unavailable");
      }
      let (segments, stops) = collect_segments_and_stops(merged_result.results::<SegmentOrStop>()?);
      MapData { routes: route_result.results::<MapRoute>()?, paths: BTreeMap::new(), segments, stops }
    }
  };

  let routes: HashMap<String, MapRoute> = route_result.into_iter().map(|route| (route.route_id.clone(), route)).collect();
  let features = build_features(&routes, paths, segments, stops);
  let mut response = Response::from_json(&FeatureCollection { kind: "FeatureCollection", features })?;
  crate::cache_response(&ctx, cache_key, &mut response, &cache_control)?;
  Ok(response)
}

#[cfg(test)]
#[path = "../../../test/unit/worker/map/mod.rs"]
mod tests;
