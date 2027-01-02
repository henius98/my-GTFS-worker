use crate::budget::{LEDGER_WRITE_RESERVE, METADATA_WRITE_RESERVE};
use serde::Deserialize;
use std::{collections::BTreeSet, env, fs, path::Path, time::Duration};
use thiserror::Error;

const D1_MAX_VALUE_BYTES: u64 = 2_000_000;
const D1_MAX_DATABASES_UPPER_BOUND: usize = 50_000;
const DEFAULT_D1_DATABASE_CONCURRENCY_LIMIT: usize = 4;

#[derive(Error, Debug)]
pub enum ConfigError {
  #[error("I/O error: {0}")]
  Io(#[from] std::io::Error),
  #[error("TOML parsing error: {0}")]
  Toml(#[from] toml_edit::de::Error),
  #[error("TOML edit error: {0}")]
  TomlEdit(#[from] toml_edit::TomlError),
  #[error("missing required environment variable {name}")]
  MissingEnvironment { name: &'static str },
  #[error("missing required environment variable {variable} for account {account:?}")]
  MissingAccountEnvironment { account: String, variable: String },
  #[error("invalid {name}={value:?}: {requirement}")]
  InvalidEnvironment { name: &'static str, value: String, requirement: &'static str },
  #[error("invalid providers configuration: {0}")]
  InvalidProviders(String),
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct AccountConfig {
  pub name: String,
  #[serde(default)]
  pub budget_provider: Option<String>,
  #[serde(default)]
  pub daily_write_limit: Option<u64>,
  #[serde(default)]
  pub max_databases: Option<usize>,
  #[serde(default)]
  pub worker_url: Option<String>,
}

impl AccountConfig {
  pub fn env_suffix(&self) -> String {
    self.name.to_ascii_uppercase().replace('-', "_")
  }

  pub fn effective_daily_write_limit(&self, runtime: &RuntimeConfig) -> u64 {
    self.daily_write_limit.unwrap_or(runtime.d1_daily_write_limit)
  }

  pub fn effective_max_databases(&self, runtime: &RuntimeConfig) -> usize {
    self.max_databases.unwrap_or(runtime.d1_max_databases)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountCredentials {
  pub account_id: String,
  pub api_token: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ProviderConfig {
  pub name: String,
  pub account: String,
  #[serde(default)]
  pub is_active: bool,
  pub static_url: String,
  pub static_provider: String,
  #[serde(default)]
  pub ridership_url: Option<String>,
  #[serde(default)]
  pub fares_url: Option<String>,
  pub database_id: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ManualProviderConfig {
  pub name: String,
  pub account: String,
  #[serde(default)]
  pub is_active: bool,
  #[serde(default)]
  pub database_id: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ProvidersToml {
  pub accounts: Vec<AccountConfig>,
  #[serde(default)]
  pub providers: Vec<ProviderConfig>,
  #[serde(default)]
  pub manual_providers: Vec<ManualProviderConfig>,
}

impl ProvidersToml {
  pub fn validate(&self) -> Result<(), ConfigError> {
    if self.accounts.is_empty() {
      return Err(ConfigError::InvalidProviders("at least one [[accounts]] entry must be configured".to_owned()));
    }

    let mut account_names = BTreeSet::new();
    let mut env_suffixes = BTreeSet::new();
    for account in &self.accounts {
      if account.name.is_empty() || !account.name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-') {
        return Err(ConfigError::InvalidProviders(format!("account name {:?} must be non-empty and contain only ASCII letters, digits, '-' or '_'", account.name)));
      }
      if !account_names.insert(account.name.as_str()) {
        return Err(ConfigError::InvalidProviders(format!("duplicate account name {:?}", account.name)));
      }
      let suffix = account.env_suffix();
      if !env_suffixes.insert(suffix.clone()) {
        return Err(ConfigError::InvalidProviders(format!("account {:?} collides with another account on env suffix {suffix}", account.name)));
      }
      if let Some(limit) = account.daily_write_limit
        && METADATA_WRITE_RESERVE + LEDGER_WRITE_RESERVE >= limit
      {
        return Err(ConfigError::InvalidProviders(format!("account {:?} daily_write_limit={limit} must leave capacity above metadata and ledger reserves", account.name)));
      }
      if let Some(max_databases) = account.max_databases
        && (max_databases == 0 || max_databases > D1_MAX_DATABASES_UPPER_BOUND)
      {
        return Err(ConfigError::InvalidProviders(format!("account {:?} max_databases={max_databases} must be between 1 and {D1_MAX_DATABASES_UPPER_BOUND}", account.name)));
      }
    }

    let mut provider_names = BTreeSet::new();
    let mut validate_entry = |kind: &str, name: &str, account: &str| -> Result<(), ConfigError> {
      if name.trim().is_empty() {
        return Err(ConfigError::InvalidProviders(format!("{kind} name must not be empty")));
      }
      if !provider_names.insert(name.to_owned()) {
        return Err(ConfigError::InvalidProviders(format!("duplicate provider name {name:?}")));
      }
      if !account_names.contains(account) {
        return Err(ConfigError::InvalidProviders(format!("{kind} {name:?} references unknown account {account:?}")));
      }
      Ok(())
    };
    for provider in &self.providers {
      validate_entry("provider", &provider.name, &provider.account)?;
    }
    for manual in &self.manual_providers {
      validate_entry("manual provider", &manual.name, &manual.account)?;
    }

    for account in &self.accounts {
      let has_providers = self.providers.iter().any(|provider| provider.account == account.name);
      match account.budget_provider.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        Some(budget_provider) => {
          let matches_account_provider = self.providers.iter().any(|provider| provider.account == account.name && provider.name == budget_provider);
          if !matches_account_provider {
            return Err(ConfigError::InvalidProviders(format!(
              "account {:?} budget_provider {:?} must name a [[providers]] entry assigned to account {:?}",
              account.name, budget_provider, account.name
            )));
          }
        }
        None if has_providers => {
          return Err(ConfigError::InvalidProviders(format!("account {:?} must define budget_provider because it owns [[providers]] entries", account.name)));
        }
        None => {}
      }
    }

    Ok(())
  }

  pub fn account(&self, account_name: &str) -> Result<&AccountConfig, ConfigError> {
    self.accounts.iter().find(|account| account.name == account_name).ok_or_else(|| ConfigError::InvalidProviders(format!("unknown account {account_name:?}")))
  }

  pub fn budget_database(&self, account_name: &str) -> Result<&ProviderConfig, ConfigError> {
    let account = self.account(account_name)?;
    let budget_provider = account
      .budget_provider
      .as_deref()
      .map(str::trim)
      .filter(|value| !value.is_empty())
      .ok_or_else(|| ConfigError::InvalidProviders(format!("account {account_name:?} must configure budget_provider")))?;
    self
      .providers
      .iter()
      .find(|provider| provider.account == account_name && provider.name == budget_provider)
      .filter(|provider| !provider.database_id.is_empty())
      .ok_or_else(|| ConfigError::InvalidProviders(format!("account {account_name:?} budget_provider {budget_provider:?} must name a configured provider in that account with a database_id")))
  }

  pub fn active_accounts(&self) -> Vec<&AccountConfig> {
    self.accounts.iter().filter(|account| self.providers.iter().any(|provider| provider.account == account.name && provider.is_active && !provider.database_id.is_empty())).collect()
  }

  pub fn resolve_account_credentials(&self, account_name: &str) -> Result<AccountCredentials, ConfigError> {
    self.resolve_account_credentials_from_lookup(account_name, |name| env::var(name).ok())
  }

  pub fn resolve_account_credentials_from_lookup(&self, account_name: &str, mut lookup: impl FnMut(&str) -> Option<String>) -> Result<AccountCredentials, ConfigError> {
    let account = self.account(account_name)?;
    let suffix = account.env_suffix();
    let allow_unprefixed_fallback = self.accounts.len() == 1;

    let mut resolve_secret = |base_name: &str| -> Result<String, ConfigError> {
      let prefixed = format!("{base_name}_{suffix}");
      optional_env(&mut lookup, &prefixed)
        .or_else(|| allow_unprefixed_fallback.then(|| optional_env(&mut lookup, base_name)).flatten())
        .ok_or_else(|| ConfigError::MissingAccountEnvironment { account: account.name.clone(), variable: if allow_unprefixed_fallback { format!("{prefixed} (or {base_name})") } else { prefixed } })
    };

    let account_id = resolve_secret("CLOUDFLARE_ACCOUNT_ID")?;
    let api_token = resolve_secret("CLOUDFLARE_API_TOKEN")?;
    Ok(AccountCredentials { account_id, api_token })
  }
}

#[derive(Debug, Clone)]
pub struct RuntimeConfig {
  pub csv_concurrency_limit: usize,
  pub d1_account_concurrency_limit: usize,
  pub d1_database_concurrency_limit: usize,
  pub d1_max_databases: usize,
  pub query_statement_batch_size: usize,
  pub d1_statements_per_request: usize,
  pub d1_daily_write_limit: u64,
  pub max_rows_per_workflow: u64,
  pub max_feed_download_bytes: u64,
  pub max_uncompressed_feed_bytes: u64,
  pub max_feed_archive_entries: usize,
  pub max_csv_record_bytes: u64,
  pub max_statement_payload_bytes: u64,
  pub max_temp_feed_storage_bytes: u64,
  pub db_size_threshold_bytes: u64,
  pub http_connect_timeout: Duration,
  pub http_request_timeout: Duration,
  pub d1_query_timeout: Duration,
  pub d1_max_query_retries: u32,
  pub d1_max_retry_delay: Duration,
  pub workflow_max_duration: Option<Duration>,
}

impl RuntimeConfig {
  pub fn from_env() -> Result<Self, ConfigError> {
    Self::from_lookup(|name| env::var(name).ok())
  }

  fn from_lookup(mut lookup: impl FnMut(&str) -> Option<String>) -> Result<Self, ConfigError> {
    let d1_account_concurrency_limit = bounded_usize(&mut lookup, "D1_CONCURRENCY_LIMIT", 64)?;
    let csv_concurrency_limit = d1_account_concurrency_limit.saturating_mul(2);
    let d1_database_concurrency_limit = match optional_bounded_usize(&mut lookup, "D1_DATABASE_CONCURRENCY_LIMIT", 64)? {
      Some(limit) if limit > d1_account_concurrency_limit => {
        return Err(ConfigError::InvalidEnvironment { name: "D1_DATABASE_CONCURRENCY_LIMIT", value: limit.to_string(), requirement: "must not exceed D1_CONCURRENCY_LIMIT" });
      }
      Some(limit) => limit,
      None => d1_account_concurrency_limit.min(DEFAULT_D1_DATABASE_CONCURRENCY_LIMIT),
    };
    let d1_max_databases = bounded_usize(&mut lookup, "D1_MAX_DATABASES", D1_MAX_DATABASES_UPPER_BOUND)?;
    let query_statement_batch_size = bounded_usize(&mut lookup, "QUERY_STATEMENT_BATCH_SIZE", 10_000)?;
    let d1_statements_per_request = bounded_usize(&mut lookup, "D1_STATEMENTS_PER_REQUEST", 16)?;
    let d1_daily_write_limit = positive_u64(&mut lookup, "D1_DAILY_WRITE_LIMIT")?;
    // Enforced below against minimum metadata + ledger reserve capacity.
    if METADATA_WRITE_RESERVE + LEDGER_WRITE_RESERVE >= d1_daily_write_limit {
      return Err(ConfigError::InvalidEnvironment { name: "D1_DAILY_WRITE_LIMIT", value: d1_daily_write_limit.to_string(), requirement: "must leave capacity above metadata and ledger reserves" });
    }
    let max_rows_per_workflow = positive_u64(&mut lookup, "MAX_ROWS_PER_WORKFLOW")?;
    let max_feed_download_bytes = scaled_bytes(&mut lookup, "MAX_FEED_DOWNLOAD_MB", 1024 * 1024)?;
    let max_uncompressed_feed_bytes = scaled_bytes(&mut lookup, "MAX_UNCOMPRESSED_FEED_MB", 1024 * 1024)?;
    let max_feed_archive_entries = bounded_usize(&mut lookup, "MAX_FEED_ARCHIVE_ENTRIES", 10_000)?;
    let (max_csv_record_kb, max_csv_record_bytes) = scaled_bytes_with_raw(&mut lookup, "MAX_CSV_RECORD_KB", 1024)?;
    if max_csv_record_bytes > max_uncompressed_feed_bytes {
      return Err(ConfigError::InvalidEnvironment { name: "MAX_CSV_RECORD_KB", value: max_csv_record_kb.to_string(), requirement: "must not exceed MAX_UNCOMPRESSED_FEED_MB" });
    }
    let (max_statement_payload_kb, max_statement_payload_bytes) = scaled_bytes_with_raw(&mut lookup, "MAX_STATEMENT_PAYLOAD_KB", 1024)?;
    if max_statement_payload_bytes < max_csv_record_bytes {
      return Err(ConfigError::InvalidEnvironment { name: "MAX_STATEMENT_PAYLOAD_KB", value: max_statement_payload_kb.to_string(), requirement: "must be at least MAX_CSV_RECORD_KB" });
    }
    if max_statement_payload_bytes > D1_MAX_VALUE_BYTES {
      return Err(ConfigError::InvalidEnvironment {
        name: "MAX_STATEMENT_PAYLOAD_KB",
        value: max_statement_payload_kb.to_string(),
        requirement: "must not exceed D1's 2,000,000-byte string-value limit",
      });
    }
    let (max_temp_feed_storage_mb, max_temp_feed_storage_bytes) = scaled_bytes_with_raw(&mut lookup, "MAX_TEMP_FEED_STORAGE_MB", 1024 * 1024)?;
    if max_temp_feed_storage_bytes < max_feed_download_bytes {
      return Err(ConfigError::InvalidEnvironment { name: "MAX_TEMP_FEED_STORAGE_MB", value: max_temp_feed_storage_mb.to_string(), requirement: "must be at least MAX_FEED_DOWNLOAD_MB" });
    }
    let db_size_threshold_bytes = scaled_bytes(&mut lookup, "DB_SIZE_THRESHOLD_MB", 1024 * 1024)?;
    let http_connect_timeout = Duration::from_secs(positive_u64(&mut lookup, "HTTP_CONNECT_TIMEOUT_SECS")?);
    let http_request_timeout = Duration::from_secs(positive_u64(&mut lookup, "HTTP_REQUEST_TIMEOUT_SECS")?);
    let d1_query_timeout = Duration::from_secs(positive_u64(&mut lookup, "D1_QUERY_TIMEOUT_SECS")?);
    let d1_max_query_retries = bounded_u32_allowing_zero(&mut lookup, "D1_MAX_QUERY_RETRIES", 16)?;
    let d1_max_retry_delay = Duration::from_secs(positive_u64(&mut lookup, "D1_MAX_RETRY_DELAY_SECS")?);
    let workflow_max_duration = optional_positive_u64(&mut lookup, "WORKFLOW_MAX_DURATION_SECS")?.map(Duration::from_secs);

    Ok(Self {
      csv_concurrency_limit,
      d1_account_concurrency_limit,
      d1_database_concurrency_limit,
      d1_max_databases,
      query_statement_batch_size,
      d1_statements_per_request,
      d1_daily_write_limit,
      max_rows_per_workflow,
      max_feed_download_bytes,
      max_uncompressed_feed_bytes,
      max_feed_archive_entries,
      max_csv_record_bytes,
      max_statement_payload_bytes,
      max_temp_feed_storage_bytes,
      db_size_threshold_bytes,
      http_connect_timeout,
      http_request_timeout,
      d1_query_timeout,
      d1_max_query_retries,
      d1_max_retry_delay,
      workflow_max_duration,
    })
  }
}

fn optional_env(lookup: &mut impl FnMut(&str) -> Option<String>, name: &str) -> Option<String> {
  lookup(name).map(|value| value.trim().to_owned()).filter(|value| !value.is_empty())
}

fn required_environment_value(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str) -> Result<String, ConfigError> {
  optional_env(lookup, name).ok_or(ConfigError::MissingEnvironment { name })
}

fn parse_env<T: std::str::FromStr>(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, requirement: &'static str) -> Result<(T, String), ConfigError> {
  let value = required_environment_value(lookup, name)?;
  let Ok(parsed) = value.parse::<T>() else {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement });
  };
  Ok((parsed, value))
}

fn optional_bounded_usize(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, maximum: usize) -> Result<Option<usize>, ConfigError> {
  let Some(value) = optional_env(lookup, name) else {
    return Ok(None);
  };
  let Ok(parsed) = value.parse::<usize>() else {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "must be a positive integer" });
  };
  if parsed == 0 || parsed > maximum {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "is outside the supported positive range" });
  }
  Ok(Some(parsed))
}

fn optional_positive_u64(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str) -> Result<Option<u64>, ConfigError> {
  let Some(value) = optional_env(lookup, name) else {
    return Ok(None);
  };
  let Ok(parsed) = value.parse::<u64>() else {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "must be a positive integer" });
  };
  if parsed == 0 {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "must be greater than zero" });
  }
  Ok(Some(parsed))
}

