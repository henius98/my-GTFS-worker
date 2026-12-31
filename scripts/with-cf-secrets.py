#!/usr/bin/env python3
"""Run a command with only matching CLOUDFLARE_ACCOUNT_ID*/CLOUDFLARE_API_TOKEN* secrets injected."""

import json
import os
import re
import subprocess
import sys

SECRET_PATTERN = re.compile(r"^CLOUDFLARE_(ACCOUNT_ID|API_TOKEN)(_[A-Z0-9_]+)?$")


def main() -> int:
  args = sys.argv[1:]
  if args and args[0] == "--":
    args = args[1:]
  if not args:
    print("Usage: with-cf-secrets.py -- <command> [args...]", file=sys.stderr)
    return 2

  raw_secrets = os.environ.get("SECRETS_JSON") or "{}"
  secrets = json.loads(raw_secrets)
  child_env = {key: value for key, value in os.environ.items() if key != "SECRETS_JSON"}

  exported = []
  for key, value in sorted(secrets.items()):
    if SECRET_PATTERN.match(key) and isinstance(value, str) and value.strip():
      clean = value.strip()
      print(f"::add-mask::{clean}", flush=True)
      child_env[key] = clean
      exported.append(key)

  print(f"Scoped {len(exported)} Cloudflare credential secret(s) to command: {', '.join(exported)}", flush=True)
  completed = subprocess.run(args, env=child_env, check=False)
  return completed.returncode


if __name__ == "__main__":
  sys.exit(main())
