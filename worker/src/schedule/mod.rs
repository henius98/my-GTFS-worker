use std::collections::{BTreeSet, HashSet};

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use worker::wasm_bindgen::JsValue;
use worker::{Cache, D1PreparedStatement, Env, Method, Request, Response, Result, Url};

use crate::auth::{self, AnonymousAccess, AuthErrorFormat};
use crate::database::{self, ProviderDb};

const DEFAULT_START_DATE: i32 = 19700101;
const DEFAULT_END_DATE: i32 = 20991231;
const MANUAL_SERVICE_ID: &str = "manual";
const MAX_D1_BIND_PARAMS: usize = 90;
const MAX_GTFS_HOUR: u32 = 99;

#[derive(Deserialize)]
struct SchedulePayload {
  #[serde(default)]
  effective_date: Option<String>,
  #[serde(default)]
  end_date: Option<String>,
  #[serde(default)]
  days: Option<Vec<String>>,
  #[serde(default)]
  stops: Vec<StopInput>,
  #[serde(default)]
  routes: Vec<RouteInput>,
}

#[derive(Deserialize)]
struct StopInput {
  id: String,
  name: String,
  #[serde(default)]
  lat: Option<f64>,
  #[serde(default)]
  lon: Option<f64>,
}

#[derive(Deserialize)]
struct RouteInput {
  id: String,
  name: String,
  #[serde(default)]
  short_name: Option<String>,
  #[serde(default)]
  color: Option<String>,
  #[serde(default)]
  stops: Vec<String>,
  #[serde(default)]
  departures: Vec<String>,
}

#[derive(Debug, PartialEq)]
struct RouteRow {
  route_id: String,
  route_short_name: Option<String>,
  route_long_name: String,
  route_color: Option<String>,
}

#[derive(Debug, PartialEq)]
struct StopRow {
  stop_id: String,
  stop_name: String,
  stop_lat: Option<f64>,
  stop_lon: Option<f64>,
}

#[derive(Debug, PartialEq, Eq)]
struct CalendarRow {
  service_id: &'static str,
  days: [bool; 7],
  start_date: i32,
  end_date: i32,
}

#[derive(Debug, PartialEq, Eq)]
struct TripRow {
  route_id: String,
  service_id: &'static str,
  trip_id: String,
}

#[derive(Debug, PartialEq, Eq)]
struct StopTimeRow {
  trip_id: String,
  arrival_time: Option<String>,
  departure_time: Option<String>,
  stop_id: String,
  stop_sequence: i64,
}

#[derive(Debug, PartialEq)]
struct NormalizedSchedule {
  routes: Vec<RouteRow>,
  stops: Vec<StopRow>,
  calendar: CalendarRow,
  trips: Vec<TripRow>,
  stop_times: Vec<StopTimeRow>,
}

#[derive(Deserialize)]
struct ExistingRouteId {
  route_id: String,
}

#[derive(Serialize)]
struct UploadCounts {
  routes: usize,
  stops: usize,
  calendar: usize,
  trips: usize,
  stop_times: usize,
}

#[derive(Serialize)]
struct UploadResponse {
  provider: String,
  version: String,
  counts: UploadCounts,
}

#[derive(Debug, PartialEq, Eq)]
enum ScheduleError {
  BadRequest(String),
  PayloadTooLarge(String),
}

fn parse_calendar_date(value: &str) -> std::result::Result<i32, String> {
  let trimmed = value.trim();
  let date = crate::parse_date(trimmed).ok_or_else(|| format!("Invalid date '{trimmed}'; expected YYYY-MM-DD or YYYYMMDD"))?;
  Ok(crate::date_to_yyyymmdd(date))
}

fn parse_days(days: Option<Vec<String>>) -> std::result::Result<[bool; 7], String> {
  let Some(days) = days else {
    return Ok([true; 7]);
  };
  let mut flags = [false; 7];
  for raw in days {
    let idx = match raw.trim().to_ascii_lowercase().as_str() {
      "mon" | "monday" => 0,
      "tue" | "tues" | "tuesday" => 1,
      "wed" | "wednesday" => 2,
      "thu" | "thur" | "thurs" | "thursday" => 3,
      "fri" | "friday" => 4,
      "sat" | "saturday" => 5,
      "sun" | "sunday" => 6,
      other => return Err(format!("Invalid weekday '{other}'; expected mon..sun or monday..sunday")),
    };
    flags[idx] = true;
  }
  Ok(flags)
}

