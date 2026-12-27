use std::collections::{BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use worker::wasm_bindgen::JsValue;
use worker::{D1PreparedStatement, Env, Method, Request, Response, Result, Url};

use crate::auth::{self, AnonymousAccess, AuthErrorFormat};
use crate::database::{self, ProviderDb, opt_str_js};

const DEFAULT_START_DATE: i32 = 19700101;
const DEFAULT_END_DATE: i32 = 20991231;
const DEFAULT_CURRENCY: &str = "MYR";
const MAX_D1_BIND_PARAMS: usize = 90;
const MAX_GTFS_HOUR: u32 = 99;

#[derive(Deserialize)]
struct SchedulePayload {
  operator: OperatorInput,
  #[serde(default)]
  effective_date: Option<String>,
  #[serde(default)]
  end_date: Option<String>,
  #[serde(default)]
  days: Option<Vec<String>>,
  #[serde(default)]
  currency: Option<String>,
  #[serde(default)]
  stops: Vec<StopInput>,
  #[serde(default)]
  routes: Vec<RouteInput>,
}

#[derive(Deserialize)]
struct OperatorInput {
  id: String,
  name: String,
  #[serde(default)]
  website: Option<String>,
  #[serde(default)]
  phone: Option<String>,
  #[serde(default)]
  notes: Option<String>,
}

#[derive(Deserialize)]
struct StopInput {
  id: String,
  name: String,
  #[serde(default)]
  lat: Option<f64>,
  #[serde(default)]
  lon: Option<f64>,
  #[serde(default)]
  terminal_name: Option<String>,
  #[serde(default)]
  platform: Option<String>,
  #[serde(default)]
  notes: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RouteStopInput {
  Id(String),
  Detail(RouteStopDetail),
}

#[derive(Deserialize)]
struct RouteStopDetail {
  stop_id: String,
  #[serde(default)]
  offset_mins: Option<i64>,
  #[serde(default)]
  fare_from_origin: Option<f64>,
  #[serde(default)]
  platform: Option<String>,
  #[serde(default)]
  notes: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum DepartureInput {
  Time(String),
  Detail(Box<DepartureDetail>),
}

#[derive(Default, Deserialize)]
struct DepartureDetail {
  #[serde(default)]
  id: Option<String>,
  time: String,
  #[serde(default)]
  arrival_time: Option<String>,
  #[serde(default)]
  duration_mins: Option<i64>,
  #[serde(default)]
  days: Option<Vec<String>>,
  #[serde(default)]
  effective_date: Option<String>,
  #[serde(default)]
  end_date: Option<String>,
  #[serde(default)]
  fare: Option<f64>,
  #[serde(default)]
  currency: Option<String>,
  #[serde(default)]
  bus_type: Option<String>,
  #[serde(default)]
  platform: Option<String>,
  #[serde(default)]
  notes: Option<String>,
}

#[derive(Deserialize)]
struct RouteInput {
  id: String,
  name: String,
  #[serde(default)]
  short_name: Option<String>,
  #[serde(default)]
  origin_stop_id: Option<String>,
  #[serde(default)]
  destination_stop_id: Option<String>,
  #[serde(default)]
  color: Option<String>,
  #[serde(default)]
  duration_mins: Option<i64>,
  #[serde(default)]
  fare: Option<f64>,
  #[serde(default)]
  currency: Option<String>,
  #[serde(default)]
  bus_type: Option<String>,
  #[serde(default)]
  platform: Option<String>,
  #[serde(default)]
  notes: Option<String>,
  #[serde(default)]
  effective_date: Option<String>,
  #[serde(default)]
  end_date: Option<String>,
  #[serde(default)]
  days: Option<Vec<String>>,
  #[serde(default)]
  stops: Vec<RouteStopInput>,
  #[serde(default)]
  departures: Vec<DepartureInput>,
}

#[derive(Debug, PartialEq, Eq)]
struct OperatorRow {
  operator_id: String,
  operator_name: String,
  website: Option<String>,
  phone: Option<String>,
  notes: Option<String>,
}

#[derive(Debug, PartialEq)]
struct StopRow {
  stop_id: String,
  stop_name: String,
  stop_lat: Option<f64>,
  stop_lon: Option<f64>,
  terminal_name: Option<String>,
  platform: Option<String>,
  notes: Option<String>,
}

#[derive(Debug, PartialEq)]
struct RouteRow {
  operator_id: String,
  route_id: String,
  route_short_name: Option<String>,
  route_long_name: String,
  origin_stop_id: Option<String>,
  destination_stop_id: Option<String>,
  route_color: Option<String>,
  duration_mins: Option<i64>,
  fare: Option<f64>,
  currency: Option<String>,
  notes: Option<String>,
}

#[derive(Debug, PartialEq)]
struct RouteStopRow {
  operator_id: String,
  route_id: String,
  stop_sequence: i64,
  stop_id: String,
  offset_mins: Option<i64>,
  fare_from_origin: Option<f64>,
  platform: Option<String>,
  notes: Option<String>,
}

#[derive(Debug, PartialEq)]
struct DepartureRow {
  operator_id: String,
  route_id: String,
  departure_id: String,
  departure_time: String,
  arrival_time: Option<String>,
  duration_mins: Option<i64>,
  days: [bool; 7],
  start_date: i32,
  end_date: i32,
  fare: Option<f64>,
  currency: Option<String>,
  bus_type: Option<String>,
  platform: Option<String>,
  notes: Option<String>,
}

#[derive(Debug, PartialEq)]
struct NormalizedSchedule {
  operator: OperatorRow,
  stops: Vec<StopRow>,
  routes: Vec<RouteRow>,
  route_stops: Vec<RouteStopRow>,
  departures: Vec<DepartureRow>,
}

impl NormalizedSchedule {
  fn total_rows(&self) -> usize {
    1 + self.stops.len() + self.routes.len() + self.route_stops.len() + self.departures.len()
  }
}

#[derive(Deserialize)]
struct ExistingRouteId {
  route_id: String,
}

#[derive(Serialize)]
struct UploadCounts {
  operators: usize,
  stops: usize,
  routes: usize,
  route_stops: usize,
  departures: usize,
}

#[derive(Serialize)]
struct UploadResponse {
  provider: String,
  operator_id: String,
  version: String,
  counts: UploadCounts,
}

#[derive(Debug, PartialEq, Eq)]
enum ScheduleError {
  BadRequest(String),
  PayloadTooLarge(String),
}

fn trim_optional(value: Option<&str>) -> Option<String> {
  value.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn parse_calendar_date(value: &str) -> std::result::Result<i32, String> {
  let trimmed = value.trim();
  let date = crate::parse_date(trimmed).ok_or_else(|| format!("Invalid date '{trimmed}'; expected YYYY-MM-DD or YYYYMMDD"))?;
  Ok(crate::date_to_yyyymmdd(date))
}

fn parse_optional_date(value: Option<&str>, fallback: i32) -> std::result::Result<i32, String> {
  match value.map(str::trim).filter(|s| !s.is_empty()) {
    Some(date) => parse_calendar_date(date),
    None => Ok(fallback),
  }
}

fn parse_days(days: Option<&[String]>, fallback: [bool; 7]) -> std::result::Result<[bool; 7], String> {
  let Some(days) = days else {
    return Ok(fallback);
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

fn validate_non_negative_f64(value: Option<f64>, field: &str) -> std::result::Result<Option<f64>, String> {
  match value {
    Some(v) if !v.is_finite() || v < 0.0 => Err(format!("Invalid {field}; must be a non-negative finite number")),
    other => Ok(other),
  }
}

fn validate_non_negative_i64(value: Option<i64>, field: &str) -> std::result::Result<Option<i64>, String> {
  match value {
    Some(v) if v < 0 => Err(format!("Invalid {field}; must be a non-negative integer")),
    other => Ok(other),
  }
}

fn resolve_currency(fare: Option<f64>, explicit: Option<String>) -> Option<String> {
  explicit.or_else(|| fare.map(|_| DEFAULT_CURRENCY.to_owned()))
}

fn estimate_total_rows(payload: &SchedulePayload) -> Option<usize> {
  let mut total = 1usize.checked_add(payload.stops.len())?.checked_add(payload.routes.len())?;
  for route in &payload.routes {
    total = total.checked_add(route.stops.len())?.checked_add(route.departures.len())?;
  }
  Some(total)
}

fn normalize_schedule(payload: SchedulePayload, max_rows: usize) -> std::result::Result<NormalizedSchedule, ScheduleError> {
  match estimate_total_rows(&payload) {
    Some(total) if total <= max_rows => {}
    Some(total) => return Err(ScheduleError::PayloadTooLarge(format!("Expanded schedule has {total} rows, exceeding maximum of {max_rows}"))),
    None => return Err(ScheduleError::PayloadTooLarge(format!("Expanded schedule exceeds maximum of {max_rows} rows"))),
  }

  let operator_id = validate_identifier(&payload.operator.id, "operator.id").map_err(ScheduleError::BadRequest)?;
  let operator_name = payload.operator.name.trim().to_owned();
  if operator_name.is_empty() {
    return Err(ScheduleError::BadRequest("Invalid operator.name; must not be empty".into()));
  }
  let operator = OperatorRow {
    operator_id: operator_id.clone(),
    operator_name,
    website: trim_optional(payload.operator.website.as_deref()),
    phone: trim_optional(payload.operator.phone.as_deref()),
    notes: trim_optional(payload.operator.notes.as_deref()),
  };

  let default_start_date = parse_optional_date(payload.effective_date.as_deref(), DEFAULT_START_DATE).map_err(ScheduleError::BadRequest)?;
  let default_end_date = parse_optional_date(payload.end_date.as_deref(), DEFAULT_END_DATE).map_err(ScheduleError::BadRequest)?;
  if default_start_date > default_end_date {
    return Err(ScheduleError::BadRequest(format!("effective_date ({default_start_date}) must not be after end_date ({default_end_date})")));
  }
  let default_days = parse_days(payload.days.as_deref(), [true; 7]).map_err(ScheduleError::BadRequest)?;
  let default_currency = trim_optional(payload.currency.as_deref());

  let mut stops = Vec::with_capacity(payload.stops.len());
  let mut seen_stop_ids = HashSet::with_capacity(payload.stops.len());
  for stop in payload.stops {
    let stop_id = validate_identifier(&stop.id, "stop.id").map_err(ScheduleError::BadRequest)?;
    if !seen_stop_ids.insert(stop_id.clone()) {
      return Err(ScheduleError::BadRequest(format!("Duplicate stop.id '{stop_id}'")));
    }
    let stop_name = stop.name.trim().to_owned();
    if stop_name.is_empty() {
      return Err(ScheduleError::BadRequest(format!("Invalid name for stop '{stop_id}'; must not be empty")));
    }
    if stop.lat.is_some() != stop.lon.is_some() {
      return Err(ScheduleError::BadRequest(format!("Invalid coordinates for stop '{stop_id}'; must provide both lat and lon or neither")));
    }
    if stop.lat.is_some_and(|lat| !lat.is_finite() || !(-90.0..=90.0).contains(&lat)) || stop.lon.is_some_and(|lon| !lon.is_finite() || !(-180.0..=180.0).contains(&lon)) {
      return Err(ScheduleError::BadRequest(format!("Invalid coordinates for stop '{stop_id}'; expected lat in [-90, 90] and lon in [-180, 180]")));
    }
    stops.push(StopRow {
      stop_id,
      stop_name,
      stop_lat: stop.lat,
      stop_lon: stop.lon,
      terminal_name: trim_optional(stop.terminal_name.as_deref()),
      platform: trim_optional(stop.platform.as_deref()),
      notes: trim_optional(stop.notes.as_deref()),
    });
  }

  let mut routes = Vec::with_capacity(payload.routes.len());
  let mut seen_route_ids = HashSet::with_capacity(payload.routes.len());
  let mut route_stops = Vec::new();
  let mut departures = Vec::new();

  for route in payload.routes {
    let route_id = validate_identifier(&route.id, "route.id").map_err(ScheduleError::BadRequest)?;
    if !seen_route_ids.insert(route_id.clone()) {
      return Err(ScheduleError::BadRequest(format!("Duplicate route.id '{route_id}'")));
    }
    let route_start_date = parse_optional_date(route.effective_date.as_deref(), default_start_date).map_err(ScheduleError::BadRequest)?;
    let route_end_date = parse_optional_date(route.end_date.as_deref(), default_end_date).map_err(ScheduleError::BadRequest)?;
    if route_start_date > route_end_date {
      return Err(ScheduleError::BadRequest(format!("route '{route_id}' effective_date ({route_start_date}) must not be after end_date ({route_end_date})")));
    }
    let route_days = parse_days(route.days.as_deref(), default_days).map_err(ScheduleError::BadRequest)?;
    let route_duration = validate_non_negative_i64(route.duration_mins, "route.duration_mins").map_err(ScheduleError::BadRequest)?;
    let route_fare = validate_non_negative_f64(route.fare, "route.fare").map_err(ScheduleError::BadRequest)?;
    let route_currency = resolve_currency(route_fare, trim_optional(route.currency.as_deref()).or_else(|| default_currency.clone()));
    let route_bus_type = trim_optional(route.bus_type.as_deref());
    let route_platform = trim_optional(route.platform.as_deref());
    let route_notes = trim_optional(route.notes.as_deref());

    let mut ordered_stop_ids = Vec::with_capacity(route.stops.len());
    for (stop_idx, stop_input) in route.stops.into_iter().enumerate() {
      let (stop_id, offset_mins, fare_from_origin, platform, notes) = match stop_input {
        RouteStopInput::Id(id) => (validate_identifier(&id, "route.stops[]").map_err(ScheduleError::BadRequest)?, None, None, None, None),
        RouteStopInput::Detail(detail) => (
          validate_identifier(&detail.stop_id, "route.stops[].stop_id").map_err(ScheduleError::BadRequest)?,
          validate_non_negative_i64(detail.offset_mins, "route.stops[].offset_mins").map_err(ScheduleError::BadRequest)?,
          validate_non_negative_f64(detail.fare_from_origin, "route.stops[].fare_from_origin").map_err(ScheduleError::BadRequest)?,
          trim_optional(detail.platform.as_deref()),
          trim_optional(detail.notes.as_deref()),
        ),
      };
      ordered_stop_ids.push(stop_id.clone());
      route_stops.push(RouteStopRow { operator_id: operator_id.clone(), route_id: route_id.clone(), stop_sequence: (stop_idx + 1) as i64, stop_id, offset_mins, fare_from_origin, platform, notes });
    }

    let origin_stop_id = match route.origin_stop_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
      Some(id) => Some(validate_identifier(id, "route.origin_stop_id").map_err(ScheduleError::BadRequest)?),
      None => ordered_stop_ids.first().cloned(),
    };
    let destination_stop_id = match route.destination_stop_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
      Some(id) => Some(validate_identifier(id, "route.destination_stop_id").map_err(ScheduleError::BadRequest)?),
      None => ordered_stop_ids.last().cloned(),
    };

    let route_long_name = route.name.trim().to_owned();
    if route_long_name.is_empty() {
      return Err(ScheduleError::BadRequest(format!("Invalid name for route '{route_id}'; must not be empty")));
    }
    routes.push(RouteRow {
      operator_id: operator_id.clone(),
      route_id: route_id.clone(),
      route_short_name: trim_optional(route.short_name.as_deref()),
      route_long_name,
      origin_stop_id,
      destination_stop_id,
      route_color: route.color.as_deref().map(str::trim).map(|c| c.strip_prefix('#').unwrap_or(c)).filter(|s| !s.is_empty()).map(str::to_owned),
      duration_mins: route_duration,
      fare: route_fare,
      currency: route_currency.clone(),
      notes: route_notes.clone(),
    });

    let mut seen_departure_ids = HashSet::with_capacity(route.departures.len());
    for (dep_idx, dep_input) in route.departures.into_iter().enumerate() {
      let detail = match dep_input {
        DepartureInput::Time(time) => DepartureDetail { time, ..Default::default() },
        DepartureInput::Detail(detail) => *detail,
      };
      let departure_id = match detail.id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => validate_identifier(id, "departure.id").map_err(ScheduleError::BadRequest)?,
        None => format!("{route_id}-{:04}", dep_idx + 1),
      };
      let departure_time = parse_departure_time(&detail.time).map_err(ScheduleError::BadRequest)?;
      let arrival_time = match detail.arrival_time.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(t) => Some(parse_departure_time(t).map_err(ScheduleError::BadRequest)?),
        None => None,
      };
      let duration_mins = match detail.duration_mins {
        Some(d) => validate_non_negative_i64(Some(d), "departure.duration_mins").map_err(ScheduleError::BadRequest)?,
        None => route_duration,
      };
      let start_date = parse_optional_date(detail.effective_date.as_deref(), route_start_date).map_err(ScheduleError::BadRequest)?;
      let end_date = parse_optional_date(detail.end_date.as_deref(), route_end_date).map_err(ScheduleError::BadRequest)?;
      if start_date > end_date {
        return Err(ScheduleError::BadRequest(format!("departure '{departure_id}' effective_date ({start_date}) must not be after end_date ({end_date})")));
      }
      let days = parse_days(detail.days.as_deref(), route_days).map_err(ScheduleError::BadRequest)?;
      let fare = match detail.fare {
        Some(f) => validate_non_negative_f64(Some(f), "departure.fare").map_err(ScheduleError::BadRequest)?,
        None => route_fare,
      };
      let currency = resolve_currency(fare, trim_optional(detail.currency.as_deref()).or_else(|| route_currency.clone()));
      let row = DepartureRow {
        operator_id: operator_id.clone(),
        route_id: route_id.clone(),
        departure_id,
        departure_time,
        arrival_time,
        duration_mins,
        days,
        start_date,
        end_date,
        fare,
        currency,
        bus_type: trim_optional(detail.bus_type.as_deref()).or_else(|| route_bus_type.clone()),
        platform: trim_optional(detail.platform.as_deref()).or_else(|| route_platform.clone()),
        notes: trim_optional(detail.notes.as_deref()).or_else(|| route_notes.clone()),
      };

      if !seen_departure_ids.insert(row.departure_id.clone()) {
        return Err(ScheduleError::BadRequest(format!("Duplicate departure.id '{}' on route '{route_id}'", row.departure_id)));
      }
      departures.push(row);
    }
  }

  Ok(NormalizedSchedule { operator, stops, routes, route_stops, departures })
}

fn fnv1a_hex(bytes: &[u8]) -> String {
  let mut hash: u64 = 0xcbf29ce484222325;
  for &byte in bytes {
    hash ^= u64::from(byte);
    hash = hash.wrapping_mul(0x100000001b3);
  }
  format!("{hash:016x}")
}

fn multi_row_values_placeholders(col_count: usize, row_count: usize) -> String {
  let mut placeholders = String::new();
  let mut idx = 1usize;
  for row in 0..row_count {
    if row > 0 {
      placeholders.push_str(", ");
    }
    placeholders.push('(');
    for col in 0..col_count {
      if col > 0 {
        placeholders.push_str(", ");
      }
      placeholders.push('?');
      placeholders.push_str(&idx.to_string());
      idx += 1;
    }
    placeholders.push(')');
  }
  placeholders
}

fn multi_row_insert_sql(table: &str, columns: &[&str], row_count: usize) -> String {
  let col_list = columns.join(", ");
  let placeholders = multi_row_values_placeholders(columns.len(), row_count);
  format!("INSERT OR REPLACE INTO {table} ({col_list}) VALUES {placeholders}")
}

fn multi_row_upsert_stops_sql(columns: &[&str], row_count: usize) -> String {
  let col_list = columns.join(", ");
  let placeholders = multi_row_values_placeholders(columns.len(), row_count);
  format!(
    "INSERT INTO stops ({col_list}) VALUES {placeholders} \
     ON CONFLICT(stop_id) DO UPDATE SET \
       stop_name = excluded.stop_name, \
       stop_lat = CASE WHEN excluded.stop_lat IS NOT NULL AND excluded.stop_lon IS NOT NULL THEN excluded.stop_lat ELSE stops.stop_lat END, \
       stop_lon = CASE WHEN excluded.stop_lat IS NOT NULL AND excluded.stop_lon IS NOT NULL THEN excluded.stop_lon ELSE stops.stop_lon END, \
       terminal_name = COALESCE(excluded.terminal_name, stops.terminal_name), \
       platform = COALESCE(excluded.platform, stops.platform), \
       notes = COALESCE(excluded.notes, stops.notes)"
  )
}

fn opt_f64_js(value: Option<f64>) -> JsValue {
  match value {
    Some(number) => JsValue::from_f64(number),
    None => JsValue::NULL,
  }
}

fn opt_i64_js(value: Option<i64>) -> JsValue {
  match value {
    Some(number) => JsValue::from_f64(number as f64),
    None => JsValue::NULL,
  }
}

fn push_chunked_statements<T>(
  db: &ProviderDb,
  statements: &mut Vec<(&'static str, D1PreparedStatement)>,
  label: &'static str,
  col_count: usize,
  rows: &[T],
  build_sql: impl Fn(usize) -> String,
  mut bind_row: impl FnMut(&T, &mut Vec<JsValue>),
) -> Result<()> {
  if rows.is_empty() {
    return Ok(());
  }
  let rows_per_stmt = (MAX_D1_BIND_PARAMS / col_count).max(1);
  for chunk in rows.chunks(rows_per_stmt) {
    let sql = build_sql(chunk.len());
    let mut params = Vec::with_capacity(chunk.len() * col_count);
    for row in chunk {
      bind_row(row, &mut params);
    }
    statements.push((label, db.prepare(sql).bind(&params)?));
  }
  Ok(())
}

fn push_chunked_inserts<T>(
  db: &ProviderDb,
  statements: &mut Vec<(&'static str, D1PreparedStatement)>,
  label: &'static str,
  table: &str,
  columns: &[&str],
  rows: &[T],
  bind_row: impl FnMut(&T, &mut Vec<JsValue>),
) -> Result<()> {
  push_chunked_statements(db, statements, label, columns.len(), rows, |len| multi_row_insert_sql(table, columns, len), bind_row)
}

fn build_replace_statements(db: &ProviderDb, schedule: &NormalizedSchedule, version: &str, payload_bytes: usize) -> Result<Vec<(&'static str, D1PreparedStatement)>> {
  let op = &schedule.operator;
  let op_id = JsValue::from_str(&op.operator_id);
  let mut statements: Vec<(&'static str, D1PreparedStatement)> = vec![
    ("clear_operator_departures", db.prepare("DELETE FROM departures WHERE operator_id = ?1").bind(std::slice::from_ref(&op_id))?),
    ("clear_operator_route_stops", db.prepare("DELETE FROM route_stops WHERE operator_id = ?1").bind(std::slice::from_ref(&op_id))?),
    ("clear_operator_routes", db.prepare("DELETE FROM routes WHERE operator_id = ?1").bind(std::slice::from_ref(&op_id))?),
    (
      "upsert_operator",
      db.prepare("INSERT OR REPLACE INTO operators (operator_id, operator_name, website, phone, notes) VALUES (?1, ?2, ?3, ?4, ?5)").bind(&[
        op_id,
        JsValue::from_str(&op.operator_name),
        opt_str_js(op.website.as_deref()),
        opt_str_js(op.phone.as_deref()),
        opt_str_js(op.notes.as_deref()),
      ])?,
    ),
  ];

  const STOP_COLS: &[&str] = &["stop_id", "stop_name", "stop_lat", "stop_lon", "terminal_name", "platform", "notes"];
  push_chunked_statements(
    db,
    &mut statements,
    "upsert_stops",
    STOP_COLS.len(),
    &schedule.stops,
    |len| multi_row_upsert_stops_sql(STOP_COLS, len),
    |row, params| {
      params.push(JsValue::from_str(&row.stop_id));
      params.push(JsValue::from_str(&row.stop_name));
      params.push(opt_f64_js(row.stop_lat));
      params.push(opt_f64_js(row.stop_lon));
      params.push(opt_str_js(row.terminal_name.as_deref()));
      params.push(opt_str_js(row.platform.as_deref()));
      params.push(opt_str_js(row.notes.as_deref()));
    },
  )?;

  push_chunked_inserts(
    db,
    &mut statements,
    "insert_routes",
    "routes",
    &["operator_id", "route_id", "route_short_name", "route_long_name", "origin_stop_id", "destination_stop_id", "route_color", "duration_mins", "fare", "currency", "notes"],
    &schedule.routes,
    |row, params| {
      params.push(JsValue::from_str(&row.operator_id));
      params.push(JsValue::from_str(&row.route_id));
      params.push(opt_str_js(row.route_short_name.as_deref()));
      params.push(JsValue::from_str(&row.route_long_name));
      params.push(opt_str_js(row.origin_stop_id.as_deref()));
      params.push(opt_str_js(row.destination_stop_id.as_deref()));
      params.push(opt_str_js(row.route_color.as_deref()));
      params.push(opt_i64_js(row.duration_mins));
      params.push(opt_f64_js(row.fare));
      params.push(opt_str_js(row.currency.as_deref()));
      params.push(opt_str_js(row.notes.as_deref()));
    },
  )?;

  push_chunked_inserts(
    db,
    &mut statements,
    "insert_route_stops",
    "route_stops",
    &["operator_id", "route_id", "stop_sequence", "stop_id", "offset_mins", "fare_from_origin", "platform", "notes"],
    &schedule.route_stops,
    |row, params| {
      params.push(JsValue::from_str(&row.operator_id));
      params.push(JsValue::from_str(&row.route_id));
      params.push(JsValue::from_f64(row.stop_sequence as f64));
      params.push(JsValue::from_str(&row.stop_id));
      params.push(opt_i64_js(row.offset_mins));
      params.push(opt_f64_js(row.fare_from_origin));
      params.push(opt_str_js(row.platform.as_deref()));
      params.push(opt_str_js(row.notes.as_deref()));
    },
  )?;

  push_chunked_inserts(
    db,
    &mut statements,
    "insert_departures",
    "departures",
    &[
      "operator_id",
      "route_id",
      "departure_id",
      "departure_time",
      "arrival_time",
      "duration_mins",
      "monday",
      "tuesday",
      "wednesday",
      "thursday",
      "friday",
      "saturday",
      "sunday",
      "start_date",
      "end_date",
      "fare",
      "currency",
      "bus_type",
      "platform",
      "notes",
    ],
    &schedule.departures,
    |row, params| {
      params.push(JsValue::from_str(&row.operator_id));
      params.push(JsValue::from_str(&row.route_id));
      params.push(JsValue::from_str(&row.departure_id));
      params.push(JsValue::from_str(&row.departure_time));
      params.push(opt_str_js(row.arrival_time.as_deref()));
      params.push(opt_i64_js(row.duration_mins));
      for day in row.days {
        params.push(JsValue::from_f64(if day { 1.0 } else { 0.0 }));
      }
      params.push(JsValue::from_f64(row.start_date as f64));
      params.push(JsValue::from_f64(row.end_date as f64));
      params.push(opt_f64_js(row.fare));
      params.push(opt_str_js(row.currency.as_deref()));
      params.push(opt_str_js(row.bus_type.as_deref()));
      params.push(opt_str_js(row.platform.as_deref()));
      params.push(opt_str_js(row.notes.as_deref()));
    },
  )?;

  let progress_file = format!("{}.json", op.operator_id);
  statements.push((
    "upsert_import_progress",
    db.prepare("INSERT OR REPLACE INTO \"0_import_progress\" (FileName, CRC, LastProcessedLine, LastProcessedByte, Status) VALUES (?1, ?2, ?3, ?4, 0)").bind(&[
      JsValue::from_str(&progress_file),
      JsValue::from_str(version),
      JsValue::from_f64(schedule.total_rows() as f64),
      JsValue::from_f64(payload_bytes as f64),
    ])?,
  ));

  let version_tag = format!("{}:{version}", op.operator_id);
  statements.push(("insert_dataset_versions", db.prepare("INSERT INTO \"0_dataset_versions\" (ETag) VALUES (?1)").bind(&[JsValue::from_str(&version_tag)])?));

  Ok(statements)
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

  let (payload, body_bytes) = match crate::read_json_body::<SchedulePayload>(req, max_bytes).await? {
    Ok(parsed) => parsed,
    Err(response) => return Ok(response),
  };

  let schedule = match normalize_schedule(payload, max_rows) {
    Ok(schedule) => schedule,
    Err(ScheduleError::BadRequest(message)) => return crate::json_error(400, &message),
    Err(ScheduleError::PayloadTooLarge(message)) => return crate::json_error(413, &message),
  };

  let operator_id = &schedule.operator.operator_id;
  let mut cache_route_ids: BTreeSet<String> = schedule.routes.iter().map(|route| route.route_id.clone()).collect();
  let existing_routes_stmt = db.prepare("SELECT route_id FROM routes WHERE operator_id = ?1").bind(&[JsValue::from_str(operator_id)])?;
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
  let mut keys_to_purge = Vec::with_capacity(cache_route_ids.len() * 2 + 3);
  keys_to_purge.push(crate::status::canonical_cache_key(url, provider));
  keys_to_purge.push(crate::map::cache_key_for_date(url, provider, None, None, today));
  keys_to_purge.push(crate::map::cache_key_for_date(url, provider, Some(operator_id), None, today));
  for route_id in cache_route_ids {
    keys_to_purge.push(crate::map::cache_key_for_date(url, provider, None, Some(&route_id), today));
    keys_to_purge.push(crate::map::cache_key_for_date(url, provider, Some(operator_id), Some(&route_id), today));
  }
  crate::purge_cache_keys(keys_to_purge).await;

  let response = UploadResponse {
    provider: provider.to_ascii_lowercase(),
    operator_id: operator_id.clone(),
    version,
    counts: UploadCounts { operators: 1, stops: schedule.stops.len(), routes: schedule.routes.len(), route_stops: schedule.route_stops.len(), departures: schedule.departures.len() },
  };
  Response::from_json(&response)
}

#[cfg(test)]
#[path = "../../../test/unit/worker/schedule/mod.rs"]
mod tests;
