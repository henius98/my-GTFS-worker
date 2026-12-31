use super::*;

#[test]
fn runtime_config_requires_every_server_env_var_without_defaults() -> Result<(), Box<dyn std::error::Error>> {
  let entries = [
    ("D1_CONCURRENCY_LIMIT", "10"),
    ("D1_MAX_DATABASES", "10"),
    ("QUERY_STATEMENT_BATCH_SIZE", "2000"),
    ("D1_STATEMENTS_PER_REQUEST", "8"),
    ("D1_DAILY_WRITE_LIMIT", "100000"),
    ("MAX_ROWS_PER_WORKFLOW", "5000000"),
    ("MAX_FEED_DOWNLOAD_MB", "256"),
    ("MAX_UNCOMPRESSED_FEED_MB", "512"),
    ("MAX_FEED_ARCHIVE_ENTRIES", "256"),
    ("MAX_CSV_RECORD_KB", "512"),
    ("MAX_STATEMENT_PAYLOAD_KB", "1536"),
    ("MAX_TEMP_FEED_STORAGE_MB", "2048"),
    ("DB_SIZE_THRESHOLD_MB", "490"),
    ("HTTP_CONNECT_TIMEOUT_SECS", "10"),
    ("HTTP_REQUEST_TIMEOUT_SECS", "120"),
    ("D1_QUERY_TIMEOUT_SECS", "35"),
    ("D1_MAX_QUERY_RETRIES", "3"),
    ("D1_MAX_RETRY_DELAY_SECS", "30"),
  ];
  let map: std::collections::HashMap<&str, &str> = entries.into_iter().collect();
  let config = RuntimeConfig::from_lookup(|name| map.get(name).map(|value| (*value).to_owned()))?;
  assert_eq!(config.csv_concurrency_limit, 20);
  assert_eq!(config.d1_account_concurrency_limit, 10);
  assert_eq!(config.d1_database_concurrency_limit, 4);
  assert_eq!(config.d1_max_databases, 10);
  assert_eq!(config.query_statement_batch_size, 2000);
  assert_eq!(config.d1_statements_per_request, 8);
  assert_eq!(config.d1_daily_write_limit, 100_000);
  assert_eq!(config.max_rows_per_workflow, 5_000_000);
  assert_eq!(config.max_feed_download_bytes, 256 * 1024 * 1024);
  assert_eq!(config.max_uncompressed_feed_bytes, 512 * 1024 * 1024);
  assert_eq!(config.max_feed_archive_entries, 256);
  assert_eq!(config.max_csv_record_bytes, 512 * 1024);
  assert_eq!(config.max_statement_payload_bytes, 1_536 * 1024);
  assert_eq!(config.max_temp_feed_storage_bytes, 2_048 * 1024 * 1024);
  assert_eq!(config.db_size_threshold_bytes, 490 * 1024 * 1024);
  assert_eq!(config.http_connect_timeout, Duration::from_secs(10));
  assert_eq!(config.http_request_timeout, Duration::from_secs(120));
  assert_eq!(config.d1_query_timeout, Duration::from_secs(35));
  assert_eq!(config.d1_max_query_retries, 3);
  assert_eq!(config.d1_max_retry_delay, Duration::from_secs(30));
  assert_eq!(config.workflow_max_duration, None);

  for (missing_key, _) in entries {
    let result = RuntimeConfig::from_lookup(|name| (name != missing_key).then(|| map.get(name).copied()).flatten().map(str::to_owned));
    assert!(matches!(result, Err(ConfigError::MissingEnvironment { name }) if name == missing_key));
  }

  let small_global = RuntimeConfig::from_lookup(|name| match name {
    "D1_CONCURRENCY_LIMIT" => Some("2".to_owned()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  })?;
  assert_eq!(small_global.d1_database_concurrency_limit, 2);

  let custom_optional = RuntimeConfig::from_lookup(|name| match name {
    "D1_DATABASE_CONCURRENCY_LIMIT" => Some("6".to_owned()),
    "WORKFLOW_MAX_DURATION_SECS" => Some("480".to_owned()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  })?;
  assert_eq!(custom_optional.d1_database_concurrency_limit, 6);
  assert_eq!(custom_optional.workflow_max_duration, Some(Duration::from_secs(480)));

  let db_above_global = RuntimeConfig::from_lookup(|name| match name {
    "D1_DATABASE_CONCURRENCY_LIMIT" => Some("11".to_owned()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  });
  assert!(matches!(db_above_global, Err(ConfigError::InvalidEnvironment { name: "D1_DATABASE_CONCURRENCY_LIMIT", .. })));

  let zero_duration = RuntimeConfig::from_lookup(|name| match name {
    "WORKFLOW_MAX_DURATION_SECS" => Some("0".to_owned()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  });
  assert!(matches!(zero_duration, Err(ConfigError::InvalidEnvironment { name: "WORKFLOW_MAX_DURATION_SECS", .. })));

  let zero_retries = RuntimeConfig::from_lookup(|name| match name {
    "D1_MAX_QUERY_RETRIES" => Some("0".to_owned()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  })?;
  assert_eq!(zero_retries.d1_max_query_retries, 0);

  let minimum_reserves = (METADATA_WRITE_RESERVE + LEDGER_WRITE_RESERVE).to_string();
  let daily_below_reserves = RuntimeConfig::from_lookup(|name| match name {
    "D1_DAILY_WRITE_LIMIT" => Some(minimum_reserves.clone()),
    _ => map.get(name).map(|value| (*value).to_owned()),
  });
  assert!(matches!(daily_below_reserves, Err(ConfigError::InvalidEnvironment { name: "D1_DAILY_WRITE_LIMIT", .. })));
  Ok(())
}

#[test]
fn providers_toml_validates_multi_account_schema_and_credentials() -> Result<(), Box<dyn std::error::Error>> {
  let valid_multi = r#"
[[accounts]]
name = "1"
budget_provider = "ktmb"
daily_write_limit = 50000
max_databases = 8
worker_url = "https://acc1.workers.dev"

[[accounts]]
name = "account-2"
budget_provider = "rapid-rail-kl"

[[accounts]]
name = "manual-only"

[[providers]]
name = "ktmb"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"

[[providers]]
name = "rapid-rail-kl"
account = "account-2"
is_active = true
static_url = "https://example.invalid/"
static_provider = "rapid-rail-kl"
database_id = "db-rail"

[[manual_providers]]
name = "intercity-bus"
account = "manual-only"
is_active = true
database_id = "db-intercity"
"#;

  let parsed: ProvidersToml = toml_edit::de::from_str(valid_multi)?;
  parsed.validate()?;
  assert_eq!(parsed.active_accounts().iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), vec!["1", "account-2"]);
  assert_eq!(parsed.budget_database("1")?.database_id, "db-ktmb");
  assert_eq!(parsed.budget_database("account-2")?.database_id, "db-rail");
  assert_eq!(parsed.account("account-2")?.env_suffix(), "ACCOUNT_2");

  // Multi-account requires prefixed credentials (no unprefixed fallback).
  let env_multi: std::collections::HashMap<&str, &str> = [
    ("CLOUDFLARE_ACCOUNT_ID", "unprefixed-id"),
    ("CLOUDFLARE_API_TOKEN", "unprefixed-tok"),
    ("CLOUDFLARE_ACCOUNT_ID_1", "id-1"),
    ("CLOUDFLARE_API_TOKEN_1", "tok-1"),
    ("CLOUDFLARE_ACCOUNT_ID_ACCOUNT_2", "id-2"),
    ("CLOUDFLARE_API_TOKEN_ACCOUNT_2", "tok-2"),
  ]
  .into_iter()
  .collect();
  assert_eq!(parsed.resolve_account_credentials_from_lookup("1", |k| env_multi.get(k).map(|v| (*v).to_owned()))?, AccountCredentials { account_id: "id-1".to_owned(), api_token: "tok-1".to_owned() });
  assert_eq!(
    parsed.resolve_account_credentials_from_lookup("account-2", |k| env_multi.get(k).map(|v| (*v).to_owned()))?,
    AccountCredentials { account_id: "id-2".to_owned(), api_token: "tok-2".to_owned() }
  );
  assert!(matches!(
    parsed.resolve_account_credentials_from_lookup("manual-only", |k| env_multi.get(k).map(|v| (*v).to_owned())),
    Err(ConfigError::MissingAccountEnvironment { account, .. }) if account == "manual-only"
  ));

  // Single-account allows unprefixed CLOUDFLARE_ACCOUNT_ID / CLOUDFLARE_API_TOKEN fallback.
  let single_toml = r#"
[[accounts]]
name = "1"
budget_provider = "ktmb"

[[providers]]
name = "ktmb"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"
"#;
  let single: ProvidersToml = toml_edit::de::from_str(single_toml)?;
  single.validate()?;
  let env_single: std::collections::HashMap<&str, &str> = [("CLOUDFLARE_ACCOUNT_ID", "fallback-id"), ("CLOUDFLARE_API_TOKEN", "fallback-tok")].into_iter().collect();
  assert_eq!(
    single.resolve_account_credentials_from_lookup("1", |k| env_single.get(k).map(|v| (*v).to_owned()))?,
    AccountCredentials { account_id: "fallback-id".to_owned(), api_token: "fallback-tok".to_owned() }
  );

  // Legacy top-level budget_provider without [[accounts]] is strictly rejected.
  let legacy_toml = r#"
budget_provider = "ktmb"
[[providers]]
name = "ktmb"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"
"#;
  assert!(toml_edit::de::from_str::<ProvidersToml>(legacy_toml).is_err());

  // Cross-account budget_provider is rejected.
  let cross_budget = r#"
[[accounts]]
name = "1"
budget_provider = "rapid-rail-kl"
[[accounts]]
name = "2"
budget_provider = "rapid-rail-kl"
[[providers]]
name = "ktmb"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"
[[providers]]
name = "rapid-rail-kl"
account = "2"
is_active = true
static_url = "https://example.invalid/"
static_provider = "rapid-rail-kl"
database_id = "db-rail"
"#;
  let parsed_cross: ProvidersToml = toml_edit::de::from_str(cross_budget)?;
  assert!(matches!(parsed_cross.validate(), Err(ConfigError::InvalidProviders(_))));

  // Colliding env suffixes ("acc-1" vs "acc_1") are rejected.
  let colliding_suffix = r#"
[[accounts]]
name = "acc-1"
[[accounts]]
name = "acc_1"
"#;
  let parsed_colliding: ProvidersToml = toml_edit::de::from_str(colliding_suffix)?;
  assert!(matches!(parsed_colliding.validate(), Err(ConfigError::InvalidProviders(_))));

  // Invalid per-account daily_write_limit override is rejected.
  let bad_override = r#"
[[accounts]]
name = "1"
budget_provider = "ktmb"
daily_write_limit = 2002
[[providers]]
name = "ktmb"
account = "1"
is_active = true
static_url = "https://example.invalid/"
static_provider = "ktmb"
database_id = "db-ktmb"
"#;
  let parsed_bad: ProvidersToml = toml_edit::de::from_str(bad_override)?;
  assert!(matches!(parsed_bad.validate(), Err(ConfigError::InvalidProviders(_))));

  Ok(())
}
