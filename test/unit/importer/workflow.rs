use super::*;
use crate::config::{AccountConfig, ProviderConfig};
use crate::d1::{D1DatabaseInfo, D1Meta, D1Result, tests::InMemoryTransport};
use crate::error::ProcessorError;
use crate::feed::tests::{InMemoryFeedFetcher, zip_bytes};
use std::time::Duration;

fn single_account(name: &str, budget_provider: &str) -> Vec<AccountConfig> {
  vec![AccountConfig { name: name.to_owned(), budget_provider: Some(budget_provider.to_owned()), daily_write_limit: None, max_databases: None, worker_url: None }]
}

fn test_runtime(max_rows_per_workflow: u64) -> Arc<RuntimeConfig> {
  Arc::new(RuntimeConfig {
    csv_concurrency_limit: 2,
    d1_account_concurrency_limit: 4,
    d1_database_concurrency_limit: 1,
    d1_max_databases: 10,
    query_statement_batch_size: 10,
    d1_statements_per_request: 2,
    d1_daily_write_limit: 100_000,
    max_rows_per_workflow,
    max_feed_download_bytes: 1024 * 1024,
    max_uncompressed_feed_bytes: 1024 * 1024,
    max_feed_archive_entries: 256,
    max_csv_record_bytes: 1024,
    max_statement_payload_bytes: 4096,
    max_temp_feed_storage_bytes: 1024 * 1024,
    db_size_threshold_bytes: 1024 * 1024,
    http_connect_timeout: Duration::from_secs(1),
    http_request_timeout: Duration::from_secs(1),
    d1_query_timeout: Duration::from_secs(1),
    d1_max_query_retries: 3,
    d1_max_retry_delay: Duration::from_secs(30),
    workflow_max_duration: None,
  })
}

fn ok_rows(results: Vec<serde_json::Value>) -> D1Result {
  D1Result { meta: Some(D1Meta { rows_read: u64::try_from(results.len()).unwrap_or(u64::MAX), rows_written: Some(0) }), results, success: Some(true) }
}

#[tokio::test]
async fn run_import_defers_cleanly_when_daily_budget_is_unavailable() -> Result<(), Box<dyn std::error::Error>> {
  let transport = InMemoryTransport::new();
  transport.push_query_response(vec![ok_rows(Vec::new())]); // acquire_daily_budget returns 0 rows
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![ProviderConfig {
      name: "ktmb".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "ktmb".to_owned(),
      ridership_url: None,
      fares_url: None,
      database_id: "db-ktmb".to_owned(),
    }],
    manual_providers: Vec::new(),
  };
  let fetcher = InMemoryFeedFetcher::new();
  let summary = run_import(providers, test_runtime(100), client, fetcher.clone(), "unused.toml").await?;
  assert!(summary.deferred);
  assert!(!summary.has_error);
  assert!(fetcher.recorded_requests().is_empty());
  assert_eq!(transport.recorded_queries().len(), 1);
  Ok(())
}

#[tokio::test]
async fn run_import_executes_active_provider_skips_inactive_and_releases_daily_budget() -> Result<(), Box<dyn std::error::Error>> {
  let archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nS1,Alpha\nS2,Beta\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress
  // Remaining queries (prepare_staging, insert into staging, save_file_progress, commit_provider_swap, release_daily_budget) use default 1-write responses.

  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);
  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-1", Some(u64::try_from(archive.len())?), vec![archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb".to_owned(),
      },
      ProviderConfig {
        name: "mybas-johor".to_owned(),
        account: "1".to_owned(),
        is_active: false,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "mybas-johor".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-johor".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let summary = run_import(providers, test_runtime(100), client, fetcher, "unused.toml").await?;
  assert!(!summary.deferred);
  assert!(!summary.has_error);
  assert_eq!(summary.total_rows_processed, 2);
  assert_eq!(summary.remaining_providers, 0);
  assert_eq!(summary.waves_executed, 1);
  let recorded = transport.recorded_queries();
  assert!(recorded.iter().any(|query| query.sql.starts_with("CREATE TABLE \"stops__staging\"")));
  assert!(recorded.iter().any(|query| query.sql.starts_with("INSERT INTO \"stops__staging\"")));
  assert!(recorded.iter().any(|query| query.sql == "DROP TABLE IF EXISTS \"stops\""));
  assert!(recorded.iter().any(|query| query.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));
  assert!(recorded.iter().any(|query| query.sql.contains("UPDATE \"0_daily_import_budget\"\nSET Reserved = Reserved - ?")));
  Ok(())
}

