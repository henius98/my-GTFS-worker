#!/bin/bash
# seed-remote-d1.sh — Run the importer locally with unlimited write/row caps into
# local Wrangler D1 and verify every active provider completed.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

PROVIDERS_FILE="providers.toml"
WRANGLER_CONFIG="wrangler.toml"
UNLIMITED_CAP="1000000000000"

# ── Pre-flight Checks ────────────────────────────────────────────────────────
if [ ! -f "$PROVIDERS_FILE" ]; then
  echo "Error: $PROVIDERS_FILE not found in $REPO_ROOT."
  exit 1
fi

for cmd in cargo node npx python3; do
  if ! command -v "$cmd" > /dev/null 2>&1; then
    echo "Error: '$cmd' is required but not installed."
    exit 1
  fi
done

if [ -f ".env" ]; then
  set -a
  # shellcheck source=/dev/null
  source .env
  set +a
fi

if [ ! -f "$WRANGLER_CONFIG" ]; then
  echo "→ $WRANGLER_CONFIG not found. Generating from $PROVIDERS_FILE..."
  bash ./scripts/generate-wrangler.sh
fi

mapfile -t ACTIVE_PROVIDERS < <(
  python3 - "$PROVIDERS_FILE" << 'EOF'
import sys, tomllib

with open(sys.argv[1], "rb") as f:
    data = tomllib.load(f)

for provider in data.get("providers", []):
    name = provider.get("name", "").strip()
    is_active = provider.get("is_active", False)
    db_id = provider.get("database_id", "").strip()
    if name and is_active and db_id:
        binding = f"DB_{name.upper().replace('-', '_')}"
        print(f"{name}\t{binding}")
EOF
)

if [ "${#ACTIVE_PROVIDERS[@]}" -eq 0 ]; then
  echo "Error: No active providers with a database_id found in $PROVIDERS_FILE."
  exit 1
fi

# ── Step 1: Run Importer Locally (Unlimited Caps, No Soft Timeout) ───────────
echo "→ Running importer against local D1 (unlimited D1_DAILY_WRITE_LIMIT & MAX_ROWS_PER_WORKFLOW)..."
WORKFLOW_MAX_DURATION_SECS="" \
  node scripts/local-d1-importer.mjs \
    --config "$WRANGLER_CONFIG" \
    --providers "$PROVIDERS_FILE" \
    --reset \
    --release \
    --daily-write-limit "$UNLIMITED_CAP" \
    --max-rows "$UNLIMITED_CAP"

# ── Step 2: Verify Every Active Provider Completed Locally ───────────────────
echo ""
echo "→ Verifying all ${#ACTIVE_PROVIDERS[@]} active provider(s) completed locally..."

VERIFY_SQL='SELECT
  (SELECT COUNT(*) FROM "0_import_progress") AS total_files,
  (SELECT COUNT(*) FROM "0_import_progress" WHERE Status != 0) AS incomplete_files,
  (SELECT COUNT(*) FROM sqlite_schema WHERE type = '\''table'\'' AND name LIKE '\''%__staging'\'') AS staging_tables;
SELECT name FROM sqlite_schema
WHERE type = '\''table'\''
  AND name NOT LIKE '\''sqlite_%'\''
  AND name NOT LIKE '\''_cf_%'\''
  AND name NOT IN ('\''d1_migrations'\'', '\''0_daily_import_budget'\'')
ORDER BY name;'

INCOMPLETE=0
for ENTRY in "${ACTIVE_PROVIDERS[@]}"; do
  IFS=$'\t' read -r PROVIDER BINDING <<< "$ENTRY"

  if ! RESULT_JSON="$(npx wrangler d1 execute "$BINDING" --local --config "$WRANGLER_CONFIG" --json --command "$VERIFY_SQL")"; then
    echo "Error: Failed to inspect local D1 database for ${PROVIDER} (${BINDING})."
    INCOMPLETE=1
    continue
  fi

  if ! python3 -c '
import json, sys

provider, binding = sys.argv[1], sys.argv[2]
payload = json.load(sys.stdin)

status = payload[0]["results"][0]
total_files = int(status["total_files"])
incomplete_files = int(status["incomplete_files"])
staging_tables = int(status["staging_tables"])
tables = [row["name"] for row in payload[1]["results"]]

if total_files == 0 or incomplete_files > 0 or staging_tables > 0:
    print(
        f"Error: Local import incomplete for {provider} ({binding}): "
        f"total_files={total_files}, incomplete_files={incomplete_files}, staging_tables={staging_tables}",
        file=sys.stderr,
    )
    sys.exit(1)

if not tables:
    print(f"Error: No seeded tables found for {provider} ({binding}).", file=sys.stderr)
    sys.exit(1)

print(f"  ✓ {provider} ({binding}): {total_files} file(s) completed, {len(tables)} table(s) ready")
' "$PROVIDER" "$BINDING" <<< "$RESULT_JSON"
  then
    INCOMPLETE=1
  fi
done

if [ "$INCOMPLETE" -ne 0 ]; then
  echo "Error: One or more providers did not complete local import."
  exit 1
fi

echo ""
echo "✅ Local D1 seed completed for all ${#ACTIVE_PROVIDERS[@]} active provider(s)."
