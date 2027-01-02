use super::*;
use crate::budget::SystemClock;
use crate::d1::{BoxFuture, D1AttemptError, D1DatabaseInfo, D1Meta, D1Result, D1Transport};
use crate::feed::{FeedBody, FeedStream};
use std::collections::HashMap;
use std::sync::Mutex;

struct MockBody(Option<Vec<u8>>);

impl FeedBody for MockBody {
  fn next_chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, ProcessorError>> {
    let chunk = self.0.take();
    Box::pin(async move { Ok(chunk) })
  }
}

struct MockFareFetcher {
  responses: HashMap<String, Vec<u8>>,
  calls: Mutex<Vec<String>>,
}

impl FeedFetcher for MockFareFetcher {
  fn fetch<'a>(&'a self, url: &'a str, _if_none_match: Option<&'a str>) -> BoxFuture<'a, Result<FeedResponse, ProcessorError>> {
    let url_owned = url.to_owned();
    self.calls.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(url_owned.clone());
    let body = self.responses.get(&url_owned).cloned();
    Box::pin(async move {
      let bytes = body.ok_or_else(|| ProcessorError::Invariant(format!("unexpected URL {url_owned}")))?;
      Ok(FeedResponse::Stream(FeedStream { etag: String::new(), content_length: Some(bytes.len() as u64), body: Box::new(MockBody(Some(bytes))) }))
    })
  }
}

struct MockD1 {
  stops_rows: Vec<Value>,
  progress_rows: Mutex<Vec<Value>>,
  executed_sql: Mutex<Vec<String>>,
}

impl D1Transport for MockD1 {
  fn query<'a>(&'a self, _db_id: &'a str, query: &'a D1Query<'a>) -> BoxFuture<'a, Result<Vec<D1Result>, D1AttemptError>> {
    let sql = query.sql.to_owned();
    self.executed_sql.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(sql.clone());
    let results = if sql.contains("FROM\n  stops") || sql.contains("FROM stops") {
      self.stops_rows.clone()
    } else if sql.contains("0_import_progress") && sql.trim_start().starts_with("SELECT") {
      self.progress_rows.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
    } else {
      Vec::new()
    };
    Box::pin(async move { Ok(vec![D1Result { success: Some(true), results, meta: Some(D1Meta { rows_read: 1, rows_written: Some(0) }) }]) })
  }

  fn query_batch<'a>(&'a self, _db_id: &'a str, queries: &'a [D1Query<'a>]) -> BoxFuture<'a, Result<Vec<D1Result>, D1AttemptError>> {
    let mut out = Vec::with_capacity(queries.len());
    for q in queries {
      self.executed_sql.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(q.sql.to_owned());
      if q.sql.contains("0_import_progress") && q.params.len() >= 5 {
        let mut progress = self.progress_rows.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        progress.clear();
        progress.push(json!({
          "FileName": q.params[0],
          "CRC": q.params[1],
          "LastProcessedLine": q.params[2],
          "LastProcessedByte": q.params[3],
          "Status": q.params[4],
        }));
      }
      out.push(D1Result { success: Some(true), results: Vec::new(), meta: Some(D1Meta { rows_read: 0, rows_written: Some(1) }) });
    }
    Box::pin(async move { Ok(out) })
  }

  fn get_database_info<'a>(&'a self, _db_id: &'a str) -> BoxFuture<'a, Result<D1DatabaseInfo, D1Error>> {
    Box::pin(async { Ok(D1DatabaseInfo { name: "test".into(), file_size: 0 }) })
  }
  fn get_database_count<'a>(&'a self) -> BoxFuture<'a, Result<u64, D1Error>> {
    Box::pin(async { Ok(1) })
  }
  fn create_database<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Result<String, D1Error>> {
    Box::pin(async { Ok("new-db".into()) })
  }
  fn delete_database<'a>(&'a self, _db_id: &'a str) -> BoxFuture<'a, Result<(), D1Error>> {
    Box::pin(async { Ok(()) })
  }
}

fn test_runtime() -> RuntimeConfig {
  RuntimeConfig {
    csv_concurrency_limit: 4,
    d1_account_concurrency_limit: 4,
    d1_database_concurrency_limit: 4,
    d1_max_databases: 10,
    query_statement_batch_size: 1000,
    d1_statements_per_request: 8,
    d1_daily_write_limit: 100_000,
    max_rows_per_workflow: 100_000,
    max_feed_download_bytes: 10_000_000,
    max_uncompressed_feed_bytes: 10_000_000,
    max_feed_archive_entries: 100,
    max_csv_record_bytes: 65_536,
    max_statement_payload_bytes: 1_000_000,
    max_temp_feed_storage_bytes: 10_000_000,
    db_size_threshold_bytes: 500_000_000,
    http_connect_timeout: Duration::from_secs(5),
    http_request_timeout: Duration::from_secs(5),
    d1_query_timeout: Duration::from_secs(5),
    d1_max_query_retries: 0,
    d1_max_retry_delay: Duration::from_secs(1),
    workflow_max_duration: None,
  }
}

