use crate::config::{ProviderConfig, RuntimeConfig};
use crate::d1::{CUSTOM_FARE_MEDIA_TABLE, CUSTOM_FARES_TABLE, CUSTOM_RIDER_CATEGORIES_TABLE, Checkpoint, D1Client, D1Error, D1Query, FileImportStatus, FileProgressUpdate, StandaloneProgress};
use crate::error::ProcessorError;
use crate::feed::{FeedFetcher, FeedResponse};
use crate::ridership::{encode_statement_payloads, fnv1a_32_hex};
use crate::schema::SchemaCatalog;
use crate::workflow::ShutdownSignal;
use chrono::Utc;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub(crate) const FARES_PROGRESS_FILE: &str = "rapid_rail_fares.json";
const FARES_SYNC_VERSION: &str = "fares-v1";
const GET_RAIL_STOPS_SQL: &str = include_str!("../sql/get_rail_stops.sql");
const MAX_CONCURRENT_FARE_REQUESTS: usize = 24;
const PAIRS_PER_CHUNK: usize = 300;
const MAX_PAIR_FETCH_RETRIES: u32 = 3;
const MAX_FARE_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_SENTINEL_PAIRS: usize = 6;
const DEFAULT_CURRENCY: &str = "MYR";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct FaresSyncOutcome {
  pub(crate) rows_written: u64,
  pub(crate) write_budget_exhausted: bool,
  pub(crate) skipped: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RailStop {
  pub(crate) stop_id: String,
  pub(crate) route_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct PairFares {
  pub(crate) cash: Option<f64>,
  pub(crate) cashless: Option<f64>,
  pub(crate) concession: Option<f64>,
}

pub(crate) fn is_sal_route(route_id: &str) -> bool {
  let upper = route_id.trim().to_ascii_uppercase();
  matches!(upper.as_str(), "SA" | "SAL")
}

pub(crate) fn build_station_pairs(stops: &[RailStop]) -> Vec<(String, String)> {
  let mut integrated = BTreeSet::new();
  let mut sal = BTreeSet::new();
  for stop in stops {
    let sid = stop.stop_id.trim();
    if sid.is_empty() {
      continue;
    }
    if is_sal_route(&stop.route_id) {
      sal.insert(sid.to_owned());
    } else {
      integrated.insert(sid.to_owned());
    }
  }
  let integrated: Vec<String> = integrated.into_iter().collect();
  let sal: Vec<String> = sal.into_iter().collect();

  let mut pairs = Vec::with_capacity((integrated.len() * integrated.len().saturating_sub(1)) / 2 + (sal.len() * sal.len().saturating_sub(1)) / 2);
  for i in 0..integrated.len() {
    for j in (i + 1)..integrated.len() {
      pairs.push((integrated[i].clone(), integrated[j].clone()));
    }
  }
  for i in 0..sal.len() {
    for j in (i + 1)..sal.len() {
      pairs.push((sal[i].clone(), sal[j].clone()));
    }
  }
  pairs
}

pub(crate) fn select_sentinel_pairs(stops: &[RailStop]) -> Vec<(String, String)> {
  let mut by_route: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
  for stop in stops {
    let sid = stop.stop_id.trim();
    if sid.is_empty() {
      continue;
    }
    let key = match stop.route_id.trim().to_ascii_uppercase().as_str() {
      "" => "_".to_owned(),
      "AG" | "PH" => "AG_PH".to_owned(),
      "SA" | "SAL" => "SA".to_owned(),
      other => other.to_owned(),
    };
    by_route.entry(key).or_default().insert(sid.to_owned());
  }

  let mut sentinels = Vec::new();
  for route_stops in by_route.values() {
    if let (Some(first), Some(last)) = (route_stops.first(), route_stops.last())
      && first != last
    {
      sentinels.push((first.clone(), last.clone()));
      if sentinels.len() >= MAX_SENTINEL_PAIRS {
        break;
      }
    }
  }
  if sentinels.is_empty()
    && let Some(first_pair) = build_station_pairs(stops).into_iter().next()
  {
    sentinels.push(first_pair);
  }
  sentinels
}

fn stations_fingerprint(stops: &[RailStop]) -> String {
  let mut entries: Vec<(&str, bool)> = stops.iter().map(|stop| (stop.stop_id.trim(), is_sal_route(&stop.route_id))).filter(|(sid, _)| !sid.is_empty()).collect();
  entries.sort_unstable();
  entries.dedup();
  let mut buf = String::new();
  for (sid, is_sal) in entries {
    buf.push_str(sid);
    buf.push(':');
    buf.push(if is_sal { '1' } else { '0' });
    buf.push('\n');
  }
  fnv1a_32_hex(&buf)
}

fn sentinels_fingerprint(sentinels: &[((String, String), PairFares)]) -> String {
  let mut buf = String::new();
  for ((from, to), fares) in sentinels {
    buf.push_str(from);
    buf.push('>');
    buf.push_str(to);
    buf.push('=');
    let fmt = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |n| format!("{n:.2}"));
    buf.push_str(&fmt(fares.cash));
    buf.push(',');
    buf.push_str(&fmt(fares.cashless));
    buf.push(',');
    buf.push_str(&fmt(fares.concession));
    buf.push('\n');
  }
  fnv1a_32_hex(&buf)
}

fn parse_fare_amount(value: Option<&Value>) -> Option<f64> {
  let val = value?;
  let parsed = match val {
    Value::Number(n) => n.as_f64(),
    Value::String(s) => {
      let trimmed = s.trim();
      if trimmed.is_empty() { None } else { trimmed.parse::<f64>().ok() }
    }
    _ => None,
  }?;
  (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

pub(crate) fn parse_geoservice_fare_json(bytes: &[u8]) -> Result<PairFares, ProcessorError> {
  let root: Value = serde_json::from_slice(bytes)?;
  let Some(fares) = root.get("fares").and_then(Value::as_object) else {
    return Err(ProcessorError::Invariant("MyRapid geoservice fare response missing 'fares' object".to_owned()));
  };
  let cash = parse_fare_amount(fares.get("cash")).or_else(|| parse_fare_amount(fares.get("adult"))).or_else(|| parse_fare_amount(fares.get("fare")));
  let cashless = parse_fare_amount(fares.get("cashless"));
  let concession = parse_fare_amount(fares.get("consession")).or_else(|| parse_fare_amount(fares.get("concession")));
  Ok(PairFares { cash, cashless, concession })
}

pub(crate) fn build_pair_url(base_url: &str, from: &str, to: &str) -> Result<String, ProcessorError> {
  let mut url = reqwest::Url::parse(base_url).map_err(|err| ProcessorError::Invariant(format!("Invalid fares_url {base_url:?}: {err}")))?;
  url.query_pairs_mut().append_pair("agency", "rapidkl").append_pair("from", from).append_pair("to", to);
  Ok(url.into())
}

async fn fetch_pair_fares(feed_fetcher: &dyn FeedFetcher, base_url: &str, from: &str, to: &str, shutdown: &ShutdownSignal) -> Result<(PairFares, u64), ProcessorError> {
  let url = build_pair_url(base_url, from, to)?;
  let mut attempt = 0_u32;
  let mut backoff = Duration::from_millis(250);
  loop {
    if shutdown.is_triggered() {
      return Err(ProcessorError::Invariant("shutdown requested during fare fetch".to_owned()));
    }
    let result = async {
      let FeedResponse::Stream(mut stream) = feed_fetcher.fetch(&url, None).await? else {
        return Err(ProcessorError::Invariant(format!("unexpected 304 Not Modified for {url}")));
      };
      let mut body = Vec::new();
      while let Some(chunk) = stream.body.next_chunk().await? {
        if body.len().saturating_add(chunk.len()) > MAX_FARE_RESPONSE_BYTES {
          return Err(ProcessorError::Invariant(format!("fare response for {from}->{to} exceeded {MAX_FARE_RESPONSE_BYTES} bytes")));
        }
        body.extend_from_slice(&chunk);
      }
      let len = body.len() as u64;
      let parsed = parse_geoservice_fare_json(&body)?;
      Ok((parsed, len))
    }
    .await;

    match result {
      Ok(ok) => return Ok(ok),
      Err(err) => {
        if attempt >= MAX_PAIR_FETCH_RETRIES || shutdown.is_triggered() {
          return Err(err);
        }
        attempt += 1;
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(2));
      }
    }
  }
}

async fn fetch_pairs_batch(
  feed_fetcher: Arc<dyn FeedFetcher>,
  base_url: &str,
  pairs: &[(String, String)],
  shutdown: &ShutdownSignal,
) -> Result<(Vec<((String, String), PairFares)>, u64), ProcessorError> {
  let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_FARE_REQUESTS));
  let mut tasks = JoinSet::new();
  for (idx, (from, to)) in pairs.iter().enumerate() {
    let fetcher = feed_fetcher.clone();
    let url = base_url.to_owned();
    let from = from.clone();
    let to = to.clone();
    let sem = semaphore.clone();
    let task_shutdown = shutdown.clone();
    tasks.spawn(async move {
      let _permit = sem.acquire_owned().await.map_err(|err| ProcessorError::Invariant(format!("fare semaphore closed: {err}")))?;
      let (fares, bytes) = fetch_pair_fares(fetcher.as_ref(), &url, &from, &to, &task_shutdown).await?;
      Ok::<_, ProcessorError>((idx, from, to, fares, bytes))
    });
  }

  let mut ordered: Vec<Option<((String, String), PairFares)>> = vec![None; pairs.len()];
  let mut total_bytes = 0_u64;
  while let Some(joined) = tasks.join_next().await {
    let (idx, from, to, fares, bytes) = joined.map_err(|err| ProcessorError::Invariant(format!("fare fetch task failed: {err}")))??;
    ordered[idx] = Some(((from, to), fares));
    total_bytes = total_bytes.saturating_add(bytes);
  }
  let results = ordered.into_iter().map(|entry| entry.ok_or_else(|| ProcessorError::Invariant("missing fare fetch result".to_owned()))).collect::<Result<Vec<_>, _>>()?;
  Ok((results, total_bytes))
}