#[tokio::test]
async fn run_import_releases_unused_daily_lease_when_provider_preparation_fails_while_healthy_providers_finish_waves() -> Result<(), Box<dyn std::error::Error>> {
  let archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nS1,Alpha\nS2,Beta\nS3,Gamma\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]);
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version (ktmb)
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version (rapid-rail-kl)
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress for healthy provider
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_response(Err(ProcessorError::Invariant("injected fetch failure".to_owned())));
  fetcher.push_stream("etag-1", Some(u64::try_from(archive.len())?), vec![archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-rail".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let summary = run_import(providers, test_runtime(100), client, fetcher, "unused.toml").await?;
  assert!(!summary.deferred);
  assert!(summary.has_error);
  assert!(!summary.shutdown_requested);
  assert_eq!(summary.total_rows_processed, 3);
  assert_eq!(summary.remaining_providers, 0);
  assert_eq!(summary.waves_executed, 1);
  assert!(transport.recorded_queries().iter().any(|query| query.sql.contains("SET Reserved = Reserved - ?")));
  Ok(())
}

#[tokio::test]
async fn run_import_releases_only_unspent_budget_after_ambiguous_write_batch_error() -> Result<(), Box<dyn std::error::Error>> {
  let archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nS1,Alpha\nS2,Beta\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress
  transport.push_query_response(vec![
    D1Result { results: Vec::new(), meta: Some(D1Meta { rows_read: 0, rows_written: Some(1) }), success: Some(true) },
    D1Result { results: Vec::new(), meta: Some(D1Meta { rows_read: 0, rows_written: Some(1) }), success: Some(true) },
    D1Result { results: Vec::new(), meta: Some(D1Meta { rows_read: 0, rows_written: Some(1) }), success: Some(true) },
  ]); // prepare_staging (3 statements, 3 writes)
  transport.push_retryable_error("HTTP 503", Some(Duration::ZERO)); // ambiguous batch write (2 rows * 1 write for WITHOUT ROWID stops -> 2 writes deducted on drop)
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-1", Some(u64::try_from(archive.len())?), vec![archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![ProviderConfig {
      name: "ktmb".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "ktmb".to_owned(),
      ridership_url: None,
      fares_url: None,
      database_id: "db-ktmb".to_owned(),
    }],
    manual_providers: Vec::new(),
  };

  let summary = run_import(providers, test_runtime(100), client, fetcher, "unused.toml").await?;
  assert!(summary.has_error);
  let release = transport.recorded_queries().into_iter().find(|query| query.sql.contains("SET Reserved = Reserved - ?")).ok_or("expected release_daily_budget query")?;
  // Granted 5_000 = 2 ledger + 2_000 metadata + 2_998 data.
  // Metadata spent: 3 (prepare_staging); unchanged InProgress checkpoint skips save_file_progress -> 1_997 remaining.
  // Data spent conservatively on ambiguous 503: 2 (2 rows * 1 write for WITHOUT ROWID) -> 2_996 remaining.
  // Released unused writes = 1_997 + 2_996 = 4_993.
  assert_eq!(release.params[0], serde_json::json!(4_993));
  Ok(())
}

#[tokio::test]
async fn run_import_with_shutdown_exits_cleanly_before_leasing_or_after_trigger() -> Result<(), Box<dyn std::error::Error>> {
  let transport = InMemoryTransport::new();
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);
  let fetcher = InMemoryFeedFetcher::new();
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![ProviderConfig {
      name: "ktmb".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "ktmb".to_owned(),
      ridership_url: None,
      fares_url: None,
      database_id: "db-ktmb".to_owned(),
    }],
    manual_providers: Vec::new(),
  };
  let shutdown = ShutdownSignal::new();
  shutdown.trigger();

  let summary = run_import_with_shutdown(providers, test_runtime(100), client, fetcher, "unused.toml", shutdown).await?;
  assert!(summary.shutdown_requested);
  assert!(!summary.has_error);
  assert!(!summary.deferred);
  assert!(transport.recorded_queries().is_empty());
  Ok(())
}

#[tokio::test]
async fn run_import_redistributes_multi_provider_waves_with_cached_extracted_csv() -> Result<(), Box<dyn std::error::Error>> {
  let ktmb_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nS1,Alpha\n")])?;
  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nR1,One\nR2,Two\nR3,Three\nR4,Four\nR5,Five\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-test".to_owned(), file_size: 10 }, 2);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  // Remaining queries use InMemoryTransport's default per-statement empty/1-write responses, which are order-independent across concurrent providers.
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-ktmb", Some(u64::try_from(ktmb_archive.len())?), vec![ktmb_archive]);
  fetcher.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-rail".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  // Budget of 6 rows across 2 providers -> Wave 1 gives [3, 3]; small finishes at 1 row, big pauses at 3 rows
  // with extracted CSV cached -> Wave 2 redistributes remaining 2 rows to finish all 6 rows cleanly.
  let summary = run_import(providers, test_runtime(6), client, fetcher, "unused.toml").await?;
  assert!(!summary.has_error);
  assert!(!summary.shutdown_requested);
  assert_eq!(summary.waves_executed, 2);
  assert_eq!(summary.total_rows_processed, 6);
  assert_eq!(summary.remaining_providers, 0);
  Ok(())
}

