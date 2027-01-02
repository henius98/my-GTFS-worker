mod aggregate;
pub(crate) mod graph;
pub(crate) mod rapid_rail_kl;

pub use aggregate::{SegmentBusynessRow, StationBusynessRow};

use crate::config::{ProviderConfig, RuntimeConfig};
use crate::d1::{D1Client, D1Error, D1Query, FileImportStatus, StandaloneProgress};
use crate::error::ProcessorError;
use crate::feed::FeedStore;
use crate::normalize::{strip_etag_version, tag_etag_version};
use crate::ridership::aggregate::DayScope;
use crate::ridership::graph::{FrequencyWindowRow, TopologyEdgeRow};
use crate::schema::SchemaCatalog;
use crate::workflow::ShutdownSignal;
use chrono::{Datelike, Duration, Utc};
use serde_json::{Value, json};

pub(crate) const STATION_BUSYNESS_TABLE: &str = "station_busyness";
pub(crate) const SEGMENT_BUSYNESS_TABLE: &str = "segment_busyness";
pub(crate) const BUSYNESS_PROGRESS_FILE: &str = "station_busyness.parquet";
const BUSYNESS_ALGO_VERSION: &str = "busyness-v3";
const GET_RAIL_TOPOLOGY_SQL: &str = include_str!("../sql/get_rail_topology.sql");
const GET_RAIL_FREQUENCIES_SQL: &str = include_str!("../sql/get_rail_frequencies.sql");

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RidershipSyncOutcome {
  pub(crate) rows_written: u64,
  pub(crate) write_budget_exhausted: bool,
  pub(crate) skipped: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StagedUploadOutcome {
  rows_staged: u64,
  write_budget_exhausted: bool,
  shutdown_requested: bool,
}

pub(crate) fn fnv1a_32_hex(input: &str) -> String {
  fnv1a_32_bytes_hex(input.as_bytes())
}

fn fnv1a_32_bytes_hex(bytes: &[u8]) -> String {
  let mut hash = 0x811c_9dc5_u32;
  for &byte in bytes {
    hash ^= u32::from(byte);
    hash = hash.wrapping_mul(0x0100_0193);
  }
  format!("{hash:08x}")
}

fn hash_file_fnv1a_32_hex(path: &std::path::Path) -> Result<String, ProcessorError> {
  use std::io::Read;
  let mut file = std::fs::File::open(path)?;
  let mut hash = 0x811c_9dc5_u32;
  let mut buf = [0_u8; 16 * 1024];
  loop {
    let read = file.read(&mut buf)?;
    if read == 0 {
      break;
    }
    for &byte in &buf[..read] {
      hash ^= u32::from(byte);
      hash = hash.wrapping_mul(0x0100_0193);
    }
  }
  Ok(format!("{hash:08x}"))
}

fn ridership_version_tag(gtfs_etag: &str) -> String {
  let trimmed = gtfs_etag.trim();
  if trimmed.is_empty() { BUSYNESS_ALGO_VERSION.to_owned() } else { format!("{BUSYNESS_ALGO_VERSION}-{}", fnv1a_32_hex(trimmed)) }
}

fn conditional_ridership_etag<'a>(stored_crc: &'a str, version_tag: &str) -> Option<&'a str> {
  strip_etag_version(stored_crc, version_tag).filter(|&etag| etag != "no-etag")
}

fn versioned_ridership_etag(remote_etag: &str, version_tag: &str) -> String {
  if remote_etag.is_empty() { String::new() } else { tag_etag_version(remote_etag, version_tag) }
}

async fn fetch_rail_topology(d1_client: &D1Client, db_id: &str) -> Result<Vec<TopologyEdgeRow>, D1Error> {
  let rows = d1_client.select_rows(db_id, GET_RAIL_TOPOLOGY_SQL, Vec::new()).await?;
  let mut parsed = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(route_id) = row.get("route_id").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let Some(direction_id) = row.get("direction_id").and_then(Value::as_i64) else {
      continue;
    };
    let Some(stop_sequence) = row.get("stop_sequence").and_then(Value::as_i64) else {
      continue;
    };
    let Some(from_stop_id) = row.get("from_stop_id").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let Some(to_stop_id) = row.get("to_stop_id").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let direction_headsign = row.get("direction_headsign").and_then(Value::as_str).unwrap_or("").to_owned();
    let sample_departure_time = row.get("sample_departure_time").and_then(Value::as_str).map(str::to_owned);
    let sample_arrival_time = row.get("sample_arrival_time").and_then(Value::as_str).map(str::to_owned);
    let sample_next_departure_time = row.get("sample_next_departure_time").and_then(Value::as_str).map(str::to_owned);
    parsed.push(TopologyEdgeRow { route_id, direction_id, stop_sequence, from_stop_id, to_stop_id, direction_headsign, sample_departure_time, sample_arrival_time, sample_next_departure_time });
  }
  Ok(parsed)
}