#[test]
fn station_pairs_isolate_sal_and_encode_urls() -> Result<(), Box<dyn std::error::Error>> {
  let stops = vec![
    RailStop { stop_id: "KJ10".into(), route_id: "KJ".into() },
    RailStop { stop_id: "KJ15".into(), route_id: "KJ".into() },
    RailStop { stop_id: "SA1".into(), route_id: "SA".into() },
    RailStop { stop_id: "SA7".into(), route_id: "SA".into() },
  ];
  let pairs = build_station_pairs(&stops);
  assert_eq!(pairs, vec![("KJ10".into(), "KJ15".into()), ("SA1".into(), "SA7".into())]);
  assert_eq!(select_sentinel_pairs(&stops), pairs);

  let encoded = build_pair_url("https://jp-web.myrapid.com.my/endpoint/geoservice/fares", "A&B", "C+D")?;
  assert_eq!(encoded, "https://jp-web.myrapid.com.my/endpoint/geoservice/fares?agency=rapidkl&from=A%26B&to=C%2BD");
  Ok(())
}

#[test]
fn parse_geoservice_fare_json_handles_consession_and_concession() -> Result<(), Box<dyn std::error::Error>> {
  let upstream = br#"{"fares":{"adult":"2.40","cash":"2.40","cashless":"2.10","consession":"1.20","fare":"2.40"}}"#;
  let parsed = parse_geoservice_fare_json(upstream)?;
  assert_eq!(parsed, PairFares { cash: Some(2.4), cashless: Some(2.1), concession: Some(1.2) });

  let standard = br#"{"fares":{"cash":3.0,"cashless":2.7,"concession":1.5}}"#;
  let parsed_std = parse_geoservice_fare_json(standard)?;
  assert_eq!(parsed_std, PairFares { cash: Some(3.0), cashless: Some(2.7), concession: Some(1.5) });
  Ok(())
}

#[tokio::test]
async fn sync_provider_fares_swaps_then_skips_when_sentinels_match() -> Result<(), Box<dyn std::error::Error>> {
  let base_url = "https://jp-web.myrapid.com.my/endpoint/geoservice/fares";
  let mut responses = HashMap::new();
  responses.insert(build_pair_url(base_url, "KJ10", "KJ15")?, br#"{"fares":{"cash":"2.40","cashless":"2.10","consession":"1.20"}}"#.to_vec());
  responses.insert(build_pair_url(base_url, "SA1", "SA7")?, br#"{"fares":{"cash":"2.90","cashless":"2.60","consession":"1.40"}}"#.to_vec());

  let fetcher = Arc::new(MockFareFetcher { responses, calls: Mutex::new(Vec::new()) });
  let transport = Arc::new(MockD1 {
    stops_rows: vec![
      json!({"stop_id": "KJ10", "route_id": "KJ"}),
      json!({"stop_id": "KJ15", "route_id": "KJ"}),
      json!({"stop_id": "SA1", "route_id": "SA"}),
      json!({"stop_id": "SA7", "route_id": "SA"}),
    ],
    progress_rows: Mutex::new(Vec::new()),
    executed_sql: Mutex::new(Vec::new()),
  });
  let d1_client = D1Client::with_transport(transport.clone(), 4, 10_000, 1_000, 0, Duration::from_secs(1), Arc::new(SystemClock));
  let provider = ProviderConfig {
    name: "rapid-rail-kl".into(),
    account: "1".into(),
    is_active: true,
    static_url: "https://example.com/".into(),
    static_provider: "rapid-rail-kl".into(),
    ridership_url: None,
    fares_url: Some(base_url.into()),
    database_id: "db-rail".into(),
  };
  let runtime = test_runtime();
  let shutdown = ShutdownSignal::new();

  let first = sync_provider_fares(&d1_client, fetcher.clone(), &provider, &runtime, 10_000, &shutdown).await?;
  assert!(!first.skipped);
  assert_eq!(first.rows_written, 12); // 2 pairs * 2 directions * 3 tiers
  assert!(
    transport.executed_sql.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).iter().any(|sql| sql.contains("INSERT OR IGNORE INTO \"custom_fares__staging\"") && sql.contains("route_id <> ''"))
  );

  // Second run sees matching sentinel CRC and skips with 0 D1 writes.
  let sql_count_before = transport.executed_sql.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).len();
  let second = sync_provider_fares(&d1_client, fetcher.clone(), &provider, &runtime, 10_000, &shutdown).await?;
  assert!(second.skipped);
  assert_eq!(second.rows_written, 0);
  // Only SELECT stops + SELECT 0_import_progress ran (no staging or swap writes).
  let executed = transport.executed_sql.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  let new_sql = &executed[sql_count_before..];
  assert!(!new_sql.iter().any(|s| s.contains("INSERT") || s.contains("RENAME")));
  Ok(())
}
