#!/usr/bin/env python3
"""Generate Bruno status and original GTFS requests from providers.toml (Python 3.11+)."""

from pathlib import Path
import re
import tomllib


ROOT = Path(__file__).resolve().parents[1]
STATUS_OUTPUT = ROOT / "bruno" / "Status"
ORIGINAL_OUTPUT = ROOT / "bruno" / "Original GTFS"
SCHEDULE_OUTPUT = ROOT / "bruno" / "Schedule"
MARKER = "Generated from providers.toml by scripts/generate-bruno.py."

def make_unzip_post_response_script(provider_name: str) -> str:
  return f"""script:post-response {{
  if (typeof res.getDataBuffer !== 'function') {{
    console.log(" Enable Bruno Developer Mode (click the shield icon at top-right -> Developer Mode) to unzip binary GTFS archives.");
    return;
  }}

  const zlib = require('zlib');
  const fs = require('fs');
  const path = require('path');

  const raw = res.getDataBuffer();
  const buf = Buffer.isBuffer(raw) ? raw : Buffer.from(raw);
  if (!buf || buf.length < 30 || buf.readUInt32LE(0) !== 0x04034b50) {{
    console.log("No valid ZIP archive received (status: " + res.status + ")");
    return;
  }}

  let eocdOffset = -1;
  for (let i = buf.length - 22; i >= 0; i--) {{
    if (buf.readUInt32LE(i) === 0x06054b50) {{
      eocdOffset = i;
      break;
    }}
  }}

  if (eocdOffset === -1) {{
    console.log("Invalid ZIP archive: End of Central Directory not found");
    return;
  }}

  const outDir = path.join(bru.cwd(), 'Original GTFS', 'extracted', '{provider_name}');
  fs.mkdirSync(outDir, {{ recursive: true }});

  const cdOffset = buf.readUInt32LE(eocdOffset + 16);
  const totalEntries = buf.readUInt16LE(eocdOffset + 10);
  let offset = cdOffset;
  let extractedCount = 0;

  for (let i = 0; i < totalEntries && offset + 46 <= buf.length; i++) {{
    if (buf.readUInt32LE(offset) !== 0x02014b50) break;
    const method = buf.readUInt16LE(offset + 10);
    const compSize = buf.readUInt32LE(offset + 20);
    const nameLen = buf.readUInt16LE(offset + 28);
    const extraLen = buf.readUInt16LE(offset + 30);
    const commentLen = buf.readUInt16LE(offset + 32);
    const localOffset = buf.readUInt32LE(offset + 42);
    const name = buf.toString('utf8', offset + 46, offset + 46 + nameLen);

    if (localOffset + 30 <= buf.length && buf.readUInt32LE(localOffset) === 0x04034b50) {{
      const localNameLen = buf.readUInt16LE(localOffset + 26);
      const localExtraLen = buf.readUInt16LE(localOffset + 28);
      const dataStart = localOffset + 30 + localNameLen + localExtraLen;
      const compData = buf.subarray(dataStart, dataStart + compSize);
      if ((name.endsWith('.txt') || name.endsWith('.csv')) && !name.startsWith('__MACOSX')) {{
        let content;
        if (method === 0) {{
          content = compData;
        }} else if (method === 8) {{
          content = zlib.inflateRawSync(compData);
        }}
        if (content !== undefined) {{
          const safeName = path.basename(name).replace(/\\.txt$/i, '.csv');
          fs.writeFileSync(path.join(outDir, safeName), content);
          extractedCount++;
        }}
      }}
    }}
    offset += 46 + nameLen + extraLen + commentLen;
  }}

  console.log("Extracted " + extractedCount + " files to " + outDir);
}}
"""


def account_base_url_var(account_name: str, multi_account: bool) -> str:
  if not multi_account or not account_name:
    return "baseUrl"
  suffix = account_name.replace("-", "_")
  return f"baseUrl_{suffix}"


