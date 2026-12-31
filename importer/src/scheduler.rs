use crate::error::ProcessorError;
use crate::workflow::ShutdownSignal;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use tokio::task::JoinSet;

pub(crate) trait NamedWorkItem: Send + 'static {
  fn name(&self) -> &str;
  fn account(&self) -> &str;
}

pub(crate) struct WaveStepOutcome<P> {
  pub(crate) remaining: Option<P>,
  pub(crate) rows_processed: u64,
  pub(crate) write_budget_exhausted: bool,
  pub(crate) shutdown_requested: bool,
}

pub(crate) struct WaveScheduleSummary<P> {
  pub(crate) total_rows_processed: u64,
  pub(crate) remaining_providers: Vec<P>,
  pub(crate) failed_providers: Vec<String>,
  pub(crate) failed_accounts: BTreeSet<String>,
  pub(crate) exhausted_accounts: BTreeSet<String>,
  pub(crate) has_join_error: bool,
  pub(crate) write_budget_exhausted: bool,
  pub(crate) shutdown_requested: bool,
  pub(crate) has_error: bool,
  pub(crate) waves_executed: u64,
}

pub(crate) async fn run_waves<P, E, C, F, Fut>(
  mut prepared: Vec<P>,
  max_rows_per_workflow: u64,
  shutdown: &ShutdownSignal,
  mut account_write_cap: C,
  mut run_provider_wave: F,
) -> Result<WaveScheduleSummary<P>, ProcessorError>
where
  P: NamedWorkItem,
  E: std::fmt::Display + Send + 'static,
  C: FnMut(&str) -> Option<u64>,
  F: FnMut(P, u64) -> Fut,
  Fut: Future<Output = Result<WaveStepOutcome<P>, E>> + Send + 'static,
{
  prepared.sort_by(|left, right| left.name().cmp(right.name()));
  let prepared_count = u64::try_from(prepared.len()).unwrap_or(u64::MAX);
  if max_rows_per_workflow < prepared_count {
    return Err(ProcessorError::Invariant(format!("MAX_ROWS_PER_WORKFLOW={max_rows_per_workflow} cannot provide at least one row to each of the {} providers with pending work", prepared.len())));
  }

  let mut has_error = false;
  let mut has_join_error = false;
  let mut failed_providers = Vec::new();
  let mut failed_accounts = BTreeSet::new();
  let mut exhausted_accounts = BTreeSet::new();
  let mut pending = prepared;
  let mut stopped_remaining = Vec::new();
  let mut remaining_budget = max_rows_per_workflow;
  let mut total_rows_processed = 0_u64;
  let mut wave = 0_u64;
  let mut shutdown_requested = shutdown.is_triggered();

  while !pending.is_empty() && remaining_budget != 0 && !shutdown_requested {
    wave += 1;
    let row_limits = fair_account_row_limits(remaining_budget, &pending, &mut account_write_cap);
    let mut processing_tasks = JoinSet::new();
    let mut task_metadata = BTreeMap::new();
    let mut next_pending = Vec::new();
    for (prepared_provider, max_rows) in pending.into_iter().zip(row_limits) {
      if max_rows == 0 {
        next_pending.push(prepared_provider);
        continue;
      }
      let provider_name = prepared_provider.name().to_owned();
      let account_name = prepared_provider.account().to_owned();
      println!("[{provider_name}] Processing wave {wave} with a fair allocation of {max_rows} rows (account '{account_name}')");
      let future = run_provider_wave(prepared_provider, max_rows);
      let task_provider = provider_name.clone();
      let task_account = account_name.clone();
      let abort_handle = processing_tasks.spawn(async move {
        let result = future.await;
        (provider_name, account_name, max_rows, result)
      });
      task_metadata.insert(abort_handle.id(), (task_provider, task_account));
    }

    let mut processed_this_wave = 0_u64;
    let mut exhausted_this_wave = BTreeSet::new();
    let mut failed_this_wave = BTreeSet::new();
    while let Some(result) = processing_tasks.join_next().await {
      match result {
        Ok((provider_name, account_name, max_rows, Ok(outcome))) => {
          if outcome.rows_processed > max_rows {
            println!("[{provider_name}] Provider exceeded its {max_rows}-row allocation with {} rows", outcome.rows_processed);
            failed_providers.push(provider_name);
            failed_this_wave.insert(account_name.clone());
            has_error = true;
          }
          processed_this_wave = processed_this_wave.saturating_add(outcome.rows_processed.min(max_rows));
          if outcome.write_budget_exhausted {
            exhausted_this_wave.insert(account_name);
          }
          shutdown_requested |= outcome.shutdown_requested;
          if let Some(provider) = outcome.remaining {
            next_pending.push(provider);
          }
        }
        Ok((provider_name, account_name, _, Err(error))) => {
          println!("[{provider_name}] Error processing provider (account '{account_name}'): {error}");
          failed_providers.push(provider_name);
          failed_this_wave.insert(account_name);
          has_error = true;
        }
        Err(error) => {
          if let Some((provider_name, account_name)) = task_metadata.remove(&error.id()) {
            println!("[{provider_name}] Provider processing task failed to join (account '{account_name}'): {error}");
            failed_providers.push(provider_name);
            failed_this_wave.insert(account_name);
          } else {
            println!("Provider processing task failed to join: {error}");
            has_join_error = true;
          }
          has_error = true;
        }
      }
    }

    shutdown_requested |= shutdown.is_triggered();
    total_rows_processed = total_rows_processed.saturating_add(processed_this_wave);
    remaining_budget = max_rows_per_workflow.saturating_sub(total_rows_processed);

    let pending_accounts = next_pending.iter().map(|provider| provider.account().to_owned()).collect::<BTreeSet<_>>();
    for account_name in pending_accounts {
      if !exhausted_accounts.contains(&account_name) && !exhausted_this_wave.contains(&account_name) && account_write_cap(&account_name) == Some(0) {
        exhausted_this_wave.insert(account_name);
      }
    }

    for account_name in &exhausted_this_wave {
      println!("[account {account_name}] D1 workflow write budget reached; preserving checkpoints for the next scheduled run");
    }
    exhausted_accounts.extend(exhausted_this_wave);
    failed_accounts.extend(failed_this_wave);

    let mut continuing = Vec::new();
    for provider in next_pending {
      if exhausted_accounts.contains(provider.account()) || failed_accounts.contains(provider.account()) {
        stopped_remaining.push(provider);
      } else {
        continuing.push(provider);
      }
    }
    continuing.sort_by(|left, right| left.name().cmp(right.name()));
    pending = continuing;

    if has_join_error {
      stopped_remaining.extend(pending);
      pending = Vec::new();
      break;
    }
    if shutdown_requested {
      println!("Graceful shutdown requested; preserving checkpoints for the next scheduled run");
      stopped_remaining.extend(pending);
      pending = Vec::new();
      break;
    }
    if pending.is_empty() || processed_this_wave == 0 || remaining_budget == 0 {
      stopped_remaining.extend(pending);
      pending = Vec::new();
      break;
    }

    let next_accounts = pending.iter().map(|provider| provider.account().to_owned()).collect::<BTreeSet<_>>();
    let next_budget = next_accounts.iter().fold(0_u64, |total, account| {
      let cap = account_write_cap(account).unwrap_or(remaining_budget);
      total.saturating_add(cap)
    });
    let effective_next_budget = remaining_budget.min(next_budget);
    println!("Redistributing {effective_next_budget} unused workflow rows across {} provider(s) with pending work", pending.len());
  }

  stopped_remaining.extend(pending);
  stopped_remaining.sort_by(|left, right| left.name().cmp(right.name()));
  failed_providers.sort();
  failed_providers.dedup();
  let write_budget_exhausted = !exhausted_accounts.is_empty();
  Ok(WaveScheduleSummary {
    total_rows_processed,
    remaining_providers: stopped_remaining,
    failed_providers,
    failed_accounts,
    exhausted_accounts,
    has_join_error,
    write_budget_exhausted,
    shutdown_requested,
    has_error,
    waves_executed: wave,
  })
}