#[tokio::test]
async fn run_import_soft_duration_limit_drains_and_releases_daily_budget() -> Result<(), Box<dyn std::error::Error>> {
  let archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nS1,Alpha\nS2,Beta\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-1", Some(u64::try_from(archive.len())?), vec![archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![ProviderConfig {
      name: "ktmb".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "ktmb".to_owned(),
      ridership_url: None,
      fares_url: None,
      database_id: "db-ktmb".to_owned(),
    }],
    manual_providers: Vec::new(),
  };

  let mut runtime = (*test_runtime(100)).clone();
  runtime.workflow_max_duration = Some(Duration::from_millis(1));
  let shutdown = ShutdownSignal::new();
  // Wait for the deadline timer inside run_import_with_shutdown by letting a tiny delay occur?
  // Instead, test a 1ms soft duration with a slow fetcher so the deadline fires after acquire_daily_budget.
  struct DelayedFeedFetcher {
    inner: Arc<InMemoryFeedFetcher>,
    delay: Duration,
  }
  impl FeedFetcher for DelayedFeedFetcher {
    fn fetch<'a>(&'a self, url: &'a str, if_none_match: Option<&'a str>) -> crate::d1::BoxFuture<'a, Result<crate::feed::FeedResponse, ProcessorError>> {
      Box::pin(async move {
        tokio::time::sleep(self.delay).await;
        self.inner.fetch(url, if_none_match).await
      })
    }
  }

  let delayed_fetcher = Arc::new(DelayedFeedFetcher { inner: fetcher, delay: Duration::from_millis(30) });
  let summary = run_import_with_shutdown(providers, Arc::new(runtime), client, delayed_fetcher, "unused.toml", shutdown).await?;
  assert!(summary.shutdown_requested);
  assert!(!summary.has_error);
  assert_eq!(summary.waves_executed, 0);
  assert!(transport.recorded_queries().iter().any(|query| query.sql.contains("SET Reserved = Reserved - ?")));
  Ok(())
}