def _extract_preserved_env_lines(env_path: Path) -> list[str]:
  if not env_path.exists():
    return []
  preserved: list[str] = []
  in_vars = False
  for line in env_path.read_text(encoding="utf-8").splitlines():
    stripped = line.strip()
    if stripped == "vars {":
      in_vars = True
      continue
    if in_vars and stripped == "}":
      in_vars = False
      continue
    if in_vars and stripped and not re.match(r"^baseUrl(?:_[A-Za-z0-9_]+)?\s*:", stripped):
      preserved.append(line)
  return preserved


def sync_bruno_environments(accounts: list[dict]) -> None:
  env_dir = ROOT / "bruno" / "environments"
  env_dir.mkdir(parents=True, exist_ok=True)
  multi_account = len(accounts) > 1

  local_path = env_dir / "Local.bru"
  local_lines = ["vars {", "  baseUrl: http://localhost:8787"]
  if multi_account:
    for account in accounts:
      var_name = account_base_url_var(account["name"], True)
      local_lines.append(f"  {var_name}: http://localhost:8787")
  local_lines.extend(_extract_preserved_env_lines(local_path))
  local_lines.append("}")
  local_path.write_text("\n".join(local_lines) + "\n", encoding="utf-8")

  prod_path = env_dir / "Production.bru"
  primary_url = next((a.get("worker_url", "").strip() for a in accounts if a.get("worker_url", "").strip()), "https://my-gtfs-worker.henius98.workers.dev")
  prod_lines = ["vars {", f"  baseUrl: {primary_url}"]
  if multi_account:
    for account in accounts:
      name = account["name"]
      var_name = account_base_url_var(name, True)
      url = account.get("worker_url", "").strip() or f"https://my-gtfs-worker.<account-{name}-subdomain>.workers.dev"
      prod_lines.append(f"  {var_name}: {url}")
  prod_lines.extend(_extract_preserved_env_lines(prod_path))
  prod_lines.append("}")
  prod_path.write_text("\n".join(prod_lines) + "\n", encoding="utf-8")


def sync_provider_scoped_bruno_folders(provider_accounts: dict[str, str], multi_account: bool) -> None:
  url_pattern = re.compile(r"^(\s*url:\s*)\{\{baseUrl(?:_[A-Za-z0-9_]+)?\}\}/([^/\s]+)(/.*)?$", re.MULTILINE)
  for folder_name in ("Busyness", "Route Adjustments"):
    folder = ROOT / "bruno" / folder_name
    if not folder.is_dir():
      continue
    for bru_file in sorted(folder.glob("*.bru")):
      if bru_file.name == "folder.bru":
        continue
      content = bru_file.read_text(encoding="utf-8")
      def _replace(match: re.Match[str]) -> str:
        prefix, provider, rest = match.group(1), match.group(2), match.group(3) or ""
        account = provider_accounts.get(provider)
        if not account:
          return match.group(0)
        var_name = account_base_url_var(account, multi_account)
        return f"{prefix}{{{{{var_name}}}}}/{provider}{rest}"
      updated = url_pattern.sub(_replace, content)
      if updated != content:
        bru_file.write_text(updated, encoding="utf-8")