async fn fetch_rail_stops(d1_client: &D1Client, db_id: &str) -> Result<Vec<RailStop>, D1Error> {
  let rows = d1_client.select_rows(db_id, GET_RAIL_STOPS_SQL, Vec::new()).await?;
  let mut stops = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(stop_id) = row.get("stop_id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned) else {
      continue;
    };
    let route_id = row.get("route_id").and_then(Value::as_str).map(str::trim).unwrap_or("").to_owned();
    stops.push(RailStop { stop_id, route_id });
  }
  Ok(stops)
}

fn expand_pair_rows(from: &str, to: &str, fares: PairFares, updated_at: &str) -> Vec<Value> {
  let mut rows = Vec::with_capacity(6);
  let mut push_pair = |origin: &str, dest: &str| {
    if let Some(amount) = fares.cash {
      rows.push(json!([origin, dest, "", "adult", "cash", amount, DEFAULT_CURRENCY, updated_at]));
    }
    if let Some(amount) = fares.cashless {
      rows.push(json!([origin, dest, "", "adult", "cashless", amount, DEFAULT_CURRENCY, updated_at]));
    }
    if let Some(amount) = fares.concession {
      rows.push(json!([origin, dest, "", "concession", "cashless", amount, DEFAULT_CURRENCY, updated_at]));
    }
  };
  push_pair(from, to);
  push_pair(to, from);
  rows
}