#[tokio::test]
async fn run_import_splits_tight_daily_write_budget_fairly_across_multiple_providers() -> Result<(), Box<dyn std::error::Error>> {
  struct RowCountingTransport(Arc<InMemoryTransport>);

  impl crate::d1::D1Transport for RowCountingTransport {
    fn query<'a>(&'a self, db_id: &'a str, query: &'a crate::d1::D1Query<'a>) -> crate::d1::BoxFuture<'a, Result<Vec<D1Result>, crate::d1::D1AttemptError>> {
      self.0.query(db_id, query)
    }

    fn query_batch<'a>(&'a self, db_id: &'a str, queries: &'a [crate::d1::D1Query<'a>]) -> crate::d1::BoxFuture<'a, Result<Vec<D1Result>, crate::d1::D1AttemptError>> {
      let row_counts = queries
        .iter()
        .map(|query| {
          if query.sql.starts_with("INSERT INTO ") {
            query
              .params
              .first()
              .and_then(serde_json::Value::as_str)
              .and_then(|json| serde_json::from_str::<Vec<serde_json::Value>>(json).ok())
              .and_then(|rows| u64::try_from(rows.len()).ok())
              .unwrap_or(1)
          } else {
            1
          }
        })
        .collect::<Vec<_>>();
      Box::pin(async move {
        let mut results = self.0.query_batch(db_id, queries).await?;
        for (result, count) in results.iter_mut().zip(row_counts) {
          if let Some(meta) = result.meta.as_mut() {
            meta.rows_written = Some(count);
          }
        }
        Ok(results)
      })
    }

    fn get_database_info<'a>(&'a self, db_id: &'a str) -> crate::d1::BoxFuture<'a, Result<D1DatabaseInfo, crate::d1::D1Error>> {
      self.0.get_database_info(db_id)
    }

    fn get_database_count<'a>(&'a self) -> crate::d1::BoxFuture<'a, Result<u64, crate::d1::D1Error>> {
      self.0.get_database_count()
    }

    fn create_database<'a>(&'a self, name: &'a str) -> crate::d1::BoxFuture<'a, Result<String, crate::d1::D1Error>> {
      self.0.create_database(name)
    }

    fn delete_database<'a>(&'a self, db_id: &'a str) -> crate::d1::BoxFuture<'a, Result<(), crate::d1::D1Error>> {
      self.0.delete_database(db_id)
    }
  }

  let ktmb_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nK1,One\nK2,Two\nK3,Three\nK4,Four\nK5,Five\nK6,Six\n")])?;
  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nR1,One\nR2,Two\nR3,Three\nR4,Four\nR5,Five\nR6,Six\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-test".to_owned(), file_size: 10 }, 2);
  // Granted 2_008 writes = 2 ledger + 2_000 metadata + 6 data writes across 2 providers -> 3 rows each (not 6 + 0).
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 2_008 })])]);
  let client = D1Client::with_transport(Arc::new(RowCountingTransport(transport.clone())), 4, 5_000, 1_000, 3, Duration::from_secs(30), Arc::new(crate::budget::SystemClock));

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-ktmb", Some(u64::try_from(ktmb_archive.len())?), vec![ktmb_archive]);
  fetcher.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-rail".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let mut runtime = (*test_runtime(100_000)).clone();
  runtime.query_statement_batch_size = 10;
  let summary = run_import(providers, Arc::new(runtime), client, fetcher, "unused.toml").await?;
  assert!(!summary.has_error);
  assert!(summary.write_budget_exhausted);
  assert_eq!(summary.remaining_providers, 2);
  assert_eq!(summary.total_rows_processed, 6);
  let insert_payloads = transport
    .recorded_queries()
    .into_iter()
    .filter(|query| query.sql.starts_with("INSERT INTO \"stops__staging\""))
    .filter_map(|query| query.params.first().and_then(serde_json::Value::as_str).map(str::to_owned))
    .collect::<Vec<_>>();
  assert_eq!(insert_payloads.len(), 2, "both providers must receive an equal write slice");
  assert!(insert_payloads.iter().any(|payload| payload.contains("\"K1\"") && payload.contains("\"K3\"") && !payload.contains("\"K4\"")));
  assert!(insert_payloads.iter().any(|payload| payload.contains("\"R1\"") && payload.contains("\"R3\"") && !payload.contains("\"R4\"")));
  Ok(())
}

#[test]
fn format_incomplete_providers_lists_provider_names_when_present() {
  assert_eq!(format_incomplete_providers(&[]), "0 provider(s) remain incomplete");
  assert_eq!(format_incomplete_providers(&["ktmb"]), "1 provider(s) remain incomplete (ktmb)");
  assert_eq!(format_incomplete_providers(&["ktmb", "rapid-rail-kl"]), "2 provider(s) remain incomplete (ktmb, rapid-rail-kl)");
}

#[tokio::test]
async fn run_import_defers_ridership_when_gtfs_incomplete_and_reports_ridership_errors() -> Result<(), Box<dyn std::error::Error>> {
  // Case 1: GTFS hits max_rows_per_workflow before swapping; ridership must not run against stale topology or exceed row cap.
  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nR1,One\nR2,Two\nR3,Three\nR4,Four\n")])?;
  let transport = InMemoryTransport::new();
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);
  let providers = ProvidersToml {
    accounts: single_account("1", "rapid-rail-kl"),
    providers: vec![ProviderConfig {
      name: "rapid-rail-kl".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "rapid-rail-kl".to_owned(),
      ridership_url: Some("https://example.invalid/ridership.parquet".to_owned()),
      fares_url: None,
      database_id: "db-rail".to_owned(),
    }],
    manual_providers: Vec::new(),
  };

  let summary = run_import(providers.clone(), test_runtime(2), client, fetcher.clone(), "unused.toml").await?;
  assert!(!summary.has_error);
  assert_eq!(summary.total_rows_processed, 2);
  assert_eq!(summary.remaining_providers, 1);
  assert!(!fetcher.recorded_requests().iter().any(|req| req.url == "https://example.invalid/ridership.parquet"));

  // Case 2: GTFS is complete (304) and ridership fetch fails; workflow sets has_error and still releases unused daily budget.
  let transport2 = InMemoryTransport::new();
  transport2.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"v1\"+norm-v1" })])]); // get_dataset_version
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({
    "FileName": "stops.txt",
    "CRC": "12345678",
    "LastProcessedLine": 4,
    "LastProcessedByte": 64,
    "Status": 0
  })])]); // get_files_progress (GTFS check on 304)
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"v1\"+norm-v1" })])]); // get_dataset_version (ridership)
  transport2.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress (ridership)
  let client2 = D1Client::with_in_memory(transport2.clone(), 5_000, 1_000);

  let fetcher2 = InMemoryFeedFetcher::new();
  fetcher2.push_not_modified(); // GTFS 304
  fetcher2.push_response(Err(ProcessorError::Invariant("injected ridership fetch error".to_owned())));
  let summary2 = run_import(providers, test_runtime(100), client2, fetcher2.clone(), "unused.toml").await?;
  assert!(summary2.has_error);
  assert_eq!(summary2.total_rows_processed, 0);
  assert!(fetcher2.recorded_requests().iter().any(|req| req.url == "https://example.invalid/ridership.parquet"));
  assert!(transport2.recorded_queries().iter().any(|query| query.sql.contains("SET Reserved = Reserved - ?")));
  Ok(())
}

