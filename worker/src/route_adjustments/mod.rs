use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use worker::{Cache, Context, D1Type, Env, Method, Request, Response, Result, Url};

use crate::auth::{self, AnonymousAccess, AuthErrorFormat};
use crate::database;

const LIST_SQL: &str = include_str!("sql/list.sql");
const EXISTING_ROUTES_SQL: &str = "SELECT route_id FROM routes WHERE route_id IN (SELECT value FROM json_each(?1))";
const UPSERT_SQL: &str = include_str!("sql/upsert.sql");

const MIN_ADJUSTMENT_SECS: i64 = -3600;
const MAX_ADJUSTMENT_SECS: i64 = 3600;
const MAX_PAYLOAD_BYTES: usize = 65_536;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateAdjustmentsPayload {
  adjustments: BTreeMap<String, i64>,
}

#[derive(Deserialize)]
struct ExistingRouteRow {
  route_id: String,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct RouteAdjustment {
  route_id: String,
  route_short_name: Option<String>,
  route_long_name: Option<String>,
  adjustment_secs: i64,
  updated_at: Option<String>,
}

#[derive(Serialize)]
struct RouteAdjustmentsResponse {
  provider: String,
  adjustments: Vec<RouteAdjustment>,
}

pub(crate) fn canonical_cache_key(url: &Url, provider: &str) -> String {
  crate::canonical_cache_url(url, provider, "route-adjustments").to_string()
}

fn normalize_updates(payload: UpdateAdjustmentsPayload) -> std::result::Result<BTreeMap<String, i64>, String> {
  if payload.adjustments.is_empty() {
    return Err("adjustments must contain at least one route_id".to_owned());
  }

  let mut normalized = BTreeMap::new();
  for (raw_route_id, adjustment_secs) in payload.adjustments {
    let route_id = raw_route_id.trim();
    if route_id.is_empty() || route_id.len() > crate::MAX_IDENTIFIER_BYTES {
      return Err(format!("Invalid route_id '{raw_route_id}'; must be 1 to {} bytes", crate::MAX_IDENTIFIER_BYTES));
    }
    if !(MIN_ADJUSTMENT_SECS..=MAX_ADJUSTMENT_SECS).contains(&adjustment_secs) {
      return Err(format!("Invalid adjustment_secs {adjustment_secs} for route_id '{route_id}'; must be between {MIN_ADJUSTMENT_SECS} and {MAX_ADJUSTMENT_SECS}"));
    }
    if normalized.insert(route_id.to_owned(), adjustment_secs).is_some() {
      return Err(format!("Duplicate route_id '{route_id}'"));
    }
  }

  Ok(normalized)
}

async fn handle_get(env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  if url.query_pairs().next().is_some() {
    return crate::json_error(400, "Unexpected query parameter");
  }

  if !crate::data::schema::has_route_time_adjustments(provider) {
    return crate::json_error(404, "Route time adjustments are not available for this provider");
  }

  let cache_control = crate::api_cache_control(env)?;
  let cache_key = canonical_cache_key(url, provider);
  if let Ok(Some(response)) = Cache::default().get(&cache_key, false).await {
    let headers = response.headers().clone();
    headers.set("Cache-Control", &cache_control)?;
    return Ok(response.with_headers(headers));
  }

  let db = match database::for_provider(env, provider, "route-adjustments") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };

  let stmt = db.prepare(LIST_SQL);
  let result = db.all("list_route_time_adjustments", &stmt).await?;
  if !result.success() {
    return crate::json_error(503, "Route time adjustments are unavailable");
  }

  let adjustments = result.results::<RouteAdjustment>()?;
  let payload = RouteAdjustmentsResponse { provider: provider.to_ascii_lowercase(), adjustments };
  let mut response = Response::from_json(&payload)?;
  crate::cache_response(&ctx, cache_key, &mut response, &cache_control)?;
  Ok(response)
}

async fn handle_put(req: &mut Request, env: &Env, url: &Url, provider: &str) -> Result<Response> {
  if let Some(auth_response) = auth::require_admin(req, env, AnonymousAccess::Deny, AuthErrorFormat::Json)? {
    return Ok(auth_response);
  }

  if !crate::data::schema::has_route_time_adjustments(provider) {
    return crate::json_error(404, "Route time adjustments are not available for this provider");
  }

  let db = match database::for_provider(env, provider, "route-adjustments") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, "Database is unavailable for this provider"),
  };

  let (payload, _) = match crate::read_json_body::<UpdateAdjustmentsPayload>(req, MAX_PAYLOAD_BYTES).await? {
    Ok(parsed) => parsed,
    Err(response) => return Ok(response),
  };

  let updates = match normalize_updates(payload) {
    Ok(updates) => updates,
    Err(message) => return crate::json_error(400, &message),
  };

  let route_ids: Vec<&str> = updates.keys().map(String::as_str).collect();
  let route_ids_json = serde_json::to_string(&route_ids)?;
  let existing_stmt = db.prepare(EXISTING_ROUTES_SQL).bind_refs(&D1Type::Text(&route_ids_json))?;
  let existing_result = db.all("existing_routes", &existing_stmt).await?;
  if !existing_result.success() {
    return crate::json_error(503, "Route lookup is unavailable");
  }
  let existing_ids: HashSet<String> = existing_result.results::<ExistingRouteRow>()?.into_iter().map(|row| row.route_id).collect();
  let unknown_ids: Vec<&str> = route_ids.into_iter().filter(|route_id| !existing_ids.contains(*route_id)).collect();
  if !unknown_ids.is_empty() {
    return crate::json_error(400, &format!("Unknown route_id: {}", unknown_ids.join(", ")));
  }

  let rows: Vec<(&str, i64)> = updates.iter().map(|(route_id, &secs)| (route_id.as_str(), secs)).collect();
  let updates_json = serde_json::to_string(&rows)?;
  let upsert_stmt = db.prepare(UPSERT_SQL).bind_refs(&D1Type::Text(&updates_json))?;
  let mut batch_results = db.batch(vec![("upsert_route_time_adjustments", upsert_stmt), ("list_route_time_adjustments", db.prepare(LIST_SQL))]).await?;
  if batch_results.iter().any(|result| !result.success()) {
    return crate::json_error(500, "Failed to save route time adjustments");
  }
  let list_result = batch_results.pop().ok_or_else(|| worker::Error::RustError("Missing route time adjustments result".into()))?;
  let adjustments = list_result.results::<RouteAdjustment>()?;

  crate::purge_cache_keys(vec![canonical_cache_key(url, provider)]).await;

  let mut response = Response::from_json(&RouteAdjustmentsResponse { provider: provider.to_ascii_lowercase(), adjustments })?;
  response.headers_mut().set("Cache-Control", "no-store")?;
  Ok(response)
}

pub async fn handle(req: &mut Request, env: &Env, ctx: Context, url: &Url, provider: &str) -> Result<Response> {
  match req.method() {
    Method::Get => handle_get(env, ctx, url, provider).await,
    Method::Put => handle_put(req, env, url, provider).await,
    _ => crate::method_not_allowed("GET, PUT", true),
  }
}

#[cfg(test)]
#[path = "../../../test/unit/worker/route_adjustments/mod.rs"]
mod tests;
