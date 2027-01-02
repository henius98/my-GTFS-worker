use crate::config::{ConfigError, ProviderConfig, ProvidersToml, RuntimeConfig};
use crate::d1::{D1Client, D1Usage};
use crate::error::ProcessorError;
use crate::fares;
use crate::feed::{FeedFetcher, FeedStore, TempFeedStorage};
use crate::processor;
use crate::ridership;
use crate::rotation::DatabaseRotator;
use crate::scheduler::{self, WaveScheduleSummary};
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::PathBuf;
use std::sync::{
  Arc,
  atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;

#[derive(Clone, Default)]
pub struct ShutdownSignal {
  triggered: Arc<AtomicBool>,
  notify: Arc<Notify>,
}

impl ShutdownSignal {
  pub fn new() -> Self {
    Self::default()
  }

  pub fn trigger(&self) {
    if !self.triggered.swap(true, Ordering::SeqCst) {
      self.notify.notify_waiters();
    }
  }

  pub fn is_triggered(&self) -> bool {
    self.triggered.load(Ordering::Relaxed)
  }

  pub async fn wait(&self) {
    loop {
      let notified = self.notify.notified();
      tokio::pin!(notified);
      let _ = notified.as_mut().enable();
      if self.triggered.load(Ordering::Acquire) {
        return;
      }
      notified.await;
    }
  }
}

struct AbortOnDrop(Option<tokio::task::JoinHandle<()>>);

impl Drop for AbortOnDrop {
  fn drop(&mut self) {
    if let Some(handle) = self.0.take() {
      handle.abort();
    }
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowSummary {
  pub deferred: bool,
  pub total_rows_processed: u64,
  pub remaining_providers: usize,
  pub write_budget_exhausted: bool,
  pub shutdown_requested: bool,
  pub has_error: bool,
  pub waves_executed: u64,
  pub usage: D1Usage,
}

fn format_incomplete_providers(names: &[&str]) -> String {
  if names.is_empty() { "0 provider(s) remain incomplete".to_owned() } else { format!("{} provider(s) remain incomplete ({})", names.len(), names.join(", ")) }
}

fn aggregate_usage(d1_clients: &BTreeMap<String, D1Client>) -> D1Usage {
  d1_clients.values().fold(D1Usage::default(), |total, client| total.saturating_add(client.usage()))
}

async fn release_leased_budgets(leased_accounts: &BTreeSet<String>, d1_clients: &BTreeMap<String, D1Client>) -> Option<crate::d1::D1Error> {
  let mut first_release_error = None;
  for account_name in leased_accounts {
    if let Some(client) = d1_clients.get(account_name)
      && let Err(error) = client.release_daily_budget().await
    {
      println!("[account {account_name}] Failed to release unused daily D1 budget: {error}");
      if first_release_error.is_none() {
        first_release_error = Some(error);
      }
    }
  }
  first_release_error
}

pub async fn run_import(
  providers: ProvidersToml,
  runtime: Arc<RuntimeConfig>,
  d1_client: D1Client,
  feed_fetcher: Arc<dyn FeedFetcher>,
  providers_path: impl Into<PathBuf>,
) -> Result<WorkflowSummary, ProcessorError> {
  run_import_with_shutdown(providers, runtime, d1_client, feed_fetcher, providers_path, ShutdownSignal::new()).await
}

pub async fn run_import_with_shutdown(
  providers: ProvidersToml,
  runtime: Arc<RuntimeConfig>,
  d1_client: D1Client,
  feed_fetcher: Arc<dyn FeedFetcher>,
  providers_path: impl Into<PathBuf>,
  shutdown: ShutdownSignal,
) -> Result<WorkflowSummary, ProcessorError> {
  providers.validate()?;
  if providers.accounts.len() != 1 {
    return Err(ConfigError::InvalidProviders("run_import requires exactly one configured account; use run_import_multi_account for multiple accounts".to_owned()).into());
  }
  let mut d1_clients = BTreeMap::new();
  d1_clients.insert(providers.accounts[0].name.clone(), d1_client);
  run_import_multi_account_with_shutdown(providers, runtime, d1_clients, feed_fetcher, providers_path, shutdown).await
}

pub async fn run_import_multi_account(
  providers: ProvidersToml,
  runtime: Arc<RuntimeConfig>,
  d1_clients: BTreeMap<String, D1Client>,
  feed_fetcher: Arc<dyn FeedFetcher>,
  providers_path: impl Into<PathBuf>,
) -> Result<WorkflowSummary, ProcessorError> {
  run_import_multi_account_with_shutdown(providers, runtime, d1_clients, feed_fetcher, providers_path, ShutdownSignal::new()).await
}

pub async fn run_import_multi_account_with_shutdown(
  providers: ProvidersToml,
  runtime: Arc<RuntimeConfig>,
  mut d1_clients: BTreeMap<String, D1Client>,
  feed_fetcher: Arc<dyn FeedFetcher>,
  providers_path: impl Into<PathBuf>,
  shutdown: ShutdownSignal,
) -> Result<WorkflowSummary, ProcessorError> {
  providers.validate()?;
  let providers_path = providers_path.into();

  let _deadline_guard = AbortOnDrop(runtime.workflow_max_duration.map(|max_duration| {
    let deadline_shutdown = shutdown.clone();
    tokio::spawn(async move {
      tokio::time::sleep(max_duration).await;
      println!("Workflow soft duration limit ({}s) reached; draining in-flight batches and saving checkpoints", max_duration.as_secs());
      deadline_shutdown.trigger();
    })
  }));

  if shutdown.is_triggered() {
    return Ok(WorkflowSummary {
      deferred: false,
      total_rows_processed: 0,
      remaining_providers: 0,
      write_budget_exhausted: false,
      shutdown_requested: true,
      has_error: false,
      waves_executed: 0,
      usage: aggregate_usage(&d1_clients),
    });
  }

  let active_accounts = providers.active_accounts().into_iter().cloned().collect::<Vec<_>>();
  let mut lease_has_error = false;
  let mut budget_database_ids = BTreeMap::new();
  for account in &active_accounts {
    if !d1_clients.contains_key(&account.name) {
      println!("[account {}] Skipping account: D1 client failed to initialize or was not supplied.", account.name);
      lease_has_error = true;
      continue;
    }
    match providers.budget_database(&account.name) {
      Ok(budget_db) => {
        budget_database_ids.insert(account.name.clone(), budget_db.database_id.clone());
      }
      Err(error) => {
        println!("[account {}] Skipping account: {error}", account.name);
        lease_has_error = true;
      }
    }
  }

  let mut leased_accounts = BTreeSet::new();
  let mut deferred_accounts = BTreeSet::new();
  for account in &active_accounts {
    let Some(budget_database_id) = budget_database_ids.get(&account.name) else {
      continue;
    };
    let daily_write_limit = account.effective_daily_write_limit(&runtime);
    let Some(client) = d1_clients.get_mut(&account.name) else {
      continue;
    };
    match client.acquire_daily_budget(budget_database_id, daily_write_limit, daily_write_limit).await {
      Ok(true) => {
        leased_accounts.insert(account.name.clone());
      }
      Ok(false) => {
        println!("[account {}] Daily D1 budget cannot cover another workflow's metadata and ledger writes; deferring account until the next UTC day.", account.name);
        deferred_accounts.insert(account.name.clone());
      }
      Err(error) => {
        println!("[account {}] Error acquiring daily D1 budget: {error}", account.name);
        lease_has_error = true;
      }
    }
  }

  if leased_accounts.is_empty() && !lease_has_error && !deferred_accounts.is_empty() {
    return Ok(WorkflowSummary {
      deferred: true,
      total_rows_processed: 0,
      remaining_providers: 0,
      write_budget_exhausted: false,
      shutdown_requested: shutdown.is_triggered(),
      has_error: false,
      waves_executed: 0,
      usage: aggregate_usage(&d1_clients),
    });
  }

  let csv_semaphore = Arc::new(Semaphore::new(runtime.csv_concurrency_limit));
  let temp_storage = Arc::new(TempFeedStorage::new(runtime.max_temp_feed_storage_bytes));
  let feed_store = FeedStore::new(feed_fetcher.clone(), temp_storage, runtime.max_feed_download_bytes, runtime.max_uncompressed_feed_bytes, runtime.max_feed_archive_entries);
  let shared_rotation_lock = Arc::new(tokio::sync::Mutex::new(()));
  let mut rotators = BTreeMap::new();
  for account in &active_accounts {
    if leased_accounts.contains(&account.name)
      && let Some(client) = d1_clients.get(&account.name)
    {
      rotators.insert(
        account.name.clone(),
        DatabaseRotator::new(
          client.clone(),
          &providers_path,
          shared_rotation_lock.clone(),
          runtime.db_size_threshold_bytes,
          account.effective_max_databases(&runtime),
          runtime.max_statement_payload_bytes,
        ),
      );
    }
  }
  let mut preparation_tasks = JoinSet::new();

  let soft_duration_label = runtime.workflow_max_duration.map_or_else(|| "none".to_owned(), |duration| format!("{}s", duration.as_secs()));
  println!(
    "Importer limits: {} account(s) leased ({} active), {} logical workflow rows, {} default daily D1 write limit, {} CSV producers, {} D1 requests/account, {} request(s) per database, {} rows per statement, {} statements per request, {} default max databases, {}-byte downloads, {} uncompressed bytes/feed, {} archive entries/feed, {} bytes/CSV record, {} bytes/statement, {} bytes temporary feed storage, {} retries (max {}s delay), soft duration limit {}",
    leased_accounts.len(),
    active_accounts.len(),
    runtime.max_rows_per_workflow,
    runtime.d1_daily_write_limit,
    runtime.csv_concurrency_limit,
    runtime.d1_account_concurrency_limit,
    runtime.d1_database_concurrency_limit,
    runtime.query_statement_batch_size,
    runtime.d1_statements_per_request,
    runtime.d1_max_databases,
    runtime.max_feed_download_bytes,
    runtime.max_uncompressed_feed_bytes,
    runtime.max_feed_archive_entries,
    runtime.max_csv_record_bytes,
    runtime.max_statement_payload_bytes,
    runtime.max_temp_feed_storage_bytes,
    runtime.d1_max_query_retries,
    runtime.d1_max_retry_delay.as_secs(),
    soft_duration_label,
  );

  let mut preparation_has_error = false;
  for provider in providers.providers {
    if !provider.is_active || provider.database_id.is_empty() {
      println!("[{}] Skipping provider: database_id is empty or is_active false", provider.name);
      continue;
    }
    if !leased_accounts.contains(&provider.account) {
      println!("[{}] Skipping provider: account '{}' did not acquire a daily write lease", provider.name, provider.account);
      continue;
    }

    let (Some(client), Some(rotator)) = (d1_clients.get(&provider.account).cloned(), rotators.get(&provider.account).cloned()) else {
      println!("[{}] Missing D1 client or rotator for account '{}'", provider.name, provider.account);
      preparation_has_error = true;
      continue;
    };
    let feed_store = feed_store.clone();
    let prep_shutdown = shutdown.clone();
    preparation_tasks.spawn(async move {
      let provider_name = provider.name.clone();
      if prep_shutdown.is_triggered() {
        return (provider_name, Ok((provider, None)));
      }
      println!("[{provider_name}] Preparing provider (account '{}')", provider.account);
      let result = processor::prepare_provider(&client, &rotator, &feed_store, provider).await;
      (provider_name, result)
    });
  }

  let mut prepared = Vec::new();
  let mut ridership_providers = Vec::new();
  let mut fares_providers = Vec::new();
  while let Some(result) = preparation_tasks.join_next().await {
    match result {
      Ok((_, Ok((resolved_provider, maybe_prepared)))) => {
        if resolved_provider.ridership_url.as_deref().is_some_and(|url| !url.trim().is_empty()) {
          ridership_providers.push(resolved_provider.clone());
        }
        if resolved_provider.fares_url.as_deref().is_some_and(|url| !url.trim().is_empty()) {
          fares_providers.push(resolved_provider);
        }
        if let Some(provider) = maybe_prepared {
          prepared.push(provider);
        }
      }
      Ok((provider_name, Err(error))) => {
        println!("[{provider_name}] Error preparing provider: {error}");
        preparation_has_error = true;
      }
      Err(error) => {
        println!("Provider preparation task failed to join: {error}");
        preparation_has_error = true;
      }
    }
  }
  ridership_providers.sort_by(|left, right| left.name.cmp(&right.name));
  fares_providers.sort_by(|left, right| left.name.cmp(&right.name));

  let cache_extracted_csv = prepared.len() > 1;
  let wave_budget_clients = d1_clients.clone();
  let wave_clients = d1_clients.clone();
  let schedule = match scheduler::run_waves(
    prepared,
    runtime.max_rows_per_workflow,
    &shutdown,
    |account| wave_budget_clients.get(account).map(D1Client::remaining_data_writes),
    |prepared_provider, max_rows| {
      let account = prepared_provider.account().to_owned();
      let client = wave_clients.get(&account).cloned();
      let csv_sem = csv_semaphore.clone();
      let runtime = runtime.clone();
      let wave_shutdown = shutdown.clone();
      async move {
        let Some(client) = client else {
          return Err(ProcessorError::Invariant(format!("Missing D1 client for account {account:?}")));
        };
        processor::process_prepared_provider(&client, prepared_provider, csv_sem, runtime, max_rows, cache_extracted_csv, wave_shutdown).await
      }
    },
  )
  .await
  {
    Ok(schedule) => schedule,
    Err(error) => {
      let _ = release_leased_budgets(&leased_accounts, &d1_clients).await;
      return Err(error);
    }
  };

  let mut standalone_rows_processed = 0_u64;
  let mut standalone_exhausted_accounts = BTreeSet::new();
  let ridership_has_error = run_standalone_sync_phase(
    "ridership",
    &ridership_providers,
    &d1_clients,
    &schedule,
    runtime.max_rows_per_workflow,
    &shutdown,
    &mut standalone_rows_processed,
    &mut standalone_exhausted_accounts,
    |client, provider, remaining_rows| {
      let feed_store = &feed_store;
      let runtime = &runtime;
      let shutdown = &shutdown;
      async move {
        let outcome = ridership::sync_provider_ridership(client, feed_store, provider, runtime, remaining_rows, shutdown).await?;
        Ok((outcome.rows_written, outcome.write_budget_exhausted))
      }
    },
  )
  .await;

  let fares_has_error = run_standalone_sync_phase(
    "fares",
    &fares_providers,
    &d1_clients,
    &schedule,
    runtime.max_rows_per_workflow,
    &shutdown,
    &mut standalone_rows_processed,
    &mut standalone_exhausted_accounts,
    |client, provider, remaining_rows| {
      let feed_fetcher = feed_fetcher.clone();
      let runtime = &runtime;
      let shutdown = &shutdown;
      async move {
        let outcome = fares::sync_provider_fares(client, feed_fetcher, provider, runtime, remaining_rows, shutdown).await?;
        Ok((outcome.rows_written, outcome.write_budget_exhausted))
      }
    },
  )
  .await;

  let total_rows_processed = schedule.total_rows_processed.saturating_add(standalone_rows_processed);
  let write_budget_exhausted = schedule.write_budget_exhausted || !standalone_exhausted_accounts.is_empty();
  let has_error = lease_has_error || preparation_has_error || schedule.has_error || ridership_has_error || fares_has_error;
  let shutdown_requested = schedule.shutdown_requested || shutdown.is_triggered();
  let incomplete_provider_names = schedule.remaining_providers.iter().map(processor::PreparedProvider::name).collect::<Vec<_>>();
  println!(
    "Workflow logical-row budget: processed {} of {} rows; {}; write budget exhausted: {}; shutdown requested: {}",
    total_rows_processed,
    runtime.max_rows_per_workflow,
    format_incomplete_providers(&incomplete_provider_names),
    write_budget_exhausted,
    shutdown_requested,
  );

  // Release any provably unused daily writes for every leased account even if a provider
  // or another account failed; unsettled write reservations already deducted their worst-case estimates on drop.
  let first_release_error = release_leased_budgets(&leased_accounts, &d1_clients).await;
  if !has_error && let Some(error) = first_release_error {
    return Err(error.into());
  }

  if d1_clients.len() > 1 {
    for (account_name, client) in &d1_clients {
      let account_usage = client.usage();
      println!("[account {account_name}] D1 query metadata: {} rows read, {} rows written", account_usage.rows_read, account_usage.rows_written);
    }
  }
  let usage = aggregate_usage(&d1_clients);
  println!("D1 query metadata for this workflow: {} rows read, {} rows written", usage.rows_read, usage.rows_written);

  Ok(WorkflowSummary {
    deferred: false,
    total_rows_processed,
    remaining_providers: schedule.remaining_providers.len(),
    write_budget_exhausted,
    shutdown_requested,
    has_error,
    waves_executed: schedule.waves_executed,
    usage,
  })
}

#[allow(clippy::too_many_arguments)]
async fn run_standalone_sync_phase<'a, F, Fut>(
  label: &str,
  providers: &'a [ProviderConfig],
  d1_clients: &'a BTreeMap<String, D1Client>,
  schedule: &WaveScheduleSummary<processor::PreparedProvider>,
  max_rows_per_workflow: u64,
  shutdown: &ShutdownSignal,
  standalone_rows_processed: &mut u64,
  standalone_exhausted_accounts: &mut BTreeSet<String>,
  mut sync_fn: F,
) -> bool
where
  F: FnMut(&'a D1Client, &'a ProviderConfig, u64) -> Fut,
  Fut: Future<Output = Result<(u64, bool), ProcessorError>>,
{
  let mut has_error = false;
  for provider in providers {
    if shutdown.is_triggered() {
      break;
    }
    if schedule.exhausted_accounts.contains(&provider.account) || standalone_exhausted_accounts.contains(&provider.account) {
      println!("[{}] Deferring {label} sync: account '{}' write budget exhausted.", provider.name, provider.account);
      continue;
    }
    if schedule.failed_accounts.contains(&provider.account)
      || schedule.remaining_providers.iter().any(|remaining| remaining.name() == provider.name)
      || schedule.failed_providers.iter().any(|failed| failed == &provider.name)
      || schedule.has_join_error
    {
      println!("[{}] Deferring {label} sync: GTFS import did not complete swap.", provider.name);
      continue;
    }
    let remaining_workflow_rows = max_rows_per_workflow.saturating_sub(schedule.total_rows_processed.saturating_add(*standalone_rows_processed));
    if remaining_workflow_rows == 0 {
      println!("[{}] Deferring {label} sync: workflow logical-row budget exhausted.", provider.name);
      break;
    }
    let Some(client) = d1_clients.get(&provider.account) else {
      println!("[{}] Missing D1 client for account '{}'", provider.name, provider.account);
      has_error = true;
      continue;
    };
    match sync_fn(client, provider, remaining_workflow_rows).await {
      Ok((rows_written, write_budget_exhausted)) => {
        *standalone_rows_processed = standalone_rows_processed.saturating_add(rows_written);
        if write_budget_exhausted {
          standalone_exhausted_accounts.insert(provider.account.clone());
        }
      }
      Err(error) => {
        println!("[{}] Error syncing {label} data: {error}", provider.name);
        has_error = true;
      }
    }
  }
  has_error
}

#[cfg(test)]
#[path = "../../test/unit/importer/workflow.rs"]
mod tests;
