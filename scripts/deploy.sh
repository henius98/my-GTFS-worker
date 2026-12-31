#!/bin/bash
# deploy.sh — Full lifecycle multi-account deployment for the unified GTFS worker.
set -euo pipefail

PROVIDERS_FILE="providers.toml"
DEPLOY_ONLY=false
TARGET_ACCOUNTS=()

while [ "$#" -gt 0 ]; do
  case "$1" in
    --account)
      IFS=',' read -r -a PARSED_ACCOUNTS <<< "$2"
      for ACC in "${PARSED_ACCOUNTS[@]}"; do
        ACC_TRIMMED="$(echo "$ACC" | xargs)"
        if [ -n "$ACC_TRIMMED" ]; then
          TARGET_ACCOUNTS+=("$ACC_TRIMMED")
        fi
      done
      shift 2
      ;;
    --deploy-only)
      DEPLOY_ONLY=true
      shift
      ;;
    -h|--help)
      echo "Usage: $0 [--account <name[,name2]>] [--deploy-only]"
      exit 0
      ;;
    *)
      echo "❌ Error: Unknown argument '$1'."
      exit 1
      ;;
  esac
done

TMP_FILES=()
cleanup() {
  if [ "${#TMP_FILES[@]}" -gt 0 ]; then
    for TMP in "${TMP_FILES[@]}"; do
      rm -f "$TMP"
    done
  fi
  rm -f .d1_info.tmp .d1_list.tmp
}
trap cleanup EXIT

# ── Pre-flight Checks ────────────────────────────────────────────────────────
if [ -f ".env" ]; then
  set -a
  # shellcheck source=/dev/null
  source .env
  set +a
fi

if ! command -v wrangler &> /dev/null; then
  echo "❌ Error: 'wrangler' CLI is not installed."
  echo "Please install it via: npm install -g wrangler"
  exit 1
fi

# Ensure Python 3 is available for robust TOML parsing
if ! command -v python3 &> /dev/null; then
  echo "❌ Error: 'python3' is required to securely parse providers.toml."
  exit 1
fi

if [ "$DEPLOY_ONLY" = false ] && ! [[ "${D1_MAX_DATABASES:-}" =~ ^[1-9][0-9]*$ ]]; then
  echo "❌ Error: D1_MAX_DATABASES must be a positive integer."
  exit 1
fi

mapfile -t ALL_ACCOUNT_ROWS < <(
  python3 - "$PROVIDERS_FILE" << 'EOF'
import sys, tomllib

with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)

accounts = data.get("accounts", [])
if not accounts:
    print("providers.toml must define at least one [[accounts]] entry.", file=sys.stderr)
    sys.exit(1)

account_names = []
env_suffixes = set()
for account in accounts:
    name = str(account.get("name", "")).strip()
    if not name or not all(ch.isalnum() or ch in "_-" for ch in name):
        print(f"Invalid [[accounts]] name '{name}' in providers.toml.", file=sys.stderr)
        sys.exit(1)
    if name in account_names:
        print(f"Duplicate [[accounts]] name '{name}' in providers.toml.", file=sys.stderr)
        sys.exit(1)
    suffix = name.upper().replace("-", "_")
    if suffix in env_suffixes:
        print(f"Account '{name}' collides on env suffix '{suffix}' in providers.toml.", file=sys.stderr)
        sys.exit(1)
    max_dbs = account.get("max_databases", "")
    if max_dbs != "":
        if isinstance(max_dbs, bool) or not isinstance(max_dbs, int) or max_dbs <= 0:
            print(f"Account '{name}' max_databases must be a positive integer.", file=sys.stderr)
            sys.exit(1)
    account_names.append(name)
    env_suffixes.add(suffix)

providers = data.get("providers", [])
manual_providers = data.get("manual_providers", [])
for entry in providers + manual_providers:
    entry_name = str(entry.get("name", "")).strip()
    entry_account = str(entry.get("account", "")).strip()
    if not entry_name:
        print("Every provider entry in providers.toml must define a non-empty name.", file=sys.stderr)
        sys.exit(1)
    if entry_account not in account_names:
        print(f"Provider '{entry_name}' references missing or unknown account '{entry_account}' in providers.toml.", file=sys.stderr)
        sys.exit(1)

