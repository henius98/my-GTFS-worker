use super::*;
use crate::config::load_config;
use crate::d1::{D1DatabaseInfo, D1Error, D1Meta, D1Result, tests::InMemoryTransport};
use std::sync::atomic::{AtomicU64, Ordering};

static ROTATION_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempFile(PathBuf);
impl Drop for TempFile {
  fn drop(&mut self) {
    let _ = std::fs::remove_file(&self.0);
  }
}

fn test_rotator(client: D1Client, providers_path: impl Into<PathBuf>, threshold_bytes: u64, max_databases: usize) -> DatabaseRotator {
  DatabaseRotator::new(client, providers_path, Arc::new(tokio::sync::Mutex::new(())), threshold_bytes, max_databases, 512 * 1024)
}

fn test_provider(name: &str, database_id: &str) -> ProviderConfig {
  ProviderConfig {
    name: name.to_owned(),
    account: "1".to_owned(),
    is_active: true,
    static_url: String::new(),
    static_provider: String::new(),
    ridership_url: None,
    fares_url: None,
    database_id: database_id.to_owned(),
  }
}

fn ok_rows_result(results: Vec<serde_json::Value>) -> D1Result {
  D1Result { meta: Some(D1Meta { rows_read: u64::try_from(results.len()).unwrap_or(u64::MAX), rows_written: Some(0) }), results, success: Some(true) }
}

#[tokio::test]
async fn rotate_if_needed_enforces_guards_and_cleans_up_failed_setup() -> Result<(), Box<dyn std::error::Error>> {
  let transport = InMemoryTransport::new();
  let client = D1Client::with_in_memory(transport.clone(), 100, 100);
  let rotator = test_rotator(client.clone(), "unused.toml", 100, 10);

  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 50 }, 1);
  let mut provider = test_provider("ktmb", "db-ktmb");
  rotator.rotate_if_needed(&mut provider).await?;
  assert_eq!(provider.database_id, "db-ktmb");
  assert!(transport.deleted_databases().is_empty());

  let mut budget_client = client.clone();
  transport.push_query_response(vec![ok_rows_result(vec![serde_json::json!({ "Granted": 5_000 })])]);
  assert!(budget_client.acquire_daily_budget("db-ktmb", 5_000, 100_000).await?);
  let budget_rotator = test_rotator(budget_client, "unused.toml", 100, 10);
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 200 }, 1);
  let Err(err) = budget_rotator.rotate_if_needed(&mut provider).await else {
    return Err("budget database must refuse automatic rotation".into());
  };
  assert!(err.to_string().contains("daily-budget"));

  transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 200 }, 10);
  let Err(err) = rotator.rotate_if_needed(&mut provider).await else {
    return Err("max database limit must block rotation".into());
  };
  assert!(err.to_string().contains("Archive and delete"));

  // Unknown provider fails before creating a D1 database.
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-unknown".to_owned(), file_size: 200 }, 1);
  let mut unknown = test_provider("unknown-provider", "db-rot");
  assert!(rotator.rotate_if_needed(&mut unknown).await.is_err());
  assert_eq!(unknown.database_id, "db-rot");
  assert!(transport.deleted_databases().is_empty());

  // Schema setup failure deletes the newly created orphan database.
  let fail_transport = InMemoryTransport::new();
  fail_transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb".to_owned(), file_size: 200 }, 1);
  fail_transport.push_outcome(Err(D1Error::ApiError("injected schema setup failure".to_owned()).into()));
  let fail_client = D1Client::with_in_memory(fail_transport.clone(), 100, 1_000);
  let fail_rotator = test_rotator(fail_client, "unused.toml", 100, 10);
  let mut failing_provider = test_provider("ktmb", "db-rot");
  assert!(fail_rotator.rotate_if_needed(&mut failing_provider).await.is_err());
  assert_eq!(failing_provider.database_id, "db-rot");
  assert_eq!(fail_transport.deleted_databases(), vec!["in-memory-uuid-1"]);

  let happy_transport = InMemoryTransport::new();
  let happy_client = D1Client::with_in_memory(happy_transport.clone(), 100, 1_000);
  happy_transport.set_database_info(D1DatabaseInfo { name: "gtfs-ktmb-old".to_owned(), file_size: 200 }, 1);
  let seq = ROTATION_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir().join(format!("my-gtfs-worker-rotate-providers-test-{}-{seq}.toml", std::process::id()));
  let _cleanup = TempFile(path.clone());
  std::fs::write(
    &path,
    r#"[[accounts]]
name = "1"
budget_provider = "ktmb"

[[providers]]
name = "ktmb"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-old"
"#,
  )?;
  let happy_rotator = test_rotator(happy_client, &path, 100, 10);
  let mut happy_provider = test_provider("ktmb", "db-old");
  happy_rotator.rotate_if_needed(&mut happy_provider).await?;
  assert_eq!(happy_provider.database_id, "in-memory-uuid-1");
  assert!(happy_transport.deleted_databases().is_empty());

  // Verify rotation executed pre-split, comment-free base schema statements plus the 3 custom fare copy reads.
  let recorded = happy_transport.recorded_queries();
  let expected = SchemaCatalog::base_schema_statements("ktmb").ok_or("ktmb base schema missing")?;
  assert_eq!(recorded.len(), expected.len() + 3);
  assert!(recorded[..expected.len()].iter().all(|query| !query.sql.starts_with("--") && !query.sql.starts_with("empty route_id")));

  let updated = std::fs::read_to_string(&path)?;
  assert!(updated.parse::<toml_edit::DocumentMut>().is_ok());
  assert!(updated.contains("database_id = \"in-memory-uuid-1\""));
  assert!(updated.contains("[[retired_databases]]"));
  assert!(updated.contains("provider = \"ktmb\""));
  assert!(updated.contains("account = \"1\""));
  assert!(updated.contains("name = \"gtfs-ktmb-old\""));
  assert!(updated.contains("database_id = \"db-old\""));
  let reloaded = load_config(&path)?;
  assert_eq!(reloaded.budget_database("1")?.database_id, "in-memory-uuid-1");
  Ok(())
}