async fn fetch_rail_frequencies(d1_client: &D1Client, db_id: &str, reference_yyyymmdd: i32) -> Result<Vec<FrequencyWindowRow>, D1Error> {
  let rows = d1_client.select_rows(db_id, GET_RAIL_FREQUENCIES_SQL, vec![reference_yyyymmdd.into()]).await?;
  let mut parsed = Vec::with_capacity(rows.len());
  let flag = |row: &Value, key: &str| -> bool { row.get(key).is_some_and(|val| val.as_i64().is_some_and(|n| n != 0) || val.as_bool().unwrap_or(false)) };
  for row in rows {
    let Some(route_id) = row.get("route_id").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let Some(direction_id) = row.get("direction_id").and_then(Value::as_i64) else {
      continue;
    };
    let Some(start_time) = row.get("start_time").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let Some(end_time) = row.get("end_time").and_then(Value::as_str).map(str::to_owned) else {
      continue;
    };
    let Some(headway_secs) = row.get("headway_secs").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).filter(|&v| v > 0) else {
      continue;
    };
    let mut days_mask = 0_u8;
    for (bit, key) in ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"].iter().enumerate() {
      if flag(&row, key) {
        days_mask |= 1_u8 << bit;
      }
    }
    if days_mask == 0 {
      continue;
    }
    parsed.push(FrequencyWindowRow { route_id, direction_id, days_mask, start_time, end_time, headway_secs });
  }
  Ok(parsed)
}

fn station_row_to_positional_json(row: &StationBusynessRow, columns: &[&str]) -> Result<Value, ProcessorError> {
  let mut values = Vec::with_capacity(columns.len());
  for &col in columns {
    let val = match col {
      "day_scope" => json!(row.day_scope),
      "stop_id" => json!(row.stop_id),
      "route_id" => json!(row.route_id),
      "source_station_code" => json!(row.source_station_code),
      "avg_daily_entries_30d" => json!(row.avg_daily_entries_30d),
      "avg_daily_exits_30d" => json!(row.avg_daily_exits_30d),
      "avg_daily_total_30d" => json!(row.avg_daily_total_30d),
      "avg_daily_transfers_30d" => json!(row.avg_daily_transfers_30d),
      "avg_daily_entries_90d" => json!(row.avg_daily_entries_90d),
      "avg_daily_exits_90d" => json!(row.avg_daily_exits_90d),
      "avg_daily_total_90d" => json!(row.avg_daily_total_90d),
      "avg_daily_transfers_90d" => json!(row.avg_daily_transfers_90d),
      "sample_days_30d" => json!(row.sample_days_30d),
      "sample_days_90d" => json!(row.sample_days_90d),
      "busy_score" => json!(row.busy_score),
      "busy_level" => json!(row.busy_level),
      "data_as_of" => json!(row.data_as_of),
      other => return Err(ProcessorError::Invariant(format!("unexpected column {other:?} in {STATION_BUSYNESS_TABLE} schema"))),
    };
    values.push(val);
  }
  Ok(Value::Array(values))
}

fn segment_row_to_positional_json(row: &SegmentBusynessRow, columns: &[&str]) -> Result<Value, ProcessorError> {
  let mut values = Vec::with_capacity(columns.len());
  for &col in columns {
    let val = match col {
      "day_scope" => json!(row.day_scope),
      "route_id" => json!(row.route_id),
      "direction_id" => json!(row.direction_id),
      "stop_sequence" => json!(row.stop_sequence),
      "from_stop_id" => json!(row.from_stop_id),
      "to_stop_id" => json!(row.to_stop_id),
      "direction_headsign" => json!(row.direction_headsign),
      "avg_daily_onboard_30d" => json!(row.avg_daily_onboard_30d),
      "avg_daily_onboard_90d" => json!(row.avg_daily_onboard_90d),
      "avg_train_load_30d" => json!(row.avg_train_load_30d),
      "avg_train_load_90d" => json!(row.avg_train_load_90d),
      "utilization_pct" => json!(row.utilization_pct),
      "sample_days_30d" => json!(row.sample_days_30d),
      "sample_days_90d" => json!(row.sample_days_90d),
      "busy_score" => json!(row.busy_score),
      "route_busy_score" => json!(row.route_busy_score),
      "busy_level" => json!(row.busy_level),
      "data_as_of" => json!(row.data_as_of),
      other => return Err(ProcessorError::Invariant(format!("unexpected column {other:?} in {SEGMENT_BUSYNESS_TABLE} schema"))),
    };
    values.push(val);
  }
  Ok(Value::Array(values))
}