def main():
  with (ROOT / "providers.toml").open("rb") as source:
    config = tomllib.load(source)
  accounts = config.get("accounts", [])
  if not accounts:
    raise ValueError("providers.toml must define at least one [[accounts]] entry")
  account_names = {str(a.get("name", "")).strip() for a in accounts if str(a.get("name", "")).strip()}
  if len(account_names) != len(accounts):
    raise ValueError("Every [[accounts]] entry in providers.toml must define a unique non-empty name")
  multi_account = len(accounts) > 1
  sync_bruno_environments(accounts)
  providers = config.get("providers", [])
  manual_providers = config.get("manual_providers", [])
  provider_accounts: dict[str, str] = {}
  for entry in providers + manual_providers:
    entry_name = str(entry.get("name", "")).strip()
    entry_account = str(entry.get("account", "")).strip()
    if not entry_name:
      raise ValueError("Every provider entry in providers.toml must define a non-empty name")
    if entry_account not in account_names:
      raise ValueError(f"Provider '{entry_name}' references missing or unknown account '{entry_account}' in providers.toml")
    provider_accounts[entry_name] = entry_account
  sync_provider_scoped_bruno_folders(provider_accounts, multi_account)

  STATUS_OUTPUT.mkdir(parents=True, exist_ok=True)
  ORIGINAL_OUTPUT.mkdir(parents=True, exist_ok=True)
  SCHEDULE_OUTPUT.mkdir(parents=True, exist_ok=True)

  status_folder = STATUS_OUTPUT / "folder.bru"
  if not status_folder.exists():
    status_folder.write_text("meta {\n  name: Status\n}\n", encoding="utf-8")

  original_folder = ORIGINAL_OUTPUT / "folder.bru"
  if not original_folder.exists():
    original_folder.write_text("meta {\n  name: Original GTFS\n}\n", encoding="utf-8")

  schedule_folder = SCHEDULE_OUTPUT / "folder.bru"
  if not schedule_folder.exists():
    schedule_folder.write_text("meta {\n  name: Schedule\n}\n", encoding="utf-8")

  generated_status = set()
  generated_original = set()
  generated_schedule = set()

  all_providers = [(provider, False) for provider in providers] + [(provider, True) for provider in manual_providers]

  for provider, is_manual in all_providers:
    name = provider.get("name")
    if not name or provider.get("is_active") is False:
      continue
    account = str(provider.get("account", "")).strip()
    base_url_var = account_base_url_var(account, multi_account)

    # Status request
    status_request = STATUS_OUTPUT / f"{name}.bru"
    generated_status.add(status_request)
    status_request.write_text(
      f"""meta {{
  name: {name} status
  type: http
  seq: {len(generated_status)}
}}

get {{
  url: {{{{{base_url_var}}}}}/{name}/status
  body: none
  auth: none
}}

headers {{
  Accept: application/json
}}

docs {{
  {MARKER}
  Regenerate with: python3 scripts/generate-bruno.py
  Returns an array of import progress records; an empty array is valid.
  Fields: FileName, CRC, LastProcessedLine, LastProcessedByte, Status (0=COMPLETED, 1=IN_PROGRESS, 2=STAGED), UpdatedAt.
  Successful responses are edge-cached for WORKER_API_CACHE_TTL_SECONDS.
  Errors: 404 for an unbound provider; 429 on D1 row read limit; 500 for a database or response decoding error.
}}
""",
      encoding="utf-8",
    )

    # Manual schedule upload request
    if is_manual:
      schedule_request = SCHEDULE_OUTPUT / f"{name}.bru"
      generated_schedule.add(schedule_request)
      schedule_request.write_text(
        f"""meta {{
  name: {name} schedule
  type: http
  seq: {len(generated_schedule)}
}}

put {{
  url: {{{{{base_url_var}}}}}/{name}/schedule
  body: json
  auth: none
}}

headers {{
  Content-Type: application/json
  X-Admin-Key: {{{{adminKey}}}}
}}

body:json {{
  {{
    "operator": {{
      "id": "central-pahang-omnibus",
      "name": "Central Pahang Omnibus",
      "notes": "Stage & intercity bus services between Bentong and Pekeliling"
    }},
    "effective_date": "2026-08-15",
    "currency": "MYR",
    "stops": [
      {{ "id": "bentong", "name": "Bentong", "lat": 3.522, "lon": 101.908, "terminal_name": "Bentong Bus Terminal" }},
      {{ "id": "pekeliling", "name": "Pekeliling", "lat": 3.172, "lon": 101.698, "terminal_name": "Pekeliling Bus Terminal" }}
    ],
    "routes": [
      {{
        "id": "bentong-pekeliling",
        "name": "Bentong -> Pekeliling",
        "duration_mins": 75,
        "fare": 10.0,
        "stops": [
          {{ "stop_id": "bentong", "offset_mins": 0, "fare_from_origin": 0.0 }},
          {{ "stop_id": "pekeliling", "offset_mins": 75, "fare_from_origin": 10.0 }}
        ],
        "departures": ["6.00AM", "7.00AM", "8.00AM", "9.10AM", "10.10AM", "11.10AM", "1.00PM", "2.00PM", "3.00PM", "4.10PM", "5.10PM", "6.10PM"]
      }},
      {{
        "id": "pekeliling-bentong",
        "name": "Pekeliling -> Bentong",
        "duration_mins": 75,
        "fare": 10.0,
        "stops": ["pekeliling", "bentong"],
        "departures": ["7.30AM", "8.30AM", "9.30AM", "10.40AM", "11.40AM", "12.40PM", "2.30PM", "3.30PM", "4.30PM", "5.40PM", "6.40PM", "7.30PM"]
      }}
    ]
  }}
}}

docs {{
  {MARKER}
  Regenerate with: python3 scripts/generate-bruno.py
  Atomically replaces one operator's timetable in D1 while preserving other operators and shared stops.
  Requires WORKER_ADMIN_KEY via Authorization: Bearer or X-Admin-Key.
}}
""",
        encoding="utf-8",
      )

    # Original GTFS request
    static_provider = provider.get("static_provider")
    if static_provider and not is_manual:
      if "?" in static_provider:
        endpoint, query_str = static_provider.split("?", 1)
        query_params = dict(param.split("=", 1) for param in query_str.split("&") if "=" in param)
      else:
        endpoint = static_provider
        query_params = {}

      if query_params:
        params_lines = "\n".join(f"  {k}: {v}" for k, v in query_params.items())
        query_section = f"\nparams:query {{\n{params_lines}\n}}\n"
      else:
        query_section = ""

      original_request = ORIGINAL_OUTPUT / f"{name}.bru"
      generated_original.add(original_request)
      original_request.write_text(
        f"""meta {{
  name: {name} original GTFS
  type: http
  seq: {len(generated_original)}
}}

get {{
  url: {{{{staticBaseUrl}}}}/{endpoint}
  body: none
  auth: none
}}
{query_section}
headers {{
  ~If-None-Match: 
}}

{make_unzip_post_response_script(name)}
docs {{
  {MARKER}
  Regenerate with: python3 scripts/generate-bruno.py
  Downloads the original GTFS static ZIP archive from data.gov.my.
  Requires Bruno Developer Mode (click the shield icon at top-right -> Developer Mode).
  The post-response script extracts all .csv files to bruno/Original GTFS/extracted/{name}/.
  Set optional If-None-Match header with an ETag to check for feed updates (returns 304 if unchanged).
}}
""",
        encoding="utf-8",
      )

  for request in STATUS_OUTPUT.glob("*.bru"):
    if request.name == "folder.bru":
      continue
    if request not in generated_status and MARKER in request.read_text(encoding="utf-8"):
      request.unlink()
  print(f"Generated {len(generated_status)} Bruno status requests in {STATUS_OUTPUT}")

  for request in ORIGINAL_OUTPUT.glob("*.bru"):
    if request.name == "folder.bru":
      continue
    if request not in generated_original and MARKER in request.read_text(encoding="utf-8"):
      request.unlink()
  print(f"Generated {len(generated_original)} Bruno original GTFS requests in {ORIGINAL_OUTPUT}")

  for request in SCHEDULE_OUTPUT.glob("*.bru"):
    if request.name == "folder.bru":
      continue
    if request not in generated_schedule and MARKER in request.read_text(encoding="utf-8"):
      request.unlink()
  print(f"Generated {len(generated_schedule)} Bruno schedule requests in {SCHEDULE_OUTPUT}")


if __name__ == "__main__":
  main()
