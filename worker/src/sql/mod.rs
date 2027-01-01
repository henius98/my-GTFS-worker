use worker::js_sys::{Object, Reflect};
use worker::wasm_bindgen::JsValue;
use worker::{Env, Method, Request, Response, Result};

use crate::auth::{self, AnonymousAccess, AuthErrorFormat};
use crate::database;

#[path = "../../../scripts/sql_strings.rs"]
mod sql_strings;
use sql_strings::strip_sql_strings;

const QUERY_SQL: &str = include_str!("query.sql");
const MAX_SQL_BODY_BYTES: usize = 100_000;

fn build_wrapped_query(sql: &str, max_rows: u32) -> String {
  QUERY_SQL.trim_end().replace("__LIMIT__", &max_rows.to_string()).replace("__SQL__", sql)
}

pub async fn handle(req: &mut Request, env: &Env, provider: &str) -> Result<Response> {
  if req.method() != Method::Post {
    return crate::method_not_allowed("POST", false);
  }

  if let Some(auth_response) = auth::require_admin(req, env, AnonymousAccess::AllowIfSqlEnabled, AuthErrorFormat::PlainText)? {
    return Ok(auth_response);
  }

  if let Some(raw_len) = req.headers().get("Content-Length").ok().flatten()
    && let Ok(content_len) = raw_len.trim().parse::<usize>()
    && content_len > MAX_SQL_BODY_BYTES
  {
    return Response::error(format!("SQL query exceeds maximum size of {MAX_SQL_BODY_BYTES} bytes"), 413);
  }

  let body_bytes = req.bytes().await?;
  if body_bytes.len() > MAX_SQL_BODY_BYTES {
    return Response::error(format!("SQL query exceeds maximum size of {MAX_SQL_BODY_BYTES} bytes"), 413);
  }

  let Ok(raw_sql) = String::from_utf8(body_bytes) else {
    return Response::error("SQL query must be valid UTF-8", 400);
  };
  let sql = raw_sql.trim();
  let sql = sql.strip_suffix(';').unwrap_or(sql).trim_end();
  if sql.is_empty() {
    return Response::error("SQL query is required", 400);
  }
  let sql_without_strings = strip_sql_strings(sql);
  if !sql.split_whitespace().next().is_some_and(|keyword| keyword.eq_ignore_ascii_case("SELECT") || keyword.eq_ignore_ascii_case("WITH"))
    || sql_without_strings.contains(';')
    || sql_without_strings.contains("--")
    || sql_without_strings.contains("/*")
  {
    return Response::error("Only one SELECT query without comments is allowed", 400);
  }

  let d1 = match database::for_provider(env, provider, "sql") {
    Ok(db) => db,
    Err(_) => return database::provider_not_found(provider),
  };

  // A subquery accepts SELECT statements (including WITH ... SELECT) but rejects writes. Cap returned rows as in /data.
  let query = build_wrapped_query(sql, super::max_rows(env)?);
  let statement = d1.prepare(query);
  let details = match d1.query_raw_results("sql", &statement).await {
    Ok(details) => details,
    Err(err) if crate::is_d1_row_read_limit_error(&err) => return Err(err),
    Err(err) => return Response::error(format!("Query error: {err}"), 400),
  };

  let response_data = Object::new();
  Reflect::set(&response_data, &JsValue::from_str("data"), &details)?;
  database::json_response_from_js(&response_data)
}

#[cfg(test)]
#[path = "../../../test/unit/worker/sql/mod.rs"]
mod tests;