fn parse_time_parts(raw: &str, allow_dot_separator: bool) -> Option<(u32, u32, u32)> {
  let sep = if raw.contains(':') {
    ':'
  } else if allow_dot_separator && raw.contains('.') {
    '.'
  } else {
    return None;
  };
  if raw.contains(':') && raw.contains('.') {
    return None;
  }
  let mut parts = raw.split(sep);
  let hour_str = parts.next()?;
  let minute_str = parts.next()?;
  let second_str = parts.next();
  if parts.next().is_some() {
    return None;
  }
  if hour_str.is_empty() || hour_str.len() > 2 || minute_str.len() != 2 {
    return None;
  }
  if let Some(sec) = second_str
    && sec.len() != 2
  {
    return None;
  }
  if !hour_str.bytes().all(|b| b.is_ascii_digit()) || !minute_str.bytes().all(|b| b.is_ascii_digit()) || second_str.is_some_and(|s| !s.bytes().all(|b| b.is_ascii_digit())) {
    return None;
  }
  let hour: u32 = hour_str.parse().ok()?;
  let minute: u32 = minute_str.parse().ok()?;
  let second: u32 = match second_str {
    Some(sec) => sec.parse().ok()?,
    None => 0,
  };
  if minute >= 60 || second >= 60 {
    return None;
  }
  Some((hour, minute, second))
}

fn parse_departure_time(value: &str) -> std::result::Result<String, String> {
  let trimmed = value.trim();
  let upper = trimmed.to_ascii_uppercase();
  let meridiem = if let Some(prefix) = upper.strip_suffix("AM") { Some((prefix.trim_end(), false)) } else { upper.strip_suffix("PM").map(|prefix| (prefix.trim_end(), true)) };

  let (hour, minute, second) = if let Some((time_part, is_pm)) = meridiem {
    let Some((raw_hour, minute, second)) = parse_time_parts(time_part, true) else {
      return Err(format!("Invalid departure time '{trimmed}'"));
    };
    if !(1..=12).contains(&raw_hour) {
      return Err(format!("Invalid 12-hour departure time '{trimmed}'"));
    }
    let hour = match (raw_hour, is_pm) {
      (12, false) => 0,
      (12, true) => 12,
      (h, false) => h,
      (h, true) => h + 12,
    };
    (hour, minute, second)
  } else {
    let Some((hour, minute, second)) = parse_time_parts(trimmed, false) else {
      return Err(format!("Invalid departure time '{trimmed}'"));
    };
    if hour > MAX_GTFS_HOUR {
      return Err(format!("Invalid departure time '{trimmed}'; hour must be <= {MAX_GTFS_HOUR}"));
    }
    (hour, minute, second)
  };

  Ok(format!("{hour:02}:{minute:02}:{second:02}"))
}

fn validate_identifier(value: &str, field: &str) -> std::result::Result<String, String> {
  let trimmed = value.trim();
  if trimmed.is_empty() || trimmed.len() > crate::MAX_IDENTIFIER_BYTES {
    return Err(format!("Invalid {field}; must be 1 to {} bytes", crate::MAX_IDENTIFIER_BYTES));
  }
  Ok(trimmed.to_owned())
}

fn estimate_total_rows(payload: &SchedulePayload) -> Option<usize> {
  let mut total = payload.routes.len().checked_add(payload.stops.len())?.checked_add(1)?;
  for route in &payload.routes {
    let per_departure = route.stops.len().checked_add(1)?;
    let route_rows = route.departures.len().checked_mul(per_departure)?;
    total = total.checked_add(route_rows)?;
  }
  Some(total)
}