for account in accounts:
    name = str(account.get("name", "")).strip()
    owned = [p.get("name") for p in providers if str(p.get("account", "")).strip() == name]
    budget_provider = str(account.get("budget_provider", "")).strip()
    if owned and not budget_provider:
        print(f"Account '{name}' must define budget_provider because it owns [[providers]] entries.", file=sys.stderr)
        sys.exit(1)
    if budget_provider and budget_provider not in owned:
        print(f"Account '{name}' budget_provider '{budget_provider}' must name a [[providers]] entry assigned to account '{name}'.", file=sys.stderr)
        sys.exit(1)
    max_dbs = account.get("max_databases", "")
    worker_url = str(account.get("worker_url", "")).strip()
    print(f"{name}|{max_dbs}|{worker_url}")
EOF
)

TOTAL_ACCOUNTS="${#ALL_ACCOUNT_ROWS[@]}"
if [ "$TOTAL_ACCOUNTS" -eq 0 ]; then
  echo "❌ Error: No accounts configured in ${PROVIDERS_FILE}."
  exit 1
fi

# Preserve original unprefixed credentials for single-account fallback.
BASE_CF_ACCOUNT_ID="${CLOUDFLARE_ACCOUNT_ID:-}"
BASE_CF_API_TOKEN="${CLOUDFLARE_API_TOKEN:-}"

is_target_account() {
  local candidate="$1"
  if [ "${#TARGET_ACCOUNTS[@]}" -eq 0 ]; then
    return 0
  fi
  for target in "${TARGET_ACCOUNTS[@]}"; do
    if [ "$target" = "$candidate" ]; then
      return 0
    fi
  done
  return 1
}

# Validate explicit --account filters up front.
if [ "${#TARGET_ACCOUNTS[@]}" -gt 0 ]; then
  for requested in "${TARGET_ACCOUNTS[@]}"; do
    found=false
    for row in "${ALL_ACCOUNT_ROWS[@]}"; do
      IFS='|' read -r acc_name _ _ <<< "$row"
      if [ "$acc_name" = "$requested" ]; then
        found=true
        break
      fi
    done
    if [ "$found" = false ]; then
      echo "❌ Error: Requested account '${requested}' is not defined in ${PROVIDERS_FILE}."
      exit 1
    fi
  done
fi

echo "🚀 Starting Multi-Account GTFS Worker Deployment..."

DEPLOYED_URLS=()
for ACCOUNT_ROW in "${ALL_ACCOUNT_ROWS[@]}"; do
  IFS='|' read -r ACCOUNT ACCOUNT_MAX_DATABASES ACCOUNT_WORKER_URL <<< "$ACCOUNT_ROW"
  if ! is_target_account "$ACCOUNT"; then
    continue
  fi

  mapfile -t ACCOUNT_PROVIDERS < <(
    python3 - "$PROVIDERS_FILE" "$ACCOUNT" << 'EOF'
import sys, tomllib

with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)

target_account = sys.argv[2]
for provider in data.get("providers", []) + data.get("manual_providers", []):
    name = provider.get("name", "").strip()
    if not name or provider.get("is_active") is False:
        continue
    if provider.get("account", "").strip() == target_account:
        db_id = provider.get("database_id", "").strip()
        print(f"{name}|{db_id}")
