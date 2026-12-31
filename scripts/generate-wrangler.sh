#!/bin/bash
# generate-wrangler.sh — Generates wrangler.toml (or a per-account Wrangler config) from providers.toml
set -euo pipefail

PROVIDERS_FILE="providers.toml"
OUTPUT_FILE="wrangler.toml"
TARGET_ACCOUNT=""

while [ "$#" -gt 0 ]; do
    case "$1" in
        --providers)
            PROVIDERS_FILE="$2"
            shift 2
            ;;
        --account)
            TARGET_ACCOUNT="$2"
            shift 2
            ;;
        --output)
            OUTPUT_FILE="$2"
            shift 2
            ;;
        -h|--help)
            echo "Usage: $0 [--providers <providers.toml>] [--account <name>] [--output <wrangler.toml>]"
            exit 0
            ;;
        *)
            echo "❌ Error: Unknown argument '$1'."
            exit 1
            ;;
    esac
done

# ── Pre-flight Checks ────────────────────────────────────────────────────────
if [ ! -f "$PROVIDERS_FILE" ]; then
    echo "❌ Error: $PROVIDERS_FILE not found in current directory."
    exit 1
fi

if ! command -v python3 &> /dev/null; then
    echo "❌ Error: 'python3' is required to securely parse $PROVIDERS_FILE."
    exit 1
fi

# ── Generate wrangler.toml using Python ──────────────────────────────────────
if [ -n "$TARGET_ACCOUNT" ]; then
    echo "→ Parsing $PROVIDERS_FILE for account '$TARGET_ACCOUNT' and generating $OUTPUT_FILE..."
else
    echo "→ Parsing $PROVIDERS_FILE and generating $OUTPUT_FILE..."
fi

python3 - "$PROVIDERS_FILE" "$OUTPUT_FILE" "$TARGET_ACCOUNT" << 'EOF'
import sys

try:
    import tomllib
except ImportError:
    try:
        import tomli as tomllib
    except ImportError:
        print("❌ Error: Python 3.11+ or 'tomli' package is required.")
        sys.exit(1)

PROVIDERS_FILE = sys.argv[1]
OUTPUT_FILE = sys.argv[2]
TARGET_ACCOUNT = sys.argv[3].strip()

try:
    with open(PROVIDERS_FILE, "rb") as f:
        providers_data = tomllib.load(f)
except Exception as e:
    print(f"❌ Error reading {PROVIDERS_FILE}: {e}")
    sys.exit(1)

accounts = providers_data.get("accounts", [])
if not accounts:
    print(f"❌ Error: {PROVIDERS_FILE} must define at least one [[accounts]] entry.")
    sys.exit(1)

account_names = []
env_suffixes = set()
for account in accounts:
    acc_name = str(account.get("name", "")).strip()
    if not acc_name or not all(ch.isalnum() or ch in "_-" for ch in acc_name):
        print(f"❌ Error: Invalid account name '{acc_name}' in {PROVIDERS_FILE}.")
        sys.exit(1)
    if acc_name in account_names:
        print(f"❌ Error: Duplicate account name '{acc_name}' in {PROVIDERS_FILE}.")
        sys.exit(1)
    suffix = acc_name.upper().replace("-", "_")
    if suffix in env_suffixes:
        print(f"❌ Error: Account '{acc_name}' collides on env suffix '{suffix}' in {PROVIDERS_FILE}.")
        sys.exit(1)
    account_names.append(acc_name)
    env_suffixes.add(suffix)

providers = providers_data.get("providers", [])
manual_providers = providers_data.get("manual_providers", [])
for entry in providers + manual_providers:
    entry_name = str(entry.get("name", "")).strip()
    entry_account = str(entry.get("account", "")).strip()
    if not entry_name:
        print(f"❌ Error: Every provider entry in {PROVIDERS_FILE} must define a non-empty name.")
        sys.exit(1)
    if entry_account not in account_names:
        print(f"❌ Error: Provider '{entry_name}' references missing or unknown account '{entry_account}' in {PROVIDERS_FILE}.")
        sys.exit(1)

