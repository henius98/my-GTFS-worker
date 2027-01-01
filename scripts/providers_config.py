#!/usr/bin/env python3
"""Single source of truth for loading and validating providers.toml across Python/shell scripts."""

from pathlib import Path
from typing import Any
import tomllib


def load_and_validate_providers(path: str | Path = "providers.toml") -> dict[str, Any]:
  with Path(path).open("rb") as f:
    data = tomllib.load(f)

  accounts = data.get("accounts", [])
  if not accounts:
    raise ValueError(f"{path} must define at least one [[accounts]] entry.")

  account_names: list[str] = []
  env_suffixes: set[str] = set()
  for account in accounts:
    name = str(account.get("name", "")).strip()
    if not name or not all(ch.isalnum() or ch in "_-" for ch in name):
      raise ValueError(f"Invalid [[accounts]] name '{name}' in {path}.")
    if name in account_names:
      raise ValueError(f"Duplicate [[accounts]] name '{name}' in {path}.")
    suffix = name.upper().replace("-", "_")
    if suffix in env_suffixes:
      raise ValueError(f"Account '{name}' collides on env suffix '{suffix}' in {path}.")
    max_dbs = account.get("max_databases", "")
    if max_dbs != "" and (isinstance(max_dbs, bool) or not isinstance(max_dbs, int) or max_dbs <= 0):
      raise ValueError(f"Account '{name}' max_databases must be a positive integer.")
    account_names.append(name)
    env_suffixes.add(suffix)

  providers = data.get("providers", [])
  manual_providers = data.get("manual_providers", [])
  for entry in providers + manual_providers:
    entry_name = str(entry.get("name", "")).strip()
    entry_account = str(entry.get("account", "")).strip()
    if not entry_name:
      raise ValueError(f"Every provider entry in {path} must define a non-empty name.")
    if entry_account not in account_names:
      raise ValueError(f"Provider '{entry_name}' references missing or unknown account '{entry_account}' in {path}.")

  for account in accounts:
    name = str(account.get("name", "")).strip()
    owned = [p.get("name") for p in providers if str(p.get("account", "")).strip() == name]
    budget_provider = str(account.get("budget_provider", "")).strip()
    if owned and not budget_provider:
      raise ValueError(f"Account '{name}' must define budget_provider because it owns [[providers]] entries.")
    if budget_provider and budget_provider not in owned:
      raise ValueError(f"Account '{name}' budget_provider '{budget_provider}' must name a [[providers]] entry assigned to account '{name}'.")

  return data