pub(crate) fn encode_statement_payloads<T>(
  rows: &[T],
  max_rows_per_stmt: usize,
  max_payload_bytes: usize,
  mut to_json: impl FnMut(&T) -> Result<Value, ProcessorError>,
) -> Result<Vec<(String, u64)>, ProcessorError> {
  let mut payloads = Vec::new();
  let mut current_json = String::from("[");
  let mut current_count = 0_usize;

  for row in rows {
    let encoded = serde_json::to_string(&to_json(row)?)?;
    let extra_bytes = usize::from(current_count > 0) + encoded.len();
    let exceeds_bytes = current_count > 0 && current_json.len() + extra_bytes + 1 > max_payload_bytes;
    let exceeds_rows = current_count >= max_rows_per_stmt;

    if exceeds_bytes || exceeds_rows {
      current_json.push(']');
      payloads.push((std::mem::replace(&mut current_json, String::from("[")), current_count as u64));
      current_count = 0;
    }

    if current_count > 0 {
      current_json.push(',');
    }
    current_json.push_str(&encoded);
    current_count += 1;
  }

  if current_count > 0 {
    current_json.push(']');
    payloads.push((current_json, current_count as u64));
  }

  Ok(payloads)
}

struct StagedTableUpload<'a> {
  table_name: &'a str,
  insert_sql: &'a str,
  payloads: &'a [(String, u64)],
  writes_per_row: u64,
}

async fn upload_staged_payloads(
  d1_client: &D1Client,
  provider: &ProviderConfig,
  upload: StagedTableUpload<'_>,
  runtime: &RuntimeConfig,
  shutdown: &ShutdownSignal,
) -> Result<StagedUploadOutcome, ProcessorError> {
  let mut rows_staged = 0_u64;
  for chunk in upload.payloads.chunks(runtime.d1_statements_per_request.max(1)) {
    if shutdown.is_triggered() {
      println!("[{}] Shutdown requested during {} staging; preserving live table", provider.name, upload.table_name);
      return Ok(StagedUploadOutcome { rows_staged, write_budget_exhausted: false, shutdown_requested: true });
    }
    let queries = chunk.iter().map(|(payload, _)| D1Query { sql: upload.insert_sql, params: vec![Value::String(payload.clone())] }).collect::<Vec<_>>();
    let chunk_rows: u64 = chunk.iter().map(|(_, count)| *count).sum();
    let estimated_writes = chunk_rows.saturating_mul(upload.writes_per_row);
    match d1_client.execute_import_batch(&provider.database_id, &queries, estimated_writes).await {
      Ok(_) => rows_staged = rows_staged.saturating_add(chunk_rows),
      Err(D1Error::WriteBudgetExhausted { .. }) => {
        println!("[{}] Deferred {} staging due to write budget", provider.name, upload.table_name);
        return Ok(StagedUploadOutcome { rows_staged, write_budget_exhausted: true, shutdown_requested: false });
      }
      Err(error) => return Err(error.into()),
    }
  }
  Ok(StagedUploadOutcome { rows_staged, write_budget_exhausted: false, shutdown_requested: false })
}