fn normalize_schedule(payload: SchedulePayload, max_rows: usize) -> std::result::Result<NormalizedSchedule, ScheduleError> {
  match estimate_total_rows(&payload) {
    Some(total) if total <= max_rows => {}
    Some(total) => return Err(ScheduleError::PayloadTooLarge(format!("Expanded schedule has {total} rows, exceeding maximum of {max_rows}"))),
    None => return Err(ScheduleError::PayloadTooLarge(format!("Expanded schedule exceeds maximum of {max_rows} rows"))),
  }

  let start_date = match payload.effective_date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    Some(date) => parse_calendar_date(date).map_err(ScheduleError::BadRequest)?,
    None => DEFAULT_START_DATE,
  };
  let end_date = match payload.end_date.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    Some(date) => parse_calendar_date(date).map_err(ScheduleError::BadRequest)?,
    None => DEFAULT_END_DATE,
  };
  if start_date > end_date {
    return Err(ScheduleError::BadRequest(format!("effective_date ({start_date}) must not be after end_date ({end_date})")));
  }
  let days = parse_days(payload.days).map_err(ScheduleError::BadRequest)?;

  let mut stops = Vec::with_capacity(payload.stops.len());
  for stop in payload.stops {
    let stop_id = validate_identifier(&stop.id, "stop.id").map_err(ScheduleError::BadRequest)?;
    if stop.lat.is_some_and(|lat| !lat.is_finite() || !(-90.0..=90.0).contains(&lat)) || stop.lon.is_some_and(|lon| !lon.is_finite() || !(-180.0..=180.0).contains(&lon)) {
      return Err(ScheduleError::BadRequest(format!("Invalid coordinates for stop '{stop_id}'; expected lat in [-90, 90] and lon in [-180, 180]")));
    }
    stops.push(StopRow { stop_id, stop_name: stop.name.trim().to_owned(), stop_lat: stop.lat, stop_lon: stop.lon });
  }

  let mut routes = Vec::with_capacity(payload.routes.len());
  let mut seen_route_ids = HashSet::with_capacity(payload.routes.len());
  let mut trips = Vec::new();
  let mut stop_times = Vec::new();
  for route in payload.routes {
    let route_id = validate_identifier(&route.id, "route.id").map_err(ScheduleError::BadRequest)?;
    if !seen_route_ids.insert(route_id.clone()) {
      return Err(ScheduleError::BadRequest(format!("Duplicate route.id '{route_id}'")));
    }
    let route_short_name = route.short_name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let route_color = route.color.as_deref().map(str::trim).map(|c| c.strip_prefix('#').unwrap_or(c)).filter(|s| !s.is_empty()).map(str::to_owned);
    routes.push(RouteRow { route_id: route_id.clone(), route_short_name, route_long_name: route.name.trim().to_owned(), route_color });

    let mut ordered_stops = Vec::with_capacity(route.stops.len());
    for stop_id in &route.stops {
      ordered_stops.push(validate_identifier(stop_id, "route.stops[]").map_err(ScheduleError::BadRequest)?);
    }

    for (dep_idx, raw_time) in route.departures.iter().enumerate() {
      let formatted_time = parse_departure_time(raw_time).map_err(ScheduleError::BadRequest)?;
      let trip_id = format!("{route_id}-{:04}", dep_idx + 1);
      trips.push(TripRow { route_id: route_id.clone(), service_id: MANUAL_SERVICE_ID, trip_id: trip_id.clone() });
      for (stop_idx, stop_id) in ordered_stops.iter().enumerate() {
        let time = if stop_idx == 0 { Some(formatted_time.clone()) } else { None };
        stop_times.push(StopTimeRow { trip_id: trip_id.clone(), arrival_time: time.clone(), departure_time: time, stop_id: stop_id.clone(), stop_sequence: (stop_idx + 1) as i64 });
      }
    }
  }

  Ok(NormalizedSchedule { routes, stops, calendar: CalendarRow { service_id: MANUAL_SERVICE_ID, days, start_date, end_date }, trips, stop_times })
}

fn fnv1a_hex(bytes: &[u8]) -> String {
  let mut hash: u64 = 0xcbf29ce484222325;
  for &byte in bytes {
    hash ^= u64::from(byte);
    hash = hash.wrapping_mul(0x100000001b3);
  }
  format!("{hash:016x}")
}

fn multi_row_insert_sql(table: &str, columns: &[&str], row_count: usize) -> String {
  let col_list = columns.join(", ");
  let mut placeholders = String::new();
  let mut idx = 1usize;
  for row in 0..row_count {
    if row > 0 {
      placeholders.push_str(", ");
    }
    placeholders.push('(');
    for col in 0..columns.len() {
      if col > 0 {
        placeholders.push_str(", ");
      }
      placeholders.push('?');
      placeholders.push_str(&idx.to_string());
      idx += 1;
    }
    placeholders.push(')');
  }
  format!("INSERT OR REPLACE INTO {table} ({col_list}) VALUES {placeholders}")
}

fn opt_str_js(value: Option<&str>) -> JsValue {
  match value {
    Some(text) => JsValue::from_str(text),
    None => JsValue::NULL,
  }
}

fn opt_f64_js(value: Option<f64>) -> JsValue {
  match value {
    Some(number) => JsValue::from_f64(number),
    None => JsValue::NULL,
  }
}