fn minimal_ridership_parquet() -> Result<Vec<u8>, Box<dyn std::error::Error>> {
  let date = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).ok_or("invalid date")?;
  let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).ok_or("invalid epoch")?;
  let d1 = i32::try_from((date - epoch).num_days())?;
  crate::ridership::tests::write_parquet_fixture(&[vec![
    ("A0: All Stations", "KG18: Bukit Bintang", d1, 8_000_i64),
    ("KG18: Bukit Bintang", "A0: All Stations", d1, 7_000),
    ("KG16: Pasar Seni", "KG18: Bukit Bintang", d1, 1_200),
  ]])
}

#[tokio::test]
async fn run_import_syncs_ridership_on_post_rotation_db_and_skips_on_budget_or_wave_failure() -> Result<(), Box<dyn std::error::Error>> {
  let parquet_bytes = minimal_ridership_parquet()?;
  let topology_row = serde_json::json!({
    "route_id": "KGL",
    "direction_id": 0,
    "stop_sequence": 1,
    "from_stop_id": "KG16",
    "to_stop_id": "KG18A",
    "direction_headsign": "From Kwasa Damansara to Kajang",
    "sample_departure_time": "06:00:00",
    "sample_arrival_time": "06:03:00",
  });

  // Case 1: Post-rotation DB handoff + successful ridership sync through run_import.
  let providers_file = std::env::temp_dir().join(format!("test-workflow-rotation-{}.toml", std::process::id()));
  std::fs::write(
    &providers_file,
    r#"[[accounts]]
name = "1"
budget_provider = "ktmb"

[[providers]]
name = "ktmb"
account = "1"
is_active = false
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"

[[providers]]
name = "rapid-rail-kl"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "rapid-rail-kl"
ridership_url = "https://example.invalid/ridership.parquet"
database_id = "db-rail-old"
"#,
  )?;

  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nKG16,Pasar Seni\nKG18A,Bukit Bintang\n")])?;
  let transport = InMemoryTransport::new();
  // File size >= threshold triggers rotation of rapid-rail-kl from db-rail-old -> in-memory-uuid-1.
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-rapid-rail-kl".to_owned(), file_size: 2 * 1024 * 1024 }, 2);
  let base_stmt_count = crate::schema::SchemaCatalog::base_schema_statements("rapid-rail-kl").ok_or("missing base schema")?.len();
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport.push_query_response(vec![ok_rows(Vec::new()); base_stmt_count]); // execute_schema on rotated DB
  transport.push_query_response(vec![ok_rows(Vec::new())]); // copy_route_time_adjustments (select from old DB)
  transport.push_query_response(vec![ok_rows(Vec::new())]); // copy_custom_fares: custom_rider_categories
  transport.push_query_response(vec![ok_rows(Vec::new())]); // copy_custom_fares: custom_fare_media
  transport.push_query_response(vec![ok_rows(Vec::new())]); // copy_custom_fares: custom_fares
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress (GTFS)
  transport.push_query_response(vec![ok_rows(Vec::new()); 3]); // prepare_staging (drop, create, init progress)
  transport.push_query_response(vec![ok_rows(Vec::new())]); // insert stops__staging
  transport.push_query_response(vec![ok_rows(Vec::new())]); // save_file_progress (Staged)
  transport.push_query_response(vec![ok_rows(Vec::new()); 5]); // commit_provider_swap (drop, rename, complete, delete etag, insert etag)
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"etag-gtfs\"+norm-v1" })])]); // get_dataset_version (ridership)
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress (ridership)
  transport.push_query_response(vec![ok_rows(vec![topology_row])]); // fetch_rail_topology
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("\"etag-gtfs\"", Some(u64::try_from(rail_archive.len())?), vec![rail_archive.clone()]);
  fetcher.push_stream("\"etag-p1\"", Some(u64::try_from(parquet_bytes.len())?), vec![parquet_bytes]);
  let providers = ProvidersToml {
    accounts: single_account("1", "ktmb"),
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: false,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: Some("https://example.invalid/ridership.parquet".to_owned()),
        fares_url: None,
        database_id: "db-rail-old".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let summary = run_import(providers.clone(), test_runtime(100), client, fetcher, &providers_file).await?;
  let _ = std::fs::remove_file(&providers_file);
  assert!(!summary.has_error);
  // 2 GTFS stop rows + 10 station_busyness rows (1 stop * 10 scopes) + 10 segment_busyness rows (1 segment * 10 scopes) = 22.
  assert_eq!(summary.total_rows_processed, 22);
  let queries = transport.recorded_queries();
  let ridership_queries: Vec<_> = queries.iter().filter(|q| q.sql.contains("station_busyness") || q.sql.contains("segment_busyness")).collect();
  assert!(!ridership_queries.is_empty());
  assert!(ridership_queries.iter().all(|q| q.db_id == "in-memory-uuid-1"), "all ridership queries must target post-rotation database_id");
  assert!(queries.iter().any(|q| q.sql == "ALTER TABLE \"segment_busyness__staging\" RENAME TO \"segment_busyness\""));
  assert!(queries.iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));

  // Case 2: Write budget exhausted during GTFS wave -> ridership must be skipped without fetching Parquet.
  let rail_only = ProvidersToml {
    accounts: single_account("1", "rapid-rail-kl"),
    providers: vec![ProviderConfig {
      name: "rapid-rail-kl".to_owned(),
      account: "1".to_owned(),
      is_active: true,
      static_url: "https://example.invalid/".to_owned(),
      static_provider: "rapid-rail-kl".to_owned(),
      ridership_url: Some("https://example.invalid/ridership.parquet".to_owned()),
      fares_url: None,
      database_id: "db-rail".to_owned(),
    }],
    manual_providers: Vec::new(),
  };
  let transport2 = InMemoryTransport::new();
  transport2.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  // Granted 2_003 = 2 ledger + 2_000 metadata + 1 data write -> 2-row stops.txt exhausts write budget.
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 2_003 })])]);
  let client2 = D1Client::with_in_memory(transport2, 5_000, 1_000);
  let fetcher2 = InMemoryFeedFetcher::new();
  fetcher2.push_stream("\"etag-gtfs\"", Some(u64::try_from(rail_archive.len())?), vec![rail_archive.clone()]);
  let summary2 = run_import(rail_only.clone(), test_runtime(100), client2, fetcher2.clone(), "unused.toml").await?;
  assert!(summary2.write_budget_exhausted);
  assert!(!summary2.has_error);
  assert!(!fetcher2.recorded_requests().iter().any(|req| req.url == "https://example.invalid/ridership.parquet"));

  // Case 3: GTFS wave fails before swapping -> ridership must be skipped for the failed provider and budget released.
  let transport3 = InMemoryTransport::new();
  transport3.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  transport3.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]); // acquire_daily_budget
  transport3.push_query_response(vec![ok_rows(Vec::new())]); // get_dataset_version
  transport3.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress
  transport3.push_query_response(vec![ok_rows(Vec::new()); 3]); // prepare_staging
  transport3.push_retryable_error("HTTP 503", Some(Duration::ZERO)); // GTFS insert fails -> provider wave fails before swap
  let client3 = D1Client::with_in_memory(transport3.clone(), 5_000, 1_000);
  let fetcher3 = InMemoryFeedFetcher::new();
  fetcher3.push_stream("\"etag-gtfs\"", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);
  let summary3 = run_import(rail_only, test_runtime(100), client3, fetcher3.clone(), "unused.toml").await?;
  assert!(summary3.has_error);
  assert!(!fetcher3.recorded_requests().iter().any(|req| req.url == "https://example.invalid/ridership.parquet"));
  assert!(transport3.recorded_queries().iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));
  Ok(())
}