EOF
  )

  if [ "${#ACCOUNT_PROVIDERS[@]}" -eq 0 ]; then
    echo "→ Skipping account '${ACCOUNT}': no active providers assigned."
    continue
  fi

  ENV_SUFFIX="$(echo "$ACCOUNT" | tr '[:lower:]' '[:upper:]' | tr '-' '_')"
  ID_VAR="CLOUDFLARE_ACCOUNT_ID_${ENV_SUFFIX}"
  TOKEN_VAR="CLOUDFLARE_API_TOKEN_${ENV_SUFFIX}"

  RESOLVED_ACCOUNT_ID="${!ID_VAR:-}"
  RESOLVED_API_TOKEN="${!TOKEN_VAR:-}"
  if [ -z "$RESOLVED_ACCOUNT_ID" ] && [ "$TOTAL_ACCOUNTS" -eq 1 ]; then
    RESOLVED_ACCOUNT_ID="$BASE_CF_ACCOUNT_ID"
  fi
  if [ -z "$RESOLVED_API_TOKEN" ] && [ "$TOTAL_ACCOUNTS" -eq 1 ]; then
    RESOLVED_API_TOKEN="$BASE_CF_API_TOKEN"
  fi

  if [ -z "$RESOLVED_ACCOUNT_ID" ]; then
    echo "❌ Error: Missing ${ID_VAR} for account '${ACCOUNT}'."
    exit 1
  fi
  if [ -z "$RESOLVED_API_TOKEN" ]; then
    echo "❌ Error: Missing ${TOKEN_VAR} for account '${ACCOUNT}'."
    exit 1
  fi

  EFFECTIVE_MAX_DATABASES="${ACCOUNT_MAX_DATABASES:-${D1_MAX_DATABASES:-}}"

  echo ""
  echo "═══════════════════════════════════════════════════════════════"
  echo "  ☁️  Account '${ACCOUNT}' (${#ACCOUNT_PROVIDERS[@]} active provider(s))"
  echo "═══════════════════════════════════════════════════════════════"

  export CLOUDFLARE_ACCOUNT_ID="$RESOLVED_ACCOUNT_ID"
  export CLOUDFLARE_API_TOKEN="$RESOLVED_API_TOKEN"

  # ── Step 1: Provision Missing Databases for this account ───────────────────
  if [ "$DEPLOY_ONLY" = false ]; then
    for ENTRY in "${ACCOUNT_PROVIDERS[@]}"; do
      IFS='|' read -r PROVIDER DB_ID <<< "$ENTRY"

      if [ -z "$DB_ID" ]; then
        DB_NAME="gtfs-${PROVIDER}-db-$(date -u +%Y%m%d)"
        echo "→ [account ${ACCOUNT}] database_id is empty for provider '${PROVIDER}'. Checking if '${DB_NAME}' exists..."

        if ! wrangler d1 info "$DB_NAME" > .d1_info.tmp 2> /dev/null; then
          echo "→ '${DB_NAME}' info failed. Checking if it already exists in list..."
          wrangler d1 list --json > .d1_list.tmp
          DATABASE_COUNT=$(python3 -c "
import json
with open('.d1_list.tmp', encoding='utf-8') as source:
    payload = json.load(source)
databases = payload.get('result', []) if isinstance(payload, dict) else payload
print(len(databases))
")
          EXISTING_ID=$(python3 -c "
import json
with open('.d1_list.tmp', encoding='utf-8') as source:
    payload = json.load(source)
databases = payload.get('result', []) if isinstance(payload, dict) else payload
for database in databases:
    if database.get('name') == '$DB_NAME':
        print(database.get('uuid', ''))
        break
")

          if [ -z "$EXISTING_ID" ]; then
            if [ "$DATABASE_COUNT" -ge "$EFFECTIVE_MAX_DATABASES" ]; then
              echo "❌ Error: creating '${DB_NAME}' in account '${ACCOUNT}' would exceed the configured D1 database limit (${DATABASE_COUNT}/${EFFECTIVE_MAX_DATABASES})."
              echo "Archive and explicitly delete a retired database recorded in providers.toml before retrying."
              exit 1
            fi
            echo "→ '${DB_NAME}' not found. Creating it now..."
            wrangler d1 create "$DB_NAME" > .d1_info.tmp
          else
            echo "→ '${DB_NAME}' already exists (ID: $EXISTING_ID). Emulating info output..."
            echo "$EXISTING_ID" > .d1_info.tmp
          fi
        else
          echo "→ '${DB_NAME}' info retrieved successfully."
        fi

        DB_ID=$(python3 -c "
import sys, re
with open('.d1_info.tmp', 'r') as f:
    text = f.read()
m = re.search(r'([a-fA-F0-9]{8}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{4}-[a-fA-F0-9]{12})', text)
if m:
    print(m.group(1))
")
        rm -f .d1_info.tmp .d1_list.tmp

        if [ -z "$DB_ID" ]; then
          echo "❌ Error: Could not parse database_id from wrangler output for ${PROVIDER}."
          exit 1
        fi

        echo "→ Found database_id: ${DB_ID}. Updating ${PROVIDERS_FILE}..."

        python3 - "$PROVIDERS_FILE" "$PROVIDER" "$DB_ID" << 'EOF'
import sys, re

providers_file, target_provider, new_db_id = sys.argv[1], sys.argv[2], sys.argv[3]
with open(providers_file, "r", encoding="utf-8") as f:
    content = f.read()

parts = re.split(r"(\[\[(?:manual_)?providers\]\])", content)
new_parts = [parts[0]]

for i in range(1, len(parts), 2):
    header = parts[i]
    block = parts[i + 1] if i + 1 < len(parts) else ""
    name_match = re.search(r'name\s*=\s*"([^"]+)"', block)
    if name_match and name_match.group(1) == target_provider:
        if re.search(r'database_id\s*=\s*"[^"]*"', block):
            block = re.sub(r'database_id\s*=\s*"[^"]*"', f'database_id = "{new_db_id}"', block)
        else:
            block = block.rstrip() + f'\ndatabase_id = "{new_db_id}"\n\n'
    new_parts.append(header)
    new_parts.append(block)

with open(providers_file, "w", encoding="utf-8") as f:
    f.write("".join(new_parts))
EOF
      fi
    done
  fi

  # ── Step 2: Synthesize Ephemeral Per-Account Wrangler Config ───────────────
  TMP_WRANGLER="$(mktemp "$PWD/.wrangler-account-${ACCOUNT}.XXXXXX.toml")"
  TMP_FILES+=("$TMP_WRANGLER")
  bash ./scripts/generate-wrangler.sh --providers "$PROVIDERS_FILE" --account "$ACCOUNT" --output "$TMP_WRANGLER"

  # ── Step 3: Apply D1 Migrations for this Account ───────────────────────────
  if [ "$DEPLOY_ONLY" = false ]; then
    for ENTRY in "${ACCOUNT_PROVIDERS[@]}"; do
      IFS='|' read -r PROVIDER _ <<< "$ENTRY"
      if [ ! -d "migrations/${PROVIDER}" ]; then
        echo "→ Migrations folder 'migrations/${PROVIDER}' not found. Creating empty directory..."
        mkdir -p "migrations/${PROVIDER}"
        echo "  Please add your specific migrations to this folder before deploying."
      fi

      # Convert provider name to uppercase and replace dashes with underscores
      BINDING_NAME="DB_$(echo "$PROVIDER" | tr '[:lower:]' '[:upper:]' | tr '-' '_')"

      echo "→ [account ${ACCOUNT}] Applying D1 migrations for '${PROVIDER}' (Binding: ${BINDING_NAME})..."
      CI=true wrangler d1 migrations apply "${BINDING_NAME}" --remote --config "${TMP_WRANGLER}"
      echo ""
    done
  fi

  # ── Step 4: Deploy Account Worker ──────────────────────────────────────────
  echo "→ [account ${ACCOUNT}] Deploying worker using ephemeral config..."
  wrangler deploy --config "${TMP_WRANGLER}"
  rm -f "${TMP_WRANGLER}"
  if [ -n "$ACCOUNT_WORKER_URL" ]; then
    DEPLOYED_URLS+=("${ACCOUNT}: ${ACCOUNT_WORKER_URL}")
  fi
done

if [ "$DEPLOY_ONLY" = false ]; then
  echo ""
  echo "→ Regenerating unified local wrangler.toml from providers.toml..."
  bash ./scripts/generate-wrangler.sh
fi

echo ""
echo "═══════════════════════════════════════════════════════════════"
echo "  ✅ Multi-Account Deployment Complete!"
echo "═══════════════════════════════════════════════════════════════"
echo ""
echo "Useful commands:"
echo "  Logs:    wrangler tail"
if [ "${#DEPLOYED_URLS[@]}" -gt 0 ]; then
  for URL_ENTRY in "${DEPLOYED_URLS[@]}"; do
    echo "  Status (account ${URL_ENTRY}): curl ${URL_ENTRY#*: }/<provider>/status"
  done
else
  echo "  Status:  curl https://my-gtfs-worker.<your-subdomain>.workers.dev/<provider>/status"
fi
