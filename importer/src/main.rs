use importer::config;
use importer::d1::D1Client;
use importer::feed::HttpFeedFetcher;
use importer::workflow::{self, ShutdownSignal};
use std::collections::BTreeMap;
use std::env;
use std::sync::Arc;

async fn wait_for_shutdown_signal() {
  #[cfg(unix)]
  {
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
      Ok(mut sigterm) => {
        tokio::select! {
          _ = tokio::signal::ctrl_c() => {}
          _ = sigterm.recv() => {}
        }
      }
      Err(error) => {
        eprintln!("Failed to install SIGTERM handler: {error}");
        let _ = tokio::signal::ctrl_c().await;
      }
    }
  }
  #[cfg(not(unix))]
  {
    let _ = tokio::signal::ctrl_c().await;
  }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
  let providers_path = match env::var("PROVIDERS_CONFIG") {
    Ok(path) if !path.trim().is_empty() => path,
    Ok(_) => return Err("PROVIDERS_CONFIG must not be empty".into()),
    Err(env::VarError::NotPresent) => "providers.toml".to_owned(),
    Err(error) => return Err(format!("Invalid PROVIDERS_CONFIG: {error}").into()),
  };
  let providers = config::load_config(&providers_path)?;
  let runtime = Arc::new(config::RuntimeConfig::from_env()?);
  let api_base_url = match env::var("D1_API_BASE_URL") {
    Ok(base_url) => Some(base_url),
    Err(env::VarError::NotPresent) => None,
    Err(error) => return Err(format!("Invalid D1_API_BASE_URL: {error}").into()),
  };

  let mut d1_clients = BTreeMap::new();
  let mut account_init_has_error = false;
  for account in providers.active_accounts() {
    let credentials = match providers.resolve_account_credentials(&account.name) {
      Ok(credentials) => credentials,
      Err(error) => {
        eprintln!("[account {}] Failed to resolve Cloudflare credentials: {error}", account.name);
        account_init_has_error = true;
        continue;
      }
    };
    let client = match &api_base_url {
      Some(base_url) => D1Client::with_base_url(credentials.account_id, credentials.api_token, base_url.clone(), &runtime),
      None => D1Client::new(credentials.account_id, credentials.api_token, &runtime),
    };
    match client {
      Ok(client) => {
        d1_clients.insert(account.name.clone(), client);
      }
      Err(error) => {
        eprintln!("[account {}] Failed to initialize D1 client: {error}", account.name);
        account_init_has_error = true;
      }
    }
  }
  let feed_fetcher = Arc::new(HttpFeedFetcher::new(&runtime)?);

  let shutdown = ShutdownSignal::new();
  let signal_shutdown = shutdown.clone();
  let signal_task = tokio::spawn(async move {
    wait_for_shutdown_signal().await;
    println!("Shutdown signal received; draining in-flight batches and saving checkpoints");
    signal_shutdown.trigger();
  });

  let summary = workflow::run_import_multi_account_with_shutdown(providers, runtime, d1_clients, feed_fetcher, &providers_path, shutdown).await?;
  signal_task.abort();
  if account_init_has_error || summary.has_error {
    return Err("One or more providers failed to process".into());
  }

  Ok(())
}