pub(crate) fn fair_account_row_limits<P: NamedWorkItem>(total_budget: u64, pending: &[P], account_write_cap: &mut impl FnMut(&str) -> Option<u64>) -> Vec<u64> {
  if pending.is_empty() {
    return Vec::new();
  }

  let mut by_account: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
  for (index, provider) in pending.iter().enumerate() {
    by_account.entry(provider.account()).or_default().push(index);
  }

  let mut account_caps: BTreeMap<&str, u64> = BTreeMap::new();
  for (&account, indices) in &by_account {
    let provider_count = u64::try_from(indices.len()).unwrap_or(u64::MAX);
    let cap = match account_write_cap(account) {
      Some(writes_remaining) => writes_remaining.max(provider_count),
      None => u64::MAX,
    };
    account_caps.insert(account, cap);
  }

  let mut account_allocations: BTreeMap<&str, u64> = by_account.keys().map(|&account| (account, 0)).collect();
  let mut uncapped: BTreeSet<&str> = by_account.keys().copied().collect();
  let mut remaining_to_allocate = total_budget;

  while remaining_to_allocate > 0 && !uncapped.is_empty() {
    let active_indices = pending.iter().enumerate().filter(|(_, provider)| uncapped.contains(provider.account())).map(|(index, _)| index).collect::<Vec<_>>();
    let fair_shares = fair_row_limits(remaining_to_allocate, active_indices.len());
    let mut tentative_additions: BTreeMap<&str, u64> = BTreeMap::new();
    for (index, share) in active_indices.into_iter().zip(fair_shares) {
      let account = pending[index].account();
      let entry = tentative_additions.entry(account).or_insert(0);
      *entry = entry.saturating_add(share);
    }

    let mut newly_capped = Vec::new();
    for (&account, &addition) in &tentative_additions {
      let current = account_allocations[account];
      let cap = account_caps[account];
      if current.saturating_add(addition) >= cap {
        let granted = cap.saturating_sub(current);
        account_allocations.insert(account, cap);
        remaining_to_allocate = remaining_to_allocate.saturating_sub(granted);
        newly_capped.push(account);
      }
    }

    if newly_capped.is_empty() {
      for (account, addition) in tentative_additions {
        let entry = account_allocations.entry(account).or_insert(0);
        *entry = entry.saturating_add(addition);
      }
      break;
    }

    for account in newly_capped {
      uncapped.remove(account);
    }
  }

  let mut limits = vec![0_u64; pending.len()];
  for (account, indices) in by_account {
    let account_total = account_allocations.get(account).copied().unwrap_or(0);
    let per_provider = fair_row_limits(account_total, indices.len());
    for (index, limit) in indices.into_iter().zip(per_provider) {
      limits[index] = limit;
    }
  }
  limits
}

pub(crate) fn fair_row_limits(total: u64, consumers: usize) -> Vec<u64> {
  if consumers == 0 {
    return Vec::new();
  }
  let consumer_count = u64::try_from(consumers).unwrap_or(u64::MAX);
  let base = total / consumer_count;
  let remainder = total % consumer_count;
  (0..consumers).map(|index| base + u64::from(u64::try_from(index).unwrap_or(u64::MAX) < remainder)).collect()
}

#[cfg(test)]
#[path = "../../test/unit/importer/scheduler.rs"]
mod tests;
