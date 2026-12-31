use super::*;

#[derive(Clone, Debug)]
struct FakeProvider {
  name: String,
  account: String,
  rows_remaining: u64,
  exhaust_write_budget: bool,
  fail_wave: bool,
}

impl FakeProvider {
  fn new(name: &str, account: &str, rows_remaining: u64) -> Self {
    Self { name: name.to_owned(), account: account.to_owned(), rows_remaining, exhaust_write_budget: false, fail_wave: false }
  }
}

impl NamedWorkItem for FakeProvider {
  fn name(&self) -> &str {
    &self.name
  }

  fn account(&self) -> &str {
    &self.account
  }
}

#[test]
fn fair_row_limits_are_exact_and_balanced() {
  let limits = fair_row_limits(10_000, 6);
  assert_eq!(limits.iter().sum::<u64>(), 10_000);
  assert_eq!(limits, vec![1_667, 1_667, 1_667, 1_667, 1_666, 1_666]);
  assert!(fair_row_limits(10_000, 0).is_empty());
}

#[test]
fn fair_account_row_limits_water_fills_across_accounts_with_different_write_caps() {
  let providers = vec![FakeProvider::new("a1", "1", 500), FakeProvider::new("a2", "1", 500), FakeProvider::new("b1", "2", 500), FakeProvider::new("b2", "2", 500)];
  let limits = fair_account_row_limits(1_000, &providers, &mut |account| match account {
    "1" => Some(100),
    "2" => Some(10_000),
    _ => None,
  });
  assert_eq!(limits, vec![50, 50, 450, 450]);
  assert_eq!(limits.iter().sum::<u64>(), 1_000);
}

#[tokio::test]
async fn redistributes_unused_rows_across_waves_until_budget_or_work_completes() -> Result<(), ProcessorError> {
  let providers = vec![FakeProvider::new("alpha", "1", 20), FakeProvider::new("beta", "1", 80)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    |mut provider, max_rows| async move {
      let consumed = provider.rows_remaining.min(max_rows);
      provider.rows_remaining -= consumed;
      let remaining = (provider.rows_remaining != 0).then_some(provider);
      Ok::<_, String>(WaveStepOutcome { remaining, rows_processed: consumed, write_budget_exhausted: false, shutdown_requested: false })
    },
  )
  .await?;

  assert_eq!(summary.waves_executed, 2);
  assert_eq!(summary.total_rows_processed, 100);
  assert!(summary.remaining_providers.is_empty());
  assert!(!summary.shutdown_requested);
  assert!(!summary.has_error);
  Ok(())
}

#[tokio::test]
async fn stops_on_write_budget_exhaustion_without_flagging_error() -> Result<(), ProcessorError> {
  let mut alpha = FakeProvider::new("alpha", "1", 100);
  alpha.exhaust_write_budget = true;
  let providers = vec![alpha, FakeProvider::new("beta", "1", 100)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    |mut provider, max_rows| async move {
      let consumed = (max_rows / 2).max(1);
      provider.rows_remaining = provider.rows_remaining.saturating_sub(consumed);
      let exhaust = provider.exhaust_write_budget;
      Ok::<_, String>(WaveStepOutcome { remaining: Some(provider), rows_processed: consumed, write_budget_exhausted: exhaust, shutdown_requested: false })
    },
  )
  .await?;

  assert_eq!(summary.waves_executed, 1);
  assert!(summary.write_budget_exhausted);
  assert!(!summary.shutdown_requested);
  assert_eq!(summary.remaining_providers.len(), 2);
  assert!(!summary.has_error);
  Ok(())
}

#[tokio::test]
async fn drops_only_exhausted_account_while_healthy_account_finishes_subsequent_waves() -> Result<(), ProcessorError> {
  let mut acc1_provider = FakeProvider::new("ktmb", "1", 100);
  acc1_provider.exhaust_write_budget = true;
  let providers = vec![acc1_provider, FakeProvider::new("rapid-rail-kl", "2", 80)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    |mut provider, max_rows| async move {
      let consumed = if provider.exhaust_write_budget { 10.min(max_rows) } else { provider.rows_remaining.min(max_rows) };
      provider.rows_remaining = provider.rows_remaining.saturating_sub(consumed);
      let exhaust = provider.exhaust_write_budget;
      let remaining = (provider.rows_remaining != 0).then_some(provider);
      Ok::<_, String>(WaveStepOutcome { remaining, rows_processed: consumed, write_budget_exhausted: exhaust, shutdown_requested: false })
    },
  )
  .await?;

  assert_eq!(summary.waves_executed, 2);
  assert_eq!(summary.total_rows_processed, 90);
  assert!(summary.write_budget_exhausted);
  assert!(summary.exhausted_accounts.contains("1"));
  assert!(!summary.exhausted_accounts.contains("2"));
  assert_eq!(summary.remaining_providers.len(), 1);
  assert_eq!(summary.remaining_providers[0].name(), "ktmb");
  assert!(!summary.has_error);
  Ok(())
}