#[tokio::test]
async fn rotate_if_needed_preserves_route_time_adjustments() -> Result<(), Box<dyn std::error::Error>> {
  let transport = InMemoryTransport::new();
  let client = D1Client::with_in_memory(transport.clone(), 100, 1_000);
  transport.set_database_info(D1DatabaseInfo { name: "gtfs-rapid-rail-kl-old".to_owned(), file_size: 200 }, 1);
  let base_count = SchemaCatalog::base_schema_statements("rapid-rail-kl").ok_or("rapid-rail-kl base schema missing")?.len();
  transport.push_query_response(vec![ok_rows_result(Vec::new()); base_count]);
  transport.push_query_response(vec![ok_rows_result(vec![
    serde_json::json!({ "route_id": "KJ", "adjustment_secs": 90, "updated_at": "2026-12-26 12:00:00" }),
    serde_json::json!({ "route_id": "AG", "adjustment_secs": -30, "updated_at": "2026-12-26 12:05:00" }),
  ])]);
  transport.push_query_response(vec![ok_rows_result(Vec::new())]);

  let seq = ROTATION_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
  let path = std::env::temp_dir().join(format!("my-gtfs-worker-rotate-adjustments-test-{}-{seq}.toml", std::process::id()));
  let _cleanup = TempFile(path.clone());
  std::fs::write(
    &path,
    r#"[[accounts]]
name = "1"
budget_provider = "rapid-rail-kl"

[[providers]]
name = "rapid-rail-kl"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "rapid-rail-kl"
database_id = "db-rail-old"
"#,
  )?;

  let rotator = test_rotator(client, &path, 100, 10);
  let mut provider = test_provider("rapid-rail-kl", "db-rail-old");
  rotator.rotate_if_needed(&mut provider).await?;
  assert_eq!(provider.database_id, "in-memory-uuid-1");

  let recorded = transport.recorded_queries();
  let select_query = recorded.iter().find(|q| q.sql.contains("SELECT route_id, adjustment_secs, updated_at FROM route_time_adjustments")).ok_or("missing select query")?;
  assert_eq!(select_query.db_id, "db-rail-old");

  let insert_query = recorded.iter().find(|q| q.sql.contains("INSERT INTO \"route_time_adjustments\"")).ok_or("missing insert query")?;
  assert_eq!(insert_query.db_id, "in-memory-uuid-1");
  let raw_json = insert_query.params.first().and_then(serde_json::Value::as_str).ok_or("missing JSON payload param")?;
  let rows: Vec<serde_json::Value> = serde_json::from_str(raw_json)?;
  assert_eq!(rows, vec![serde_json::json!(["KJ", 90, "2026-12-26 12:00:00"]), serde_json::json!(["AG", -30, "2026-12-26 12:05:00"])]);

  // Pre-migration database without route_time_adjustments still rotates cleanly.
  let premig_transport = InMemoryTransport::new();
  let premig_client = D1Client::with_in_memory(premig_transport.clone(), 100, 1_000);
  premig_transport.set_database_info(D1DatabaseInfo { name: "gtfs-rapid-rail-kl-legacy".to_owned(), file_size: 200 }, 1);
  premig_transport.push_query_response(vec![ok_rows_result(Vec::new()); base_count]);
  premig_transport.push_outcome(Err(D1Error::ApiError("HTTP 400: no such table: route_time_adjustments".to_owned()).into()));
  let premig_seq = ROTATION_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
  let premig_path = std::env::temp_dir().join(format!("my-gtfs-worker-rotate-premig-test-{}-{premig_seq}.toml", std::process::id()));
  let _premig_cleanup = TempFile(premig_path.clone());
  std::fs::write(
    &premig_path,
    r#"[[accounts]]
name = "1"
budget_provider = "rapid-rail-kl"

[[providers]]
name = "rapid-rail-kl"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "rapid-rail-kl"
database_id = "db-rail-legacy"
"#,
  )?;
  let premig_rotator = test_rotator(premig_client, &premig_path, 100, 10);
  let mut premig_provider = test_provider("rapid-rail-kl", "db-rail-legacy");
  premig_rotator.rotate_if_needed(&mut premig_provider).await?;
  assert_eq!(premig_provider.database_id, "in-memory-uuid-1");
  assert!(premig_transport.deleted_databases().is_empty());

  // Malformed row aborts rotation and cleans up the orphaned new database.
  let bad_transport = InMemoryTransport::new();
  let bad_client = D1Client::with_in_memory(bad_transport.clone(), 100, 1_000);
  bad_transport.set_database_info(D1DatabaseInfo { name: "gtfs-rapid-rail-kl-bad".to_owned(), file_size: 200 }, 1);
  bad_transport.push_query_response(vec![ok_rows_result(Vec::new()); base_count]);
  bad_transport.push_query_response(vec![ok_rows_result(vec![serde_json::json!({ "route_id": "KJ", "adjustment_secs": "not-an-int", "updated_at": "2026-12-26 12:00:00" })])]);
  let bad_rotator = test_rotator(bad_client, &path, 100, 10);
  let mut bad_provider = test_provider("rapid-rail-kl", "db-rail-bad");
  assert!(bad_rotator.rotate_if_needed(&mut bad_provider).await.is_err());
  assert_eq!(bad_provider.database_id, "db-rail-bad");
  assert_eq!(bad_transport.deleted_databases(), vec!["in-memory-uuid-1"]);
  Ok(())
}