#[tokio::test]
async fn run_import_multi_account_routes_providers_to_separate_accounts_and_isolates_budgets_and_errors() -> Result<(), Box<dyn std::error::Error>> {
  let ktmb_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nK1,KL Sentral\nK2,Mid Valley\n")])?;
  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nR1,Gombak\nR2,KLCC\nR3,Pasar Seni\n")])?;

  let providers = ProvidersToml {
    accounts: vec![
      AccountConfig { name: "1".to_owned(), budget_provider: Some("ktmb".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
      AccountConfig { name: "2".to_owned(), budget_provider: Some("rapid-rail-kl".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
    ],
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb-acc1".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "2".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-rail-acc2".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  // Case 1: Both accounts lease, import, swap, and release independently in one workflow run.
  let acc1_transport = InMemoryTransport::new();
  acc1_transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  acc1_transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]);

  let acc2_transport = InMemoryTransport::new();
  acc2_transport.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  acc2_transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 6_000 })])]);

  let mut clients = BTreeMap::new();
  clients.insert("1".to_owned(), D1Client::with_in_memory(acc1_transport.clone(), 5_000, 1_000));
  clients.insert("2".to_owned(), D1Client::with_in_memory(acc2_transport.clone(), 6_000, 1_000));

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-ktmb", Some(u64::try_from(ktmb_archive.len())?), vec![ktmb_archive.clone()]);
  fetcher.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive.clone()]);

  let summary = run_import_multi_account(providers.clone(), test_runtime(100), clients, fetcher, "unused.toml").await?;
  assert!(!summary.deferred);
  assert!(!summary.has_error);
  assert_eq!(summary.total_rows_processed, 5);
  assert_eq!(summary.remaining_providers, 0);

  let acc1_queries = acc1_transport.recorded_queries();
  let acc2_queries = acc2_transport.recorded_queries();
  assert!(acc1_queries.iter().all(|q| q.db_id == "db-ktmb-acc1"));
  assert!(acc2_queries.iter().all(|q| q.db_id == "db-rail-acc2"));
  assert!(acc1_queries.iter().any(|q| q.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));
  assert!(acc2_queries.iter().any(|q| q.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));
  assert!(acc1_queries.iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));
  assert!(acc2_queries.iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));

  // Case 2: Account 1 defers cleanly (0 daily budget left) while Account 2 still imports and swaps cleanly.
  let defer_acc1 = InMemoryTransport::new();
  defer_acc1.push_query_response(vec![ok_rows(Vec::new())]); // acquire_daily_budget returns 0 rows

  let healthy_acc2 = InMemoryTransport::new();
  healthy_acc2.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  healthy_acc2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 6_000 })])]);

  let mut clients2 = BTreeMap::new();
  clients2.insert("1".to_owned(), D1Client::with_in_memory(defer_acc1.clone(), 5_000, 1_000));
  clients2.insert("2".to_owned(), D1Client::with_in_memory(healthy_acc2.clone(), 6_000, 1_000));

  let fetcher2 = InMemoryFeedFetcher::new();
  fetcher2.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive.clone()]);

  let summary2 = run_import_multi_account(providers.clone(), test_runtime(100), clients2, fetcher2, "unused.toml").await?;
  assert!(!summary2.deferred);
  assert!(!summary2.has_error);
  assert_eq!(summary2.total_rows_processed, 3);
  assert_eq!(defer_acc1.recorded_queries().len(), 1);
  assert!(healthy_acc2.recorded_queries().iter().any(|q| q.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));

  // Case 3: Account 1 fails budget lease with API error while Account 2 still imports and releases unused budget (CLI marks has_error = true).
  let err_acc1 = InMemoryTransport::new();
  err_acc1.push_outcome(Err(crate::d1::D1Error::ApiError("HTTP 401 unauthorized".to_owned()).into()));

  let healthy_acc2_case3 = InMemoryTransport::new();
  healthy_acc2_case3.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  healthy_acc2_case3.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 6_000 })])]);

  let mut clients3 = BTreeMap::new();
  clients3.insert("1".to_owned(), D1Client::with_in_memory(err_acc1, 5_000, 1_000));
  clients3.insert("2".to_owned(), D1Client::with_in_memory(healthy_acc2_case3.clone(), 6_000, 1_000));

  let fetcher3 = InMemoryFeedFetcher::new();
  fetcher3.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);

  let summary3 = run_import_multi_account(providers, test_runtime(100), clients3, fetcher3, "unused.toml").await?;
  assert!(!summary3.deferred);
  assert!(summary3.has_error);
  assert_eq!(summary3.total_rows_processed, 3);
  assert!(healthy_acc2_case3.recorded_queries().iter().any(|q| q.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));
  assert!(healthy_acc2_case3.recorded_queries().iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));

  Ok(())
}