#[tokio::test]
async fn isolates_failed_account_while_healthy_account_completes_remaining_waves() -> Result<(), ProcessorError> {
  let mut acc1_provider = FakeProvider::new("ktmb", "1", 100);
  acc1_provider.fail_wave = true;
  let providers = vec![acc1_provider, FakeProvider::new("rapid-rail-kl", "2", 80)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    |mut provider, max_rows| async move {
      if provider.fail_wave {
        return Err("injected account 1 error".to_owned());
      }
      let consumed = provider.rows_remaining.min(max_rows);
      provider.rows_remaining = provider.rows_remaining.saturating_sub(consumed);
      let remaining = (provider.rows_remaining != 0).then_some(provider);
      Ok(WaveStepOutcome { remaining, rows_processed: consumed, write_budget_exhausted: false, shutdown_requested: false })
    },
  )
  .await?;

  assert!(summary.has_error);
  assert_eq!(summary.waves_executed, 2);
  assert_eq!(summary.total_rows_processed, 80);
  assert!(summary.failed_accounts.contains("1"));
  assert!(!summary.failed_accounts.contains("2"));
  assert!(summary.remaining_providers.is_empty());
  Ok(())
}

#[tokio::test]
async fn isolates_panicking_task_to_its_account_while_healthy_account_completes() -> Result<(), ProcessorError> {
  let providers = vec![FakeProvider::new("ktmb", "1", 100), FakeProvider::new("rapid-rail-kl", "2", 80)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    |mut provider, max_rows| async move {
      if provider.account == "1" {
        panic!("injected panic in account 1");
      }
      let consumed = provider.rows_remaining.min(max_rows);
      provider.rows_remaining = provider.rows_remaining.saturating_sub(consumed);
      let remaining = (provider.rows_remaining != 0).then_some(provider);
      Ok::<_, String>(WaveStepOutcome { remaining, rows_processed: consumed, write_budget_exhausted: false, shutdown_requested: false })
    },
  )
  .await?;

  assert!(summary.has_error);
  assert!(!summary.has_join_error);
  assert_eq!(summary.waves_executed, 2);
  assert_eq!(summary.total_rows_processed, 80);
  assert!(summary.failed_accounts.contains("1"));
  assert!(!summary.failed_accounts.contains("2"));
  assert!(summary.remaining_providers.is_empty());
  Ok(())
}

#[tokio::test]
async fn stops_between_waves_when_shutdown_signal_triggers() -> Result<(), ProcessorError> {
  let providers = vec![FakeProvider::new("alpha", "1", 10), FakeProvider::new("beta", "1", 90)];
  let shutdown = ShutdownSignal::new();
  let wave_shutdown = shutdown.clone();
  let summary = run_waves(
    providers,
    100,
    &shutdown,
    |_| None,
    move |mut provider, max_rows| {
      let signal = wave_shutdown.clone();
      async move {
        let consumed = provider.rows_remaining.min(max_rows);
        provider.rows_remaining -= consumed;
        signal.trigger();
        let remaining = (provider.rows_remaining != 0).then_some(provider);
        Ok::<_, String>(WaveStepOutcome { remaining, rows_processed: consumed, write_budget_exhausted: false, shutdown_requested: true })
      }
    },
  )
  .await?;

  assert_eq!(summary.waves_executed, 1);
  assert!(summary.shutdown_requested);
  assert_eq!(summary.remaining_providers.len(), 1);
  assert!(!summary.has_error);
  Ok(())
}

#[tokio::test]
async fn over_allocation_flags_error() -> Result<(), ProcessorError> {
  let providers = vec![FakeProvider::new("alpha", "1", 10)];
  let shutdown = ShutdownSignal::new();
  let summary = run_waves(
    providers,
    10,
    &shutdown,
    |_| None,
    |_provider, max_rows| async move { Ok::<_, String>(WaveStepOutcome { remaining: None, rows_processed: max_rows + 1, write_budget_exhausted: false, shutdown_requested: false }) },
  )
  .await?;

  assert!(summary.has_error);
  Ok(())
}

#[tokio::test]
async fn caps_wave_allocations_by_remaining_write_budget_and_prevents_provider_starvation() -> Result<(), ProcessorError> {
  use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
  };

  let providers = vec![FakeProvider::new("alpha", "1", 500), FakeProvider::new("beta", "1", 500), FakeProvider::new("gamma", "1", 500), FakeProvider::new("delta", "1", 500)];
  let shutdown = ShutdownSignal::new();
  let remaining_writes = Arc::new(AtomicU64::new(100));
  let allocated = Arc::new(Mutex::new(Vec::new()));
  let writes_for_cap = remaining_writes.clone();
  let writes_for_wave = remaining_writes.clone();
  let allocated_for_wave = allocated.clone();

  let summary = run_waves(
    providers,
    5_000_000,
    &shutdown,
    move |_| Some(writes_for_cap.load(Ordering::Relaxed)),
    move |mut provider, max_rows| {
      let writes = writes_for_wave.clone();
      let allocated = allocated_for_wave.clone();
      async move {
        if let Ok(mut guard) = allocated.lock() {
          guard.push((provider.name.clone(), max_rows));
        }
        let consumed = provider.rows_remaining.min(max_rows);
        provider.rows_remaining -= consumed;
        writes.fetch_sub(consumed, Ordering::Relaxed);
        Ok::<_, String>(WaveStepOutcome { remaining: Some(provider), rows_processed: consumed, write_budget_exhausted: false, shutdown_requested: false })
      }
    },
  )
  .await?;

  assert_eq!(summary.waves_executed, 1);
  assert_eq!(summary.total_rows_processed, 100);
  assert!(summary.write_budget_exhausted);
  assert_eq!(summary.remaining_providers.len(), 4);
  assert!(!summary.has_error);
  let mut got = allocated.lock().map(|guard| guard.clone()).unwrap_or_default();
  got.sort();
  assert_eq!(got, vec![("alpha".to_owned(), 25), ("beta".to_owned(), 25), ("delta".to_owned(), 25), ("gamma".to_owned(), 25)]);
  Ok(())
}