for account in accounts:
    acc_name = str(account.get("name", "")).strip()
    owned = [p.get("name") for p in providers if str(p.get("account", "")).strip() == acc_name]
    budget_provider = str(account.get("budget_provider", "")).strip()
    if owned and not budget_provider:
        print(f"❌ Error: Account '{acc_name}' must define budget_provider because it owns [[providers]] entries.")
        sys.exit(1)
    if budget_provider and budget_provider not in owned:
        print(f"❌ Error: Account '{acc_name}' budget_provider '{budget_provider}' must name a [[providers]] entry assigned to account '{acc_name}'.")
        sys.exit(1)

if TARGET_ACCOUNT and TARGET_ACCOUNT not in account_names:
    print(f"❌ Error: Account '{TARGET_ACCOUNT}' not found in {PROVIDERS_FILE} (configured: {', '.join(account_names)}).")
    sys.exit(1)

scope_note = (
    f"# Scoped to Cloudflare account '{TARGET_ACCOUNT}' for remote deployment/migrations."
    if TARGET_ACCOUNT
    else "# Unified local dev configuration containing all active providers across accounts."
)

header = f"""# AUTO-GENERATED from providers.toml — do not edit directly.
# Regenerate with: ./scripts/generate-wrangler.sh
{scope_note}

name = "my-gtfs-worker"
main = "worker/build/index.js"
compatibility_date = "2026-09-08"

[placement]
mode = "smart"

[observability.logs]
enabled = true
head_sampling_rate = 1
invocation_logs = true
persist = true

[observability.traces]
enabled = false
head_sampling_rate = 1
persist = true

[build]
command = "bash ./scripts/build.sh"

[vars]
WORKER_CORS_ALLOW_ORIGIN = "*"                    # Value for the Access-Control-Allow-Origin response header.
WORKER_SQL_MAX_ROWS = "1000"                      # Worker SQL max rows; this is the maximum number of rows that can be returned in a single query to the worker.
WORKER_API_CACHE_TTL_SECONDS = "60"               # Short edge Cache-Control max-age lifetime in seconds for /status and /data (non-negative integer).
WORKER_MAP_MAX_ROUTES = "20"                      # Maximum distinct route_id values accepted in one /map request (positive integer).
WORKER_MAP_CACHE_EXPIRE_TIME = "05:00"            # Daily local time (HH:MM in WORKER_DEFAULT_TIMEZONE) when /map edge cache expires.
WORKER_DEFAULT_TIMEZONE = "Asia/Kuala_Lumpur"     # Default IANA timezone for Worker date and cache-expiry calculations.
WORKER_SCHEDULE_MAX_BYTES = "1048576"             # Maximum request payload size in bytes for PUT /<provider>/schedule.
WORKER_SCHEDULE_MAX_ROWS = "5000"                 # Maximum expanded GTFS rows accepted in one PUT /<provider>/schedule upload.

# ─── Provider D1 Databases ──────────────────────────────────────────────────
# All providers share the same worker, but queries route to the specific D1 database.
#
# Deploy:     ./scripts/deploy.sh
# Logs:       wrangler tail
"""

environments_count = 0

with open(OUTPUT_FILE, "w", encoding="utf-8") as out:
    out.write(header)

    for provider in providers + manual_providers:
        name = provider.get("name")
        if not name or provider.get("is_active") is False:
            continue

        account = str(provider.get("account", "")).strip()
        if TARGET_ACCOUNT and account != TARGET_ACCOUNT:
            continue

        db_id = provider.get("database_id", "")
        binding_name = f"DB_{name.upper().replace('-', '_')}"

        env_block = f"""
# ── {name} (account: {account}) ─────────────────────────────────────────────
[[d1_databases]]
binding = "{binding_name}"
database_id = "{db_id}"
migrations_dir = "migrations/{name}"
"""
        out.write(env_block)
        environments_count += 1

scope_suffix = f" for account '{TARGET_ACCOUNT}'" if TARGET_ACCOUNT else ""
print(f"✅ Generated {OUTPUT_FILE} from {PROVIDERS_FILE}{scope_suffix} ({environments_count} databases).")
EOF