#[tokio::test]
async fn run_import_multi_account_isolates_startup_account_errors_and_releases_leases_on_wave_invariant_error() -> Result<(), Box<dyn std::error::Error>> {
  let ktmb_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nK1,KL Sentral\n")])?;

  // Case 1: Account 2 has an active provider but an unprovisioned budget_provider (empty database_id),
  // and Account 3 is missing its D1Client (e.g., missing credentials in main.rs).
  // Account 1 must still lease, import, swap, and release its unused daily lease while summary.has_error is true.
  let mixed_accounts = ProvidersToml {
    accounts: vec![
      AccountConfig { name: "1".to_owned(), budget_provider: Some("ktmb".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
      AccountConfig { name: "2".to_owned(), budget_provider: Some("rapid-rail-kl".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
      AccountConfig { name: "3".to_owned(), budget_provider: Some("mybas-johor".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
    ],
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb-acc1".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "2".to_owned(),
        is_active: false,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: String::new(),
      },
      ProviderConfig {
        name: "rapid-bus-kl".to_owned(),
        account: "2".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-bus-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-bus-acc2".to_owned(),
      },
      ProviderConfig {
        name: "mybas-johor".to_owned(),
        account: "3".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "mybas-johor".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-johor-acc3".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let acc1_transport = InMemoryTransport::new();
  acc1_transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  acc1_transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]);
  let acc2_transport = InMemoryTransport::new();
  let mut clients = BTreeMap::new();
  clients.insert("1".to_owned(), D1Client::with_in_memory(acc1_transport.clone(), 5_000, 1_000));
  clients.insert("2".to_owned(), D1Client::with_in_memory(acc2_transport.clone(), 5_000, 1_000));
  let fetcher1 = InMemoryFeedFetcher::new();
  fetcher1.push_stream("etag-ktmb", Some(u64::try_from(ktmb_archive.len())?), vec![ktmb_archive.clone()]);
  let summary = run_import_multi_account(mixed_accounts, test_runtime(100), clients, fetcher1, "unused.toml").await?;
  assert!(summary.has_error);
  assert_eq!(summary.total_rows_processed, 1);
  assert!(acc2_transport.recorded_queries().is_empty());
  assert!(acc1_transport.recorded_queries().iter().any(|q| q.sql == "ALTER TABLE \"stops__staging\" RENAME TO \"stops\""));
  assert!(acc1_transport.recorded_queries().iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")));

  // Case 2: Both accounts acquire leases, then run_waves fails its MAX_ROWS_PER_WORKFLOW invariant (1 row for 2 providers).
  // Both leased accounts must release their unused daily budget before returning the error.
  let rail_archive = zip_bytes(&[("stops.txt", b"stop_id,stop_name\nR1,Gombak\n")])?;
  let two_active = ProvidersToml {
    accounts: vec![
      AccountConfig { name: "1".to_owned(), budget_provider: Some("ktmb".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
      AccountConfig { name: "2".to_owned(), budget_provider: Some("rapid-rail-kl".to_owned()), daily_write_limit: None, max_databases: None, worker_url: None },
    ],
    providers: vec![
      ProviderConfig {
        name: "ktmb".to_owned(),
        account: "1".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "ktmb".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-ktmb-acc1".to_owned(),
      },
      ProviderConfig {
        name: "rapid-rail-kl".to_owned(),
        account: "2".to_owned(),
        is_active: true,
        static_url: "https://example.invalid/".to_owned(),
        static_provider: "rapid-rail-kl".to_owned(),
        ridership_url: None,
        fares_url: None,
        database_id: "db-rail-acc2".to_owned(),
      },
    ],
    manual_providers: Vec::new(),
  };

  let acc1_wave_err = InMemoryTransport::new();
  acc1_wave_err.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 10 }, 1);
  acc1_wave_err.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]);

  let acc2_wave_err = InMemoryTransport::new();
  acc2_wave_err.set_database_info(D1DatabaseInfo { name: "gtfs-rail".to_owned(), file_size: 10 }, 1);
  acc2_wave_err.push_query_response(vec![ok_rows(vec![serde_json::json!({ "Granted": 5_000 })])]);

  let mut wave_clients = BTreeMap::new();
  wave_clients.insert("1".to_owned(), D1Client::with_in_memory(acc1_wave_err.clone(), 5_000, 1_000));
  wave_clients.insert("2".to_owned(), D1Client::with_in_memory(acc2_wave_err.clone(), 5_000, 1_000));

  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("etag-ktmb", Some(u64::try_from(ktmb_archive.len())?), vec![ktmb_archive]);
  fetcher.push_stream("etag-rail", Some(u64::try_from(rail_archive.len())?), vec![rail_archive]);

  let wave_err = run_import_multi_account(two_active, test_runtime(1), wave_clients, fetcher, "unused.toml").await;
  assert!(wave_err.is_err());
  assert!(acc1_wave_err.recorded_queries().iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")), "Account 1 must release unused lease on wave error");
  assert!(acc2_wave_err.recorded_queries().iter().any(|q| q.sql.contains("SET Reserved = Reserved - ?")), "Account 2 must release unused lease on wave error");

  Ok(())
}
