//! GTFS Worker — Cloudflare Worker API for GTFS static data.
//!
//! Note: Heavy GTFS import processing (ZIP download, CSV parsing) has been
//! moved to an external GitHub Actions workflow to respect Cloudflare Worker CPU limits.

mod auth;
mod busyness;
mod data;
mod database;
mod fares;
mod map;
mod route_adjustments;
mod schedule;
mod sql;
mod status;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::error::Error as StdError;
use std::str::FromStr;

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc, Weekday};
use chrono_tz::Tz;
use futures_util::future::join_all;
use serde_json::json;
use worker::{Cache, Context, Date, Env, Method, Request, Response, Result, Url, event};

pub(crate) const MAX_IDENTIFIER_BYTES: usize = 256;
pub(crate) const MAX_TTL_SECONDS: i64 = i64::MAX / 1_000;

pub(crate) fn is_d1_row_read_limit(message: &str) -> bool {
  message.to_ascii_lowercase().contains("daily row read limit")
}

pub(crate) fn is_d1_row_read_limit_error(err: &worker::Error) -> bool {
  let mut current: Option<&(dyn StdError + 'static)> = Some(err);
  while let Some(source) = current {
    if is_d1_row_read_limit(&source.to_string()) {
      return true;
    }
    current = source.source();
  }
  false
}

pub(crate) fn json_error(status: u16, message: &str) -> Result<Response> {
  Ok(Response::from_json(&json!({ "error": message }))?.with_status(status))
}

pub(crate) fn method_not_allowed(allow: &str, json: bool) -> Result<Response> {
  let mut response = if json { json_error(405, "Method not allowed")? } else { Response::error("Method Not Allowed", 405)? };
  response.headers_mut().set("Allow", allow)?;
  Ok(response)
}

pub(crate) fn d1_row_read_limit_response() -> Result<Response> {
  json_error(429, "Database daily row read limit exceeded. Please try again after midnight UTC.")
}

pub(crate) fn canonical_cache_url(url: &Url, provider: &str, route: &str) -> Url {
  let mut cache_url = url.clone();
  cache_url.set_path(&format!("/{}/{route}", provider.to_ascii_lowercase()));
  cache_url.set_query(None);
  cache_url
}

pub(crate) fn cache_response(ctx: &Context, cache_key: String, response: &mut Response, cache_control: &str) -> Result<()> {
  response.headers_mut().set("Cache-Control", cache_control)?;
  let cached_response = response.cloned()?;
  ctx.wait_until(async move {
    let _ = Cache::default().put(cache_key, cached_response).await;
  });
  Ok(())
}

pub(crate) async fn purge_cache_keys(keys: Vec<String>) {
  if keys.is_empty() {
    return;
  }
  let _ = join_all(keys.into_iter().map(|key| async move {
    let _ = Cache::default().delete(key, false).await;
  }))
  .await;
}

pub(crate) async fn read_json_body<T: serde::de::DeserializeOwned>(req: &mut Request, max_bytes: usize) -> Result<std::result::Result<(T, Vec<u8>), Response>> {
  if let Some(raw_len) = req.headers().get("Content-Length").ok().flatten()
    && let Ok(content_len) = raw_len.trim().parse::<usize>()
    && content_len > max_bytes
  {
    return Ok(Err(json_error(413, &format!("Payload exceeds maximum size of {max_bytes} bytes"))?));
  }

  let body_bytes = req.bytes().await?;
  if body_bytes.len() > max_bytes {
    return Ok(Err(json_error(413, &format!("Payload exceeds maximum size of {max_bytes} bytes"))?));
  }

  match serde_json::from_slice(&body_bytes) {
    Ok(payload) => Ok(Ok((payload, body_bytes))),
    Err(err) => Ok(Err(json_error(400, &format!("Invalid JSON payload: {err}"))?)),
  }
}

pub(crate) fn parse_required_var<T>(env: &Env, name: &str, parse: impl FnOnce(&str) -> Option<T>, requirement: &str) -> Result<T> {
  let raw = env.var(name).map_err(|_| worker::Error::RustError(format!("{name} must be set")))?.to_string();
  parse(&raw).ok_or_else(|| worker::Error::RustError(format!("invalid {name}={raw:?}: {requirement}")))
}

fn parse_non_empty(value: &str) -> Option<&str> {
  let trimmed = value.trim();
  (!trimmed.is_empty()).then_some(trimmed)
}

pub(crate) fn parse_int_in_range<T: FromStr + Ord>(value: &str, min: T, max: T) -> Option<T> {
  value.trim().parse::<T>().ok().filter(|number| (min..=max).contains(number))
}

pub(crate) fn parse_timezone(value: &str) -> Option<Tz> {
  let trimmed = value.trim();
  (!trimmed.is_empty()).then(|| trimmed.parse::<Tz>().ok()).flatten()
}

pub(crate) fn parse_hh_mm(value: &str) -> Option<NaiveTime> {
  let bytes = value.trim().as_bytes();
  if bytes.len() != 5 || bytes[2] != b':' || !bytes[..2].iter().chain(&bytes[3..5]).all(u8::is_ascii_digit) {
    return None;
  }
  let hour: u32 = std::str::from_utf8(&bytes[..2]).ok()?.parse().ok()?;
  let minute: u32 = std::str::from_utf8(&bytes[3..5]).ok()?.parse().ok()?;
  NaiveTime::from_hms_opt(hour, minute, 0)
}

pub(crate) fn parse_csv_ids(raw: &str, max_items: usize, invalid_msg: &'static str, name: &'static str) -> std::result::Result<Vec<String>, (u16, Cow<'static, str>)> {
  let mut unique = BTreeSet::new();
  for part in raw.split(',') {
    let trimmed = part.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_IDENTIFIER_BYTES {
      return Err((400, Cow::Borrowed(invalid_msg)));
    }
    unique.insert(trimmed.to_owned());
    if unique.len() > max_items {
      return Err((400, Cow::Owned(format!("Too many {name} values; maximum is {max_items}"))));
    }
  }
  Ok(unique.into_iter().collect())
}

pub(crate) fn parse_date(value: &str) -> Option<NaiveDate> {
  let trimmed = value.trim();
  let bytes = trimmed.as_bytes();
  let (y, m, d) = match bytes.len() {
    8 if bytes.iter().all(u8::is_ascii_digit) => (&trimmed[0..4], &trimmed[4..6], &trimmed[6..8]),
    10 if bytes[4] == b'-' && bytes[7] == b'-' && bytes[..4].iter().chain(&bytes[5..7]).chain(&bytes[8..10]).all(u8::is_ascii_digit) => (&trimmed[0..4], &trimmed[5..7], &trimmed[8..10]),
    _ => return None,
  };
  let year: i32 = y.parse().ok()?;
  let month: u32 = m.parse().ok()?;
  let day: u32 = d.parse().ok()?;
  (year >= 1000).then(|| NaiveDate::from_ymd_opt(year, month, day)).flatten()
}

pub(crate) fn date_to_yyyymmdd(date: NaiveDate) -> i32 {
  date.year() * 10_000 + (date.month() as i32) * 100 + (date.day() as i32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ServiceDate {
  pub(crate) yyyymmdd: i32,
  pub(crate) weekday: &'static str,
}

impl ServiceDate {
  pub(crate) fn from_naive_date(date: NaiveDate) -> Self {
    let weekday = match date.weekday() {
      Weekday::Mon => "monday",
      Weekday::Tue => "tuesday",
      Weekday::Wed => "wednesday",
      Weekday::Thu => "thursday",
      Weekday::Fri => "friday",
      Weekday::Sat => "saturday",
      Weekday::Sun => "sunday",
    };
    Self { yyyymmdd: date_to_yyyymmdd(date), weekday }
  }
}

pub(crate) fn current_time(env: &Env) -> Result<DateTime<Utc>> {
  env
    .var("WORKER_TEST_NOW")
    .ok()
    .and_then(|v| DateTime::parse_from_rfc3339(&v.to_string()).ok())
    .map(|dt| dt.with_timezone(&Utc))
    .or_else(|| DateTime::from_timestamp_millis(Date::now().as_millis() as i64))
    .ok_or_else(|| worker::Error::RustError("Invalid system time".into()))
}

pub(crate) fn default_timezone(env: &Env) -> Result<Tz> {
  parse_required_var(env, "WORKER_DEFAULT_TIMEZONE", parse_timezone, "must be a valid IANA timezone")
}

fn cors_allow_origin(env: &Env) -> Result<String> {
  parse_required_var(env, "WORKER_CORS_ALLOW_ORIGIN", |raw| parse_non_empty(raw).map(str::to_owned), "must not be empty")
}

pub(crate) fn max_rows(env: &Env) -> Result<u32> {
  parse_required_var(env, "WORKER_SQL_MAX_ROWS", |raw| parse_int_in_range(raw, 1, u32::MAX), "must be a positive integer")
}

pub(crate) fn api_cache_control(env: &Env) -> Result<String> {
  let seconds = parse_required_var(env, "WORKER_API_CACHE_TTL_SECONDS", |raw| parse_int_in_range(raw, 0, MAX_TTL_SECONDS), "must be a non-negative integer")?;
  Ok(format!("public, max-age={seconds}"))
}

pub(crate) fn map_max_routes(env: &Env) -> Result<usize> {
  parse_required_var(env, "WORKER_MAP_MAX_ROUTES", |raw| parse_int_in_range(raw, 1, usize::MAX), "must be a positive integer")
}

pub(crate) fn map_cache_expire_time(env: &Env) -> Result<NaiveTime> {
  parse_required_var(env, "WORKER_MAP_CACHE_EXPIRE_TIME", parse_hh_mm, "must be HH:MM in 24-hour format")
}

pub(crate) fn schedule_max_bytes(env: &Env) -> Result<usize> {
  parse_required_var(env, "WORKER_SCHEDULE_MAX_BYTES", |raw| parse_int_in_range(raw, 1, usize::MAX), "must be a positive integer")
}

pub(crate) fn schedule_max_rows(env: &Env) -> Result<usize> {
  parse_required_var(env, "WORKER_SCHEDULE_MAX_ROWS", |raw| parse_int_in_range(raw, 1, usize::MAX), "must be a positive integer")
}

pub(crate) fn fares_max_bytes(env: &Env) -> Result<usize> {
  parse_required_var(env, "WORKER_FARES_MAX_BYTES", |raw| parse_int_in_range(raw, 1, usize::MAX), "must be a positive integer")
}

pub(crate) fn fares_max_rows(env: &Env) -> Result<usize> {
  parse_required_var(env, "WORKER_FARES_MAX_ROWS", |raw| parse_int_in_range(raw, 1, usize::MAX), "must be a positive integer")
}

#[event(fetch)]
pub async fn fetch_route(mut req: Request, env: Env, ctx: Context) -> Result<Response> {
  console_error_panic_hook::set_once();
  let cors_origin = cors_allow_origin(&env)?;
  let url = req.url()?;

  let path = url.path();
  let mut segments = path.trim_matches('/').split('/');

  let response = if req.method() == Method::Options {
    let mut response = Response::empty()?.with_status(204);
    response.headers_mut().set("Access-Control-Allow-Methods", "GET, POST, PUT, OPTIONS")?;
    response.headers_mut().set("Access-Control-Allow-Headers", "Content-Type, Authorization, X-Admin-Key")?;
    response
  } else {
    let seg0 = segments.next();
    let seg1 = segments.next();
    let seg2 = segments.next();
    let seg3 = segments.next();
    let cache_tag = if req.method() == Method::Get
      && let (Some(provider), Some(route)) = (seg0, seg1)
      && !provider.is_empty()
      && matches!(route, "status" | "busyness" | "map" | "route-adjustments" | "fares" | "data")
    {
      let p = provider.to_ascii_lowercase();
      Some(format!("{p},{p}:{route}"))
    } else {
      None
    };
    let result = match (seg0, seg1, seg2, seg3) {
      (Some(provider), Some("status"), None, None) => status::handle(&req, &env, ctx, &url, provider).await,
      (Some(provider), Some("busyness"), None, None) => busyness::handle(&req, &env, ctx, &url, provider).await,
      (Some(provider), Some("map"), None, None) => map::handle(&req, &env, ctx, &url, provider).await,
      (Some(provider), Some("route-adjustments"), None, None) => route_adjustments::handle(&mut req, &env, ctx, &url, provider).await,
      (Some(provider), Some("fares"), None, None) => fares::handle(&mut req, &env, ctx, &url, provider).await,
      (Some(provider), Some("sql"), None, None) => sql::handle(&mut req, &env, provider).await,
      (Some(provider), Some("schedule"), None, None) => schedule::handle(&mut req, &env, ctx, &url, provider).await,
      (Some(provider), Some("data"), Some(table_name), None) => data::handle(&req, &env, &url, provider, table_name).await,
      (Some(""), None, None, None) | (None, None, None, None) => Response::ok("Worker is running. Use /<provider>/status to check GTFS import progress."),
      _ => Response::error("Not Found", 404),
    };
    match result {
      Ok(mut response) => {
        if let Some(tag) = cache_tag
          && response.status_code() == 200
        {
          let headers = response.headers().clone();
          headers.set("Cache-Tag", &tag)?;
          response = response.with_headers(headers);
        }
        response
      }
      Err(err) => {
        if is_d1_row_read_limit_error(&err) {
          worker::console_warn!("D1 row read limit exceeded: {err}");
          d1_row_read_limit_response()?
        } else {
          worker::console_error!("Unhandled route error: {err}");
          Response::error("Internal Server Error", 500)?
        }
      }
    }
  };
  // Clone headers because responses retrieved from Cache::default() have immutable JS headers.
  let headers = response.headers().clone();
  headers.set("Access-Control-Allow-Origin", &cors_origin)?;
  Ok(response.with_headers(headers))
}

#[cfg(test)]
#[path = "../../test/unit/worker/lib.rs"]
mod tests;