pub(crate) async fn sync_provider_fares(
  d1_client: &D1Client,
  feed_fetcher: Arc<dyn FeedFetcher>,
  provider: &ProviderConfig,
  runtime: &RuntimeConfig,
  max_rows: u64,
  shutdown: &ShutdownSignal,
) -> Result<FaresSyncOutcome, ProcessorError> {
  let Some(fares_url) = provider.fares_url.as_deref().map(str::trim).filter(|url| !url.is_empty()) else {
    return Ok(FaresSyncOutcome { skipped: true, ..FaresSyncOutcome::default() });
  };

  if provider.name != "rapid-rail-kl" {
    return Err(ProcessorError::Invariant(format!("fares_url is configured for unsupported provider {:?}", provider.name)));
  }

  if shutdown.is_triggered() || max_rows == 0 {
    return Ok(FaresSyncOutcome { skipped: true, ..FaresSyncOutcome::default() });
  }

  let cat_ddl = SchemaCatalog::staging_create_sql(&provider.name, CUSTOM_RIDER_CATEGORIES_TABLE)
    .ok_or_else(|| ProcessorError::Invariant(format!("Missing staging CREATE TABLE DDL for {}.{}", provider.name, CUSTOM_RIDER_CATEGORIES_TABLE)))?;
  let media_ddl = SchemaCatalog::staging_create_sql(&provider.name, CUSTOM_FARE_MEDIA_TABLE)
    .ok_or_else(|| ProcessorError::Invariant(format!("Missing staging CREATE TABLE DDL for {}.{}", provider.name, CUSTOM_FARE_MEDIA_TABLE)))?;
  let fares_ddl = SchemaCatalog::staging_create_sql(&provider.name, CUSTOM_FARES_TABLE)
    .ok_or_else(|| ProcessorError::Invariant(format!("Missing staging CREATE TABLE DDL for {}.{}", provider.name, CUSTOM_FARES_TABLE)))?;

  let stops = fetch_rail_stops(d1_client, &provider.database_id).await?;
  let pairs = build_station_pairs(&stops);
  if pairs.is_empty() {
    println!("[{}] Deferring fares sync: GTFS stops table is not populated yet.", provider.name);
    return Ok(FaresSyncOutcome { skipped: true, ..FaresSyncOutcome::default() });
  }

  let sentinels = select_sentinel_pairs(&stops);
  let (sentinel_results, sentinel_bytes) = fetch_pairs_batch(feed_fetcher.clone(), fares_url, &sentinels, shutdown).await?;
  let version_crc = format!("{FARES_SYNC_VERSION}:{}:{}", stations_fingerprint(&stops), sentinels_fingerprint(&sentinel_results));

  let progress_rows = d1_client.get_files_progress(&provider.database_id).await?;
  let stored = progress_rows.iter().find(|row| row.file_name == FARES_PROGRESS_FILE);
  if let Some(row) = stored
    && row.status == FileImportStatus::Completed
    && row.crc == version_crc
  {
    println!("[{}] Fares unchanged ({}). Skipping.", provider.name, version_crc);
    return Ok(FaresSyncOutcome { skipped: true, ..FaresSyncOutcome::default() });
  }

  let cat_cols = SchemaCatalog::table_columns(&provider.name, CUSTOM_RIDER_CATEGORIES_TABLE)
    .ok_or_else(|| ProcessorError::Invariant(format!("Missing schema columns for {}.{}", provider.name, CUSTOM_RIDER_CATEGORIES_TABLE)))?;
  let media_cols = SchemaCatalog::table_columns(&provider.name, CUSTOM_FARE_MEDIA_TABLE)
    .ok_or_else(|| ProcessorError::Invariant(format!("Missing schema columns for {}.{}", provider.name, CUSTOM_FARE_MEDIA_TABLE)))?;
  let fares_cols =
    SchemaCatalog::table_columns(&provider.name, CUSTOM_FARES_TABLE).ok_or_else(|| ProcessorError::Invariant(format!("Missing schema columns for {}.{}", provider.name, CUSTOM_FARES_TABLE)))?;

  let (mut pair_checkpoint, mut total_bytes) = match stored {
    Some(row) if row.status == FileImportStatus::InProgress && row.crc == version_crc && (row.checkpoint.line as usize) <= pairs.len() => {
      println!("[{}] Resuming Rapid Rail fares staging from pair {}/{} ({}).", provider.name, row.checkpoint.line, pairs.len(), version_crc);
      (row.checkpoint.line as usize, row.checkpoint.byte)
    }
    _ => {
      println!("[{}] Starting fresh Rapid Rail fares sync for {} station pairs ({}).", provider.name, pairs.len(), version_crc);
      match d1_client.prepare_standalone_tables(&provider.database_id, &[(CUSTOM_RIDER_CATEGORIES_TABLE, cat_ddl), (CUSTOM_FARE_MEDIA_TABLE, media_ddl), (CUSTOM_FARES_TABLE, fares_ddl)]).await {
        Ok(()) => {}
        Err(D1Error::WriteBudgetExhausted { .. }) => {
          println!("[{}] Deferred fares staging setup due to write budget", provider.name);
          return Ok(FaresSyncOutcome { rows_written: 0, write_budget_exhausted: true, skipped: true });
        }
        Err(err) => return Err(err.into()),
      }

      let cat_staging = SchemaCatalog::staging_table_name(CUSTOM_RIDER_CATEGORIES_TABLE);
      let media_staging = SchemaCatalog::staging_table_name(CUSTOM_FARE_MEDIA_TABLE);
      let fares_staging = SchemaCatalog::staging_table_name(CUSTOM_FARES_TABLE);
      let cat_sql = SchemaCatalog::positional_insert_sql(&cat_staging, cat_cols);
      let media_sql = SchemaCatalog::positional_insert_sql(&media_staging, media_cols);
      let preserve_cat_sql = format!(
        "INSERT OR REPLACE INTO {} SELECT {} FROM {}",
        SchemaCatalog::quote_identifier(&cat_staging),
        cat_cols.iter().map(|c| SchemaCatalog::quote_identifier(c)).collect::<Vec<_>>().join(", "),
        SchemaCatalog::quote_identifier(CUSTOM_RIDER_CATEGORIES_TABLE),
      );
      let preserve_media_sql = format!(
        "INSERT OR REPLACE INTO {} SELECT {} FROM {}",
        SchemaCatalog::quote_identifier(&media_staging),
        media_cols.iter().map(|c| SchemaCatalog::quote_identifier(c)).collect::<Vec<_>>().join(", "),
        SchemaCatalog::quote_identifier(CUSTOM_FARE_MEDIA_TABLE),
      );
      let preserve_admin_fares_sql = format!(
        "INSERT OR IGNORE INTO {} SELECT {} FROM {} WHERE route_id <> '' OR from_stop_id = '' OR to_stop_id = '' OR NOT ((rider_category_id = 'adult' AND fare_media_id IN ('cash', 'cashless')) OR (rider_category_id = 'concession' AND fare_media_id = 'cashless'))",
        SchemaCatalog::quote_identifier(&fares_staging),
        fares_cols.iter().map(|c| SchemaCatalog::quote_identifier(c)).collect::<Vec<_>>().join(", "),
        SchemaCatalog::quote_identifier(CUSTOM_FARES_TABLE),
      );
      let cat_payload = serde_json::to_string(&json!([["adult", "Adult", 1], ["concession", "Concession", 0]]))?;
      let media_payload = serde_json::to_string(&json!([["cashless", "Cashless", 2], ["cash", "Cash", 0]]))?;
      let seed_queries = [
        D1Query { sql: &cat_sql, params: vec![Value::String(cat_payload)] },
        D1Query { sql: &media_sql, params: vec![Value::String(media_payload)] },
        D1Query { sql: &preserve_cat_sql, params: Vec::new() },
        D1Query { sql: &preserve_media_sql, params: Vec::new() },
        D1Query { sql: &preserve_admin_fares_sql, params: Vec::new() },
      ];
      match d1_client.execute_import_batch(&provider.database_id, &seed_queries, 32).await {
        Ok(_) => {}
        Err(D1Error::WriteBudgetExhausted { .. }) => {
          return Ok(FaresSyncOutcome { rows_written: 0, write_budget_exhausted: true, skipped: true });
        }
        Err(err) => return Err(err.into()),
      }
      d1_client
        .upsert_standalone_progress(&provider.database_id, StandaloneProgress { file: FARES_PROGRESS_FILE, crc: &version_crc, row_count: 0, byte_size: sentinel_bytes }, FileImportStatus::InProgress)
        .await?;
      (0_usize, sentinel_bytes)
    }
  };

  let fares_writes_per_row = SchemaCatalog::max_writes_per_staging_row(&provider.name, CUSTOM_FARES_TABLE);
  let fares_insert_sql = SchemaCatalog::positional_insert_sql(&SchemaCatalog::staging_table_name(CUSTOM_FARES_TABLE), fares_cols);
  let max_rows_per_stmt = runtime.query_statement_batch_size;
  let max_payload_bytes = usize::try_from(runtime.max_statement_payload_bytes).unwrap_or(usize::MAX);
  let updated_at = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();

  let initial_pair_checkpoint = pair_checkpoint;
  let mut rows_written = 0_u64;
  let mut write_budget_exhausted = false;

  while pair_checkpoint < pairs.len() {
    if shutdown.is_triggered() {
      println!("[{}] Shutdown requested during fares staging at pair {}/{}; checkpoint preserved.", provider.name, pair_checkpoint, pairs.len());
      return Ok(FaresSyncOutcome { rows_written, write_budget_exhausted, skipped: false });
    }
    let remaining_workflow_rows = max_rows.saturating_sub(rows_written);
    if remaining_workflow_rows < 6 {
      println!("[{}] Workflow row cap reached during fares staging at pair {}/{}; checkpoint preserved.", provider.name, pair_checkpoint, pairs.len());
      return Ok(FaresSyncOutcome { rows_written, write_budget_exhausted, skipped: false });
    }

    let max_pairs_by_rows = usize::try_from(remaining_workflow_rows / 6).unwrap_or(PAIRS_PER_CHUNK).clamp(1, PAIRS_PER_CHUNK);
    let chunk_end = (pair_checkpoint + max_pairs_by_rows).min(pairs.len());
    let chunk_pairs = &pairs[pair_checkpoint..chunk_end];
    let worst_case_writes = (chunk_pairs.len() as u64).saturating_mul(6).saturating_mul(fares_writes_per_row);
    if d1_client.remaining_data_writes() < worst_case_writes {
      println!("[{}] Pausing fares staging at pair {}/{}: requires ~{} writes with {} remaining", provider.name, pair_checkpoint, pairs.len(), worst_case_writes, d1_client.remaining_data_writes());
      write_budget_exhausted = true;
      break;
    }

    let (fetched, chunk_bytes) = fetch_pairs_batch(feed_fetcher.clone(), fares_url, chunk_pairs, shutdown).await?;
    total_bytes = total_bytes.saturating_add(chunk_bytes);

    let mut checkpoint_reservation = match d1_client.reserve_checkpoint().await {
      Ok(res) => Some(res),
      Err(D1Error::WriteBudgetExhausted { .. }) => {
        write_budget_exhausted = true;
        break;
      }
      Err(err) => return Err(err.into()),
    };

    let chunk_updated_at = updated_at.clone();
    let payloads = tokio::task::spawn_blocking(move || {
      let mut chunk_rows = Vec::with_capacity(fetched.len() * 6);
      for ((from, to), fares) in fetched {
        chunk_rows.extend(expand_pair_rows(&from, &to, fares, &chunk_updated_at));
      }
      encode_statement_payloads(&chunk_rows, max_rows_per_stmt, max_payload_bytes, |row| Ok(row.clone()))
    })
    .await
    .map_err(|err| ProcessorError::Invariant(format!("fares serialization task failed: {err}")))??;
    let mut chunk_rows_staged = 0_u64;
    for stmt_chunk in payloads.chunks(runtime.d1_statements_per_request.max(1)) {
      let queries = stmt_chunk.iter().map(|(payload, _)| D1Query { sql: &fares_insert_sql, params: vec![Value::String(payload.clone())] }).collect::<Vec<_>>();
      let stmt_rows: u64 = stmt_chunk.iter().map(|(_, count)| *count).sum();
      let estimated_writes = stmt_rows.saturating_mul(fares_writes_per_row);
      match d1_client.execute_import_batch(&provider.database_id, &queries, estimated_writes).await {
        Ok(_) => chunk_rows_staged = chunk_rows_staged.saturating_add(stmt_rows),
        Err(D1Error::WriteBudgetExhausted { .. }) => {
          if let Some(res) = checkpoint_reservation.take() {
            let _ = res.settle(0);
          }
          write_budget_exhausted = true;
          break;
        }
        Err(err) => return Err(err.into()),
      }
    }

    if write_budget_exhausted {
      break;
    }

    pair_checkpoint = chunk_end;
    rows_written = rows_written.saturating_add(chunk_rows_staged);
    if let Some(res) = checkpoint_reservation.take() {
      d1_client
        .save_file_progress(
          res,
          &provider.database_id,
          FileProgressUpdate { file: FARES_PROGRESS_FILE, checkpoint: Checkpoint { line: pair_checkpoint as u64, byte: total_bytes }, status: FileImportStatus::InProgress },
        )
        .await?;
    }
  }

  if pair_checkpoint < pairs.len() {
    return Ok(FaresSyncOutcome { rows_written, write_budget_exhausted, skipped: false });
  }

  let total_staged_rows = rows_written.saturating_add((initial_pair_checkpoint as u64).saturating_mul(6));
  let progress = StandaloneProgress { file: FARES_PROGRESS_FILE, crc: &version_crc, row_count: total_staged_rows, byte_size: total_bytes };
  match d1_client.commit_standalone_tables_swap(&provider.database_id, &[CUSTOM_RIDER_CATEGORIES_TABLE, CUSTOM_FARE_MEDIA_TABLE, CUSTOM_FARES_TABLE], progress).await {
    Ok(()) => {
      println!("[{}] Swapped {} ({} pairs synced, {} rows staged in this run).", provider.name, CUSTOM_FARES_TABLE, pairs.len(), rows_written);
      Ok(FaresSyncOutcome { rows_written, write_budget_exhausted: false, skipped: false })
    }
    Err(D1Error::WriteBudgetExhausted { .. }) => {
      println!("[{}] Deferred fares swap due to write budget", provider.name);
      Ok(FaresSyncOutcome { rows_written, write_budget_exhausted: true, skipped: false })
    }
    Err(err) => Err(err.into()),
  }
}

#[cfg(test)]
#[path = "../../../test/unit/importer/fares.rs"]
pub(crate) mod tests;