fn bounded_usize(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, maximum: usize) -> Result<usize, ConfigError> {
  let (parsed, value) = parse_env(lookup, name, "must be a positive integer")?;
  if parsed == 0 || parsed > maximum {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "is outside the supported positive range" });
  }
  Ok(parsed)
}

fn bounded_u32_allowing_zero(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, maximum: u32) -> Result<u32, ConfigError> {
  let (parsed, value) = parse_env(lookup, name, "must be a non-negative integer")?;
  if parsed > maximum {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "is outside the supported non-negative range" });
  }
  Ok(parsed)
}

fn positive_u64(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str) -> Result<u64, ConfigError> {
  let (parsed, value) = parse_env(lookup, name, "must be a positive integer")?;
  if parsed == 0 {
    return Err(ConfigError::InvalidEnvironment { name, value, requirement: "must be greater than zero" });
  }
  Ok(parsed)
}

fn scaled_bytes(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, unit_bytes: u64) -> Result<u64, ConfigError> {
  Ok(scaled_bytes_with_raw(lookup, name, unit_bytes)?.1)
}

fn scaled_bytes_with_raw(lookup: &mut impl FnMut(&str) -> Option<String>, name: &'static str, unit_bytes: u64) -> Result<(u64, u64), ConfigError> {
  let raw = positive_u64(lookup, name)?;
  let bytes = raw.checked_mul(unit_bytes).ok_or_else(|| ConfigError::InvalidEnvironment { name, value: raw.to_string(), requirement: "must fit in bytes" })?;
  Ok((raw, bytes))
}

pub fn load_config(path: impl AsRef<Path>) -> Result<ProvidersToml, ConfigError> {
  let providers_toml_str = fs::read_to_string(path)?;
  let config: ProvidersToml = toml_edit::de::from_str(&providers_toml_str)?;
  config.validate()?;
  Ok(config)
}

#[cfg(test)]
#[path = "../../test/unit/importer/config.rs"]
mod tests;