fn push_chunked_inserts<T>(
  db: &ProviderDb,
  statements: &mut Vec<(&'static str, D1PreparedStatement)>,
  label: &'static str,
  table: &str,
  columns: &[&str],
  rows: &[T],
  mut bind_row: impl FnMut(&T, &mut Vec<JsValue>),
) -> Result<()> {
  if rows.is_empty() {
    return Ok(());
  }
  let rows_per_stmt = (MAX_D1_BIND_PARAMS / columns.len()).max(1);
  for chunk in rows.chunks(rows_per_stmt) {
    let sql = multi_row_insert_sql(table, columns, chunk.len());
    let mut params = Vec::with_capacity(chunk.len() * columns.len());
    for row in chunk {
      bind_row(row, &mut params);
    }
    statements.push((label, db.prepare(sql).bind(&params)?));
  }
  Ok(())
}

fn build_replace_statements(db: &ProviderDb, schedule: &NormalizedSchedule, version: &str, payload_bytes: usize) -> Result<Vec<(&'static str, D1PreparedStatement)>> {
  let mut statements: Vec<(&'static str, D1PreparedStatement)> = vec![
    ("clear_stop_times", db.prepare("DELETE FROM stop_times")),
    ("clear_trips", db.prepare("DELETE FROM trips")),
    ("clear_calendar", db.prepare("DELETE FROM calendar")),
    ("clear_routes", db.prepare("DELETE FROM routes")),
    ("clear_stops", db.prepare("DELETE FROM stops")),
    ("clear_import_progress", db.prepare("DELETE FROM \"0_import_progress\"")),
    ("clear_dataset_versions", db.prepare("DELETE FROM \"0_dataset_versions\"")),
  ];

  push_chunked_inserts(db, &mut statements, "insert_routes", "routes", &["route_id", "route_short_name", "route_long_name", "route_color"], &schedule.routes, |row, params| {
    params.push(JsValue::from_str(&row.route_id));
    params.push(opt_str_js(row.route_short_name.as_deref()));
    params.push(JsValue::from_str(&row.route_long_name));
    params.push(opt_str_js(row.route_color.as_deref()));
  })?;

  push_chunked_inserts(db, &mut statements, "insert_stops", "stops", &["stop_id", "stop_name", "stop_lat", "stop_lon"], &schedule.stops, |row, params| {
    params.push(JsValue::from_str(&row.stop_id));
    params.push(JsValue::from_str(&row.stop_name));
    params.push(opt_f64_js(row.stop_lat));
    params.push(opt_f64_js(row.stop_lon));
  })?;

  let cal = &schedule.calendar;
  let cal_params = vec![
    JsValue::from_str(cal.service_id),
    JsValue::from_f64(if cal.days[0] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[1] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[2] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[3] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[4] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[5] { 1.0 } else { 0.0 }),
    JsValue::from_f64(if cal.days[6] { 1.0 } else { 0.0 }),
    JsValue::from_f64(cal.start_date as f64),
    JsValue::from_f64(cal.end_date as f64),
  ];
  statements.push((
    "insert_calendar",
    db.prepare("INSERT OR REPLACE INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)")
      .bind(&cal_params)?,
  ));

  push_chunked_inserts(db, &mut statements, "insert_trips", "trips", &["route_id", "service_id", "trip_id"], &schedule.trips, |row, params| {
    params.push(JsValue::from_str(&row.route_id));
    params.push(JsValue::from_str(row.service_id));
    params.push(JsValue::from_str(&row.trip_id));
  })?;

  push_chunked_inserts(db, &mut statements, "insert_stop_times", "stop_times", &["trip_id", "arrival_time", "departure_time", "stop_id", "stop_sequence"], &schedule.stop_times, |row, params| {
    params.push(JsValue::from_str(&row.trip_id));
    params.push(opt_str_js(row.arrival_time.as_deref()));
    params.push(opt_str_js(row.departure_time.as_deref()));
    params.push(JsValue::from_str(&row.stop_id));
    params.push(JsValue::from_f64(row.stop_sequence as f64));
  })?;

  let progress_rows =
    [("routes.txt", schedule.routes.len()), ("stops.txt", schedule.stops.len()), ("calendar.txt", 1), ("trips.txt", schedule.trips.len()), ("stop_times.txt", schedule.stop_times.len())];
  push_chunked_inserts(
    db,
    &mut statements,
    "insert_import_progress",
    "\"0_import_progress\"",
    &["FileName", "CRC", "LastProcessedLine", "LastProcessedByte", "Status"],
    &progress_rows,
    |&(file_name, row_count), params| {
      params.push(JsValue::from_str(file_name));
      params.push(JsValue::from_str(version));
      params.push(JsValue::from_f64(row_count as f64));
      params.push(JsValue::from_f64(payload_bytes as f64));
      params.push(JsValue::from_f64(0.0));
    },
  )?;

  statements.push(("insert_dataset_versions", db.prepare("INSERT INTO \"0_dataset_versions\" (ETag) VALUES (?1)").bind(&[JsValue::from_str(version)])?));

  Ok(statements)
}

async fn purge_cache_keys(keys: Vec<String>) {
  if keys.is_empty() {
    return;
  }
  let _ = join_all(keys.into_iter().map(|key| async move {
    let _ = Cache::default().delete(key, false).await;
  }))
  .await;
}

pub async fn handle(req: &mut Request, env: &Env, url: &Url, provider: &str) -> Result<Response> {
  if req.method() != Method::Put {
    return crate::method_not_allowed("PUT", true);
  }

  if let Some(auth_response) = auth::require_admin(req, env, AnonymousAccess::Deny, AuthErrorFormat::Json)? {
    return Ok(auth_response);
  }

  let db = match database::for_provider(env, provider, "schedule") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, &format!("Provider '{provider}' not found or DB not bound")),
  };

  if !crate::data::schema::is_manual(provider) {
    return crate::json_error(403, "Manual schedule upload is only allowed for manual providers");
  }

  let max_bytes = crate::schedule_max_bytes(env)?;
  let max_rows = crate::schedule_max_rows(env)?;

  if let Some(raw_len) = req.headers().get("Content-Length").ok().flatten()
    && let Ok(content_len) = raw_len.trim().parse::<usize>()
    && content_len > max_bytes
  {
    return crate::json_error(413, &format!("Payload exceeds maximum size of {max_bytes} bytes"));
  }

  let body_bytes = req.bytes().await?;
  if body_bytes.len() > max_bytes {
    return crate::json_error(413, &format!("Payload exceeds maximum size of {max_bytes} bytes"));
  }

  let payload: SchedulePayload = match serde_json::from_slice(&body_bytes) {
    Ok(payload) => payload,
    Err(err) => return crate::json_error(400, &format!("Invalid JSON payload: {err}")),
  };

  let schedule = match normalize_schedule(payload, max_rows) {
    Ok(schedule) => schedule,
    Err(ScheduleError::BadRequest(message)) => return crate::json_error(400, &message),
    Err(ScheduleError::PayloadTooLarge(message)) => return crate::json_error(413, &message),
  };

  let mut cache_route_ids: BTreeSet<String> = schedule.routes.iter().map(|route| route.route_id.clone()).collect();
  let existing_routes_stmt = db.prepare("SELECT route_id FROM routes");
  if let Ok(result) = db.all("existing_routes", &existing_routes_stmt).await
    && let Ok(rows) = result.results::<ExistingRouteId>()
  {
    for row in rows {
      cache_route_ids.insert(row.route_id);
    }
  }

  let version = fnv1a_hex(&body_bytes);
  let statements = build_replace_statements(&db, &schedule, &version, body_bytes.len())?;
  let batch_results = db.batch(statements).await?;
  if batch_results.iter().any(|result| !result.success()) {
    return crate::json_error(500, "Failed to save schedule");
  }

  let now = crate::current_time(env)?.with_timezone(&crate::default_timezone(env)?);
  let today = now.date_naive();
  let mut keys_to_purge = Vec::with_capacity(cache_route_ids.len() + 2);
  keys_to_purge.push(crate::status::canonical_cache_key(url, provider));
  keys_to_purge.push(crate::map::cache_key_for_date(url, provider, None, today));
  for route_id in cache_route_ids {
    keys_to_purge.push(crate::map::cache_key_for_date(url, provider, Some(&route_id), today));
  }
  purge_cache_keys(keys_to_purge).await;

  let response = UploadResponse {
    provider: provider.to_ascii_lowercase(),
    version,
    counts: UploadCounts { routes: schedule.routes.len(), stops: schedule.stops.len(), calendar: 1, trips: schedule.trips.len(), stop_times: schedule.stop_times.len() },
  };
  Response::from_json(&response)
}

#[cfg(test)]
#[path = "../../../test/unit/worker/schedule/mod.rs"]
mod tests;