pub(crate) async fn sync_provider_ridership(
  d1_client: &D1Client,
  feed_store: &FeedStore,
  provider: &ProviderConfig,
  runtime: &RuntimeConfig,
  max_rows: u64,
  shutdown: &ShutdownSignal,
) -> Result<RidershipSyncOutcome, ProcessorError> {
  let Some(ridership_url) = provider.ridership_url.as_deref().map(str::trim).filter(|url| !url.is_empty()) else {
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  };

  if provider.name != "rapid-rail-kl" {
    return Err(ProcessorError::Invariant(format!("ridership_url is configured for unsupported provider {:?}", provider.name)));
  }

  if shutdown.is_triggered() || max_rows == 0 {
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  }

  let table_columns = |table: &str| -> Result<&'static [&'static str], ProcessorError> {
    SchemaCatalog::provider_schemas(&provider.name)
      .and_then(|tables| tables.iter().find(|(name, _)| *name == table).map(|(_, cols)| *cols))
      .ok_or_else(|| ProcessorError::Invariant(format!("Missing compiled {table} schema for {}", provider.name)))
  };
  let staging_ddl = |table: &str| -> Result<&'static str, ProcessorError> {
    SchemaCatalog::staging_create_sql(&provider.name, table).ok_or_else(|| ProcessorError::Invariant(format!("Missing staging CREATE TABLE DDL for {}.{}", provider.name, table)))
  };

  let station_columns = table_columns(STATION_BUSYNESS_TABLE)?;
  let segment_columns = table_columns(SEGMENT_BUSYNESS_TABLE)?;
  let station_create_sql = staging_ddl(STATION_BUSYNESS_TABLE)?;
  let segment_create_sql = staging_ddl(SEGMENT_BUSYNESS_TABLE)?;

  let gtfs_etag = d1_client.get_dataset_version(&provider.database_id).await?.unwrap_or_default();
  let version_tag = ridership_version_tag(&gtfs_etag);
  let progress_rows = d1_client.get_files_progress(&provider.database_id).await?;
  let stored_crc = progress_rows.iter().find(|row| row.file_name == BUSYNESS_PROGRESS_FILE && row.status == FileImportStatus::Completed).map(|row| row.crc.as_str()).unwrap_or("");
  let if_none_match = conditional_ridership_etag(stored_crc, &version_tag);

  println!("[{}] Fetching ridership Parquet from {}", provider.name, ridership_url);
  let Some(download) = feed_store.download(ridership_url, if_none_match).await? else {
    println!("[{}] Ridership Parquet unchanged (304 Not Modified). Skipping.", provider.name);
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  };

  let effective_etag = if download.remote_etag.is_empty() {
    let hash_file = download.file.clone();
    let content_hash = tokio::task::spawn_blocking(move || hash_file_fnv1a_32_hex(hash_file.path())).await??;
    format!("fnv1a:{content_hash}")
  } else {
    download.remote_etag.clone()
  };
  let versioned_etag = versioned_ridership_etag(&effective_etag, &version_tag);
  if versioned_etag == stored_crc {
    println!("[{}] Ridership Parquet unchanged ({}). Skipping.", provider.name, versioned_etag);
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  }

  let topology = fetch_rail_topology(d1_client, &provider.database_id).await?;
  if topology.is_empty() {
    println!("[{}] Deferring ridership sync: GTFS rail topology (trips/stop_times) is not populated yet.", provider.name);
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  }
  let today_kl = (Utc::now() + Duration::hours(8)).date_naive();
  let reference_yyyymmdd = today_kl.year() * 10_000 + (today_kl.month() as i32) * 100 + (today_kl.day() as i32);
  let frequencies = fetch_rail_frequencies(d1_client, &provider.database_id, reference_yyyymmdd).await?;

  let parquet_size = download.size;
  let feed_file = download.file.clone();
  let provider_name = provider.name.clone();
  let aggregated = tokio::task::spawn_blocking(move || aggregate::aggregate_parquet_file(feed_file.path(), &topology, &frequencies, &provider_name)).await??;
  drop(download);

  if aggregated.stations.is_empty() || aggregated.segments.is_empty() {
    println!("[{}] Warning: ridership Parquet produced {} station row(s) and {} segment row(s); preserving live tables", provider.name, aggregated.stations.len(), aggregated.segments.len());
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  }

  let station_writes_per_row = SchemaCatalog::max_writes_per_staging_row(&provider.name, STATION_BUSYNESS_TABLE);
  let segment_writes_per_row = SchemaCatalog::max_writes_per_staging_row(&provider.name, SEGMENT_BUSYNESS_TABLE);
  let station_count = aggregated.stations.len();
  let segment_count = aggregated.segments.len();
  let data_as_of = aggregated.stations[0].data_as_of.clone();
  let total_rows = (station_count + segment_count) as u64;
  if total_rows > max_rows {
    println!("[{}] Deferring ridership sync: requires {} rows with {} workflow row(s) remaining", provider.name, total_rows, max_rows);
    return Ok(RidershipSyncOutcome { rows_written: 0, write_budget_exhausted: false, skipped: true });
  }
  let estimated_total_writes = (station_count as u64).saturating_mul(station_writes_per_row).saturating_add((segment_count as u64).saturating_mul(segment_writes_per_row));
  if d1_client.remaining_data_writes() < estimated_total_writes {
    println!("[{}] Deferring ridership sync: requires ~{} writes with {} remaining", provider.name, estimated_total_writes, d1_client.remaining_data_writes());
    return Ok(RidershipSyncOutcome { rows_written: 0, write_budget_exhausted: true, skipped: true });
  }

  if shutdown.is_triggered() {
    return Ok(RidershipSyncOutcome { skipped: true, ..RidershipSyncOutcome::default() });
  }

  let max_rows_per_stmt = runtime.query_statement_batch_size;
  let max_payload_bytes = usize::try_from(runtime.max_statement_payload_bytes).unwrap_or(usize::MAX);
  let (station_payloads, segment_payloads) = tokio::task::spawn_blocking(move || -> Result<_, ProcessorError> {
    let stations = encode_statement_payloads(&aggregated.stations, max_rows_per_stmt, max_payload_bytes, |row| station_row_to_positional_json(row, station_columns))?;
    let segments = encode_statement_payloads(&aggregated.segments, max_rows_per_stmt, max_payload_bytes, |row| segment_row_to_positional_json(row, segment_columns))?;
    Ok((stations, segments))
  })
  .await??;

  let station_insert_sql = SchemaCatalog::positional_insert_sql(&SchemaCatalog::staging_table_name(STATION_BUSYNESS_TABLE), station_columns);
  let segment_insert_sql = SchemaCatalog::positional_insert_sql(&SchemaCatalog::staging_table_name(SEGMENT_BUSYNESS_TABLE), segment_columns);

  match d1_client.prepare_standalone_tables(&provider.database_id, &[(STATION_BUSYNESS_TABLE, station_create_sql), (SEGMENT_BUSYNESS_TABLE, segment_create_sql)]).await {
    Ok(()) => {}
    Err(D1Error::WriteBudgetExhausted { .. }) => {
      println!("[{}] Deferred ridership staging due to write budget", provider.name);
      return Ok(RidershipSyncOutcome { rows_written: 0, write_budget_exhausted: true, skipped: true });
    }
    Err(error) => return Err(error.into()),
  }

  let station_upload = upload_staged_payloads(
    d1_client,
    provider,
    StagedTableUpload { table_name: STATION_BUSYNESS_TABLE, insert_sql: &station_insert_sql, payloads: &station_payloads, writes_per_row: station_writes_per_row },
    runtime,
    shutdown,
  )
  .await?;
  if station_upload.write_budget_exhausted || station_upload.shutdown_requested {
    return Ok(RidershipSyncOutcome { rows_written: station_upload.rows_staged, write_budget_exhausted: station_upload.write_budget_exhausted, skipped: true });
  }

  let segment_upload = upload_staged_payloads(
    d1_client,
    provider,
    StagedTableUpload { table_name: SEGMENT_BUSYNESS_TABLE, insert_sql: &segment_insert_sql, payloads: &segment_payloads, writes_per_row: segment_writes_per_row },
    runtime,
    shutdown,
  )
  .await?;
  let staged_rows = station_upload.rows_staged.saturating_add(segment_upload.rows_staged);
  if segment_upload.write_budget_exhausted || segment_upload.shutdown_requested {
    return Ok(RidershipSyncOutcome { rows_written: staged_rows, write_budget_exhausted: segment_upload.write_budget_exhausted, skipped: true });
  }

  let progress = StandaloneProgress { file: BUSYNESS_PROGRESS_FILE, crc: &versioned_etag, row_count: total_rows, byte_size: parquet_size };
  match d1_client.commit_standalone_tables_swap(&provider.database_id, &[STATION_BUSYNESS_TABLE, SEGMENT_BUSYNESS_TABLE], progress).await {
    Ok(()) => {
      println!(
        "[{}] Swapped {} ({} rows) and {} ({} rows) across {} day scopes, data_as_of={}",
        provider.name,
        STATION_BUSYNESS_TABLE,
        station_count,
        SEGMENT_BUSYNESS_TABLE,
        segment_count,
        DayScope::ALL.len(),
        data_as_of
      );
      Ok(RidershipSyncOutcome { rows_written: staged_rows, write_budget_exhausted: false, skipped: false })
    }
    Err(D1Error::WriteBudgetExhausted { .. }) => {
      println!("[{}] Deferred ridership swap due to write budget", provider.name);
      Ok(RidershipSyncOutcome { rows_written: staged_rows, write_budget_exhausted: true, skipped: true })
    }
    Err(error) => Err(error.into()),
  }
}

#[cfg(test)]
#[path = "../../../test/unit/importer/ridership.rs"]
pub(crate) mod tests;
