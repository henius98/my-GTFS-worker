#!/usr/bin/env python3
"""Generate openapi.yaml for the Cloudflare Worker from repo sources of truth (Python 3.11+)."""

from pathlib import Path
import re
import sys
import tomllib
from typing import Any

sys.path.insert(0, str(Path(__file__).resolve().parent))
from providers_config import load_and_validate_providers


ROOT = Path(__file__).resolve().parents[1]
OUTPUT_PATH = ROOT / "openapi.yaml"

YAML_RESERVED = {
  "true",
  "false",
  "null",
  "~",
  "yes",
  "no",
  "on",
  "off",
  "y",
  "n",
}
YAML_NUMBER_RE = re.compile(r"^[+-]?(?:0|[1-9]\d*)(?:\.\d+)?(?:[eE][+-]?\d+)?$|^0x[0-9a-fA-F]+$|^0o[0-7]+$|^[+-]?\.(?:inf|Inf|INF)$|^\.(?:nan|NaN|NAN)$")
YAML_DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}(?:[Tt\s].*)?$")
YAML_PLAIN_SAFE_RE = re.compile(r"^[A-Za-z0-9_./+@-][A-Za-z0-9_./+@ -]*$")


def strip_sql_comments(sql: str) -> str:
  """Remove SQL -- and /* */ comments while preserving single-quoted string literals."""
  out: list[str] = []
  in_string = False
  i = 0
  n = len(sql)
  while i < n:
    ch = sql[i]
    if ch == "'":
      if not in_string:
        in_string = True
        out.append(ch)
        i += 1
      elif i + 1 < n and sql[i + 1] == "'":
        out.append("''")
        i += 2
      else:
        in_string = False
        out.append(ch)
        i += 1
    elif not in_string and ch == "-" and i + 1 < n and sql[i + 1] == "-":
      i += 2
      while i < n and sql[i] != "\n":
        i += 1
    elif not in_string and ch == "/" and i + 1 < n and sql[i + 1] == "*":
      i += 2
      while i + 1 < n and not (sql[i] == "*" and sql[i + 1] == "/"):
        i += 1
      i = min(i + 2, n)
      out.append(" ")
    else:
      out.append(ch)
      i += 1
  return "".join(out)


def parse_schema_tables(schema_path: Path) -> list[str]:
  """Extract CREATE TABLE names from a provider's 0_gtfs_schema.sql (matching scripts/schema_parser.rs)."""
  clean_sql = strip_sql_comments(schema_path.read_text(encoding="utf-8"))
  pattern = re.compile(
    r"\bCREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:\"([^\"]+)\"|`([^`]+)`|'([^']+)'|\[([^\]]+)\]|([^\s(,;]+))\s*\(",
    re.IGNORECASE,
  )
  tables: list[str] = []
  seen: set[str] = set()
  for match in pattern.finditer(clean_sql):
    name = next(group for group in match.groups() if group is not None).lower()
    if name and name not in seen:
      seen.add(name)
      tables.append(name)
  return sorted(tables)


def load_provider_lists() -> tuple[list[str], list[str], list[str], list[dict[str, str]], dict[str, str]]:
  data = load_and_validate_providers(ROOT / "providers.toml")
  accounts: list[dict[str, str]] = [
    {"name": str(entry.get("name", "")).strip(), "worker_url": str(entry.get("worker_url", "")).strip()}
    for entry in data.get("accounts", [])
  ]
  active: list[str] = []
  manual: list[str] = []
  map_departure_times: list[str] = []
  provider_accounts: dict[str, str] = {}
  for is_manual, entries in ((False, data.get("providers", [])), (True, data.get("manual_providers", []))):
    for entry in entries:
      name = str(entry.get("name", "")).strip()
      account = str(entry.get("account", "")).strip()
      if entry.get("is_active") is False:
        continue
      active.append(name)
      provider_accounts[name] = account
      if is_manual:
        manual.append(name)
      if entry.get("map_departure_times") is True:
        map_departure_times.append(name)
  return active, manual, map_departure_times, accounts, provider_accounts


def load_workspace_version() -> str:
  with (ROOT / "Cargo.toml").open("rb") as f:
    data = tomllib.load(f)
  return str(data.get("workspace", {}).get("package", {}).get("version", "0.1.0"))


def load_worker_vars() -> dict[str, str]:
  defaults = {
    "WORKER_SQL_MAX_ROWS": "1000",
    "WORKER_API_CACHE_TTL_SECONDS": "60",
    "WORKER_MAP_MAX_ROUTES": "20",
    "WORKER_MAP_CACHE_EXPIRE_TIME": "05:00",
    "WORKER_DEFAULT_TIMEZONE": "Asia/Kuala_Lumpur",
    "WORKER_SCHEDULE_MAX_BYTES": "1048576",
    "WORKER_SCHEDULE_MAX_ROWS": "5000",
    "WORKER_FARES_MAX_BYTES": "1048576",
    "WORKER_FARES_MAX_ROWS": "10000",
  }
  wrangler_path = ROOT / "wrangler.toml"
  if wrangler_path.exists():
    with wrangler_path.open("rb") as f:
      wrangler = tomllib.load(f)
    for key, value in wrangler.get("vars", {}).items():
      defaults[key] = str(value)
  return defaults


def load_bruno_base_url(env_file: Path, fallback: str) -> str:
  if not env_file.exists():
    return fallback
  match = re.search(r"^\s*baseUrl:\s*(\S+)\s*$", env_file.read_text(encoding="utf-8"), re.MULTILINE)
  return match.group(1) if match else fallback


def load_provider_tables(providers: list[str]) -> dict[str, list[str]]:
  mapping: dict[str, list[str]] = {}
  for provider in providers:
    schema_path = ROOT / "migrations" / provider / "0_gtfs_schema.sql"
    if schema_path.exists():
      mapping[provider] = parse_schema_tables(schema_path)
  return mapping


def build_openapi_spec() -> dict[str, Any]:
  version = load_workspace_version()
  providers, manual_providers, map_departure_times_providers, accounts, provider_accounts = load_provider_lists()
  departure_times_providers_text = ", ".join(f"`{provider}`" for provider in map_departure_times_providers)
  provider_tables = load_provider_tables(providers)
  busyness_providers = [provider for provider, tables in provider_tables.items() if "station_busyness" in tables or "segment_busyness" in tables]
  route_adjustment_providers = [provider for provider, tables in provider_tables.items() if "route_time_adjustments" in tables]
  custom_fares_providers = [provider for provider, tables in provider_tables.items() if "custom_fares" in tables]
  all_tables = sorted({table for tables in provider_tables.values() for table in tables})
  worker_vars = load_worker_vars()

  sql_max_rows = int(worker_vars["WORKER_SQL_MAX_ROWS"])
  api_cache_ttl = int(worker_vars["WORKER_API_CACHE_TTL_SECONDS"])
  map_max_routes = int(worker_vars["WORKER_MAP_MAX_ROUTES"])
  map_cache_expire_time = worker_vars["WORKER_MAP_CACHE_EXPIRE_TIME"]
  default_timezone = worker_vars["WORKER_DEFAULT_TIMEZONE"]
  schedule_max_bytes = int(worker_vars["WORKER_SCHEDULE_MAX_BYTES"])
  schedule_max_rows = int(worker_vars["WORKER_SCHEDULE_MAX_ROWS"])
  fares_max_bytes = int(worker_vars["WORKER_FARES_MAX_BYTES"])
  fares_max_rows = int(worker_vars["WORKER_FARES_MAX_ROWS"])

  fallback_prod_url = load_bruno_base_url(
    ROOT / "bruno" / "environments" / "Production.bru",
    "https://my-gtfs-worker.henius98.workers.dev",
  )
  local_url = load_bruno_base_url(
    ROOT / "bruno" / "environments" / "Local.bru",
    "http://localhost:8787",
  )

  servers: list[dict[str, str]] = []
  seen_urls: set[str] = set()
  for account in accounts:
    account_name = account["name"]
    account_providers = [p for p in providers if provider_accounts.get(p) == account_name]
    if len(accounts) == 1:
      url = account["worker_url"] or fallback_prod_url
    else:
      url = account["worker_url"] or f"https://my-gtfs-worker.<account-{account_name}-subdomain>.workers.dev"
    if not url or url in seen_urls:
      continue
    seen_urls.add(url)
    if len(accounts) == 1:
      desc = "Production Cloudflare Worker"
    elif account_providers:
      desc = f"Production Cloudflare Worker (Account {account_name}: {', '.join(account_providers)})"
    else:
      desc = f"Production Cloudflare Worker (Account {account_name})"
    servers.append({"url": url, "description": desc})
  if not servers:
    servers.append({"url": fallback_prod_url, "description": "Production Cloudflare Worker"})
  servers.append({"url": local_url, "description": "Local Wrangler dev server"})

  account_routing_notes = ""
  if len(accounts) > 1:
    lines = []
    for account in accounts:
      account_name = account["name"]
      account_providers = [p for p in providers if provider_accounts.get(p) == account_name]
      if not account_providers:
        continue
      url_note = f" (`{account['worker_url']}`)" if account["worker_url"] else ""
      lines.append(f"- Account `{account_name}`{url_note}: {', '.join(f'`{p}`' for p in account_providers)}")
    if lines:
      account_routing_notes = "\n\n**Multi-account deployment**:\n" + "\n".join(lines)

  table_availability_lines = "\n".join(
    f"- `{provider}`: {', '.join(f'`{t}`' for t in tables)}"
    for provider, tables in provider_tables.items()
  )
  table_description = (
    "Table compiled into the provider's D1 schema (matched case-insensitively).\n"
    "Available tables per provider:\n"
    f"{table_availability_lines}"
  )

  cors_header_ref = {"$ref": "#/components/headers/CorsAllowOrigin"}
  allow_header_ref = {"$ref": "#/components/headers/Allow"}
  cache_control_ref = {"$ref": "#/components/headers/CacheControl"}

  return {
    "openapi": "3.1.0",
    "info": {
      "title": "my-GTFS-worker API",
      "version": version,
      "summary": "Unified Cloudflare Worker API for Malaysian GTFS static transit datasets.",
      "description": (
        "Serves per-provider GTFS static datasets stored in isolated Cloudflare D1 databases.\n\n"
        "**CORS**: Every response includes `Access-Control-Allow-Origin` from `WORKER_CORS_ALLOW_ORIGIN`. "
        "`OPTIONS` preflight requests return `204 No Content` with `Access-Control-Allow-Methods: GET, POST, PUT, OPTIONS` "
        "and `Access-Control-Allow-Headers: Content-Type, Authorization, X-Admin-Key`.\n\n"
        "**Rate limits**: Exceeding the Cloudflare D1 daily row read limit returns `429 Too Many Requests` "
        "with a JSON `ErrorResponse` body."
        f"{account_routing_notes}"
      ),
    },
    "servers": servers,
    "tags": [
      {"name": "Health", "description": "Worker liveness endpoint."},
      {"name": "Status", "description": "GTFS import progress per provider."},
      {"name": "Data", "description": "Paginated, filterable GTFS table queries."},
      {"name": "SQL", "description": "Admin-protected read-only SQL queries."},
      {"name": "Schedule", "description": "Admin-protected manual timetable uploads."},
      {"name": "Map", "description": "GeoJSON transit network routes and stops."},
      {"name": "Fares", "description": "Normalized transit fare lookups and admin custom fare uploads."},
      {"name": "Route Adjustments", "description": "Customizable per-route stop-time adjustments."},
      {"name": "Busyness", "description": "Pre-aggregated daily station ridership and busyness profiles."},
    ],
    "paths": {
      "/": {
        "get": {
          "tags": ["Health"],
          "operationId": "getHealth",
          "summary": "Worker liveness check",
          "description": "Returns plain text confirming that the Worker is running. Does not query D1.",
          "responses": {
            "200": {
              "description": "Worker is running.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Worker is running. Use /<provider>/status to check GTFS import progress.",
                }
              },
            },
            "500": {"$ref": "#/components/responses/InternalServerError"},
          },
        }
      },
      "/{provider}/status": {
        "parameters": [{"$ref": "#/components/parameters/Provider"}],
        "get": {
          "tags": ["Status"],
          "operationId": "getProviderStatus",
          "summary": "Get GTFS import progress for a provider",
          "description": (
            "Returns all rows from `0_import_progress` for the provider. "
            f"Canonicalizes cache keys and edge-caches successful responses for `WORKER_API_CACHE_TTL_SECONDS` (currently `{api_cache_ttl}`s)."
          ),
          "responses": {
            "200": {
              "description": "Import progress records (may be an empty array).",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {
                    "type": "array",
                    "items": {"$ref": "#/components/schemas/ImportProgress"},
                  }
                }
              },
            },
            "404": {"$ref": "#/components/responses/ProviderNotFound"},
            "405": {"$ref": "#/components/responses/MethodNotAllowedText"},
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
          },
        },
      },
      "/{provider}/data/{table}": {
        "parameters": [
          {"$ref": "#/components/parameters/Provider"},
          {"$ref": "#/components/parameters/Table"},
        ],
        "get": {
          "tags": ["Data"],
          "operationId": "listTableRows",
          "summary": "Query rows from a provider table",
          "description": (
            "Returns paginated rows for any table compiled into the provider's D1 schema. "
            "Duplicate query parameter keys return `400`. Column names are resolved case-insensitively.\n\n"
            f"Responses set `Cache-Control: public, max-age={api_cache_ttl}` (from `WORKER_API_CACHE_TTL_SECONDS`)."
          ),
          "parameters": [
            {
              "name": "limit",
              "in": "query",
              "required": False,
              "description": f"Maximum rows to return. Values above `WORKER_SQL_MAX_ROWS` ({sql_max_rows}) are clamped to {sql_max_rows}.",
              "schema": {
                "type": "integer",
                "minimum": 0,
                "default": sql_max_rows,
              },
              "example": 10,
            },
            {
              "name": "offset",
              "in": "query",
              "required": False,
              "description": "Number of rows to skip before returning results.",
              "schema": {
                "type": "integer",
                "minimum": 0,
                "default": 0,
              },
              "example": 0,
            },
            {
              "name": "include",
              "in": "query",
              "required": False,
              "description": "Comma-separated list of columns to return. Mutually exclusive with `exclude`; must not be empty.",
              "schema": {"type": "string", "minLength": 1},
              "example": "stop_id,stop_name",
            },
            {
              "name": "exclude",
              "in": "query",
              "required": False,
              "description": "Comma-separated list of columns to omit. Mutually exclusive with `include`; cannot exclude all columns.",
              "schema": {"type": "string", "minLength": 1},
              "example": "stop_lat,stop_lon",
            },
            {
              "name": "filter",
              "in": "query",
              "required": False,
              "description": "Exact case-sensitive match (`=`). Comma-separated `val@col` items; escape literal commas in values with `\\,`.",
              "schema": {"type": "string"},
              "example": "KJ10@stop_id",
            },
            {
              "name": "ifilter",
              "in": "query",
              "required": False,
              "description": "Exact case-insensitive match (`COLLATE NOCASE =`). Comma-separated `val@col` items; escape literal commas with `\\,`.",
              "schema": {"type": "string"},
              "example": "kj10@stop_id",
            },
            {
              "name": "contains",
              "in": "query",
              "required": False,
              "description": "Case-sensitive substring match (`INSTR(col, val) > 0`). Comma-separated `val@col` items; escape literal commas with `\\,`.",
              "schema": {"type": "string"},
              "example": "KJ@stop_id",
            },
            {
              "name": "icontains",
              "in": "query",
              "required": False,
              "description": "Case-insensitive substring match (`LIKE '%val%'`). Comma-separated `val@col` items; escape literal commas with `\\,`.",
              "schema": {"type": "string"},
              "example": "sentral@stop_name",
            },
            {
              "name": "range",
              "in": "query",
              "required": False,
              "description": (
                "Inclusive range filter (`>=` / `<=`). Comma-separated `col[begin:end]` or `col[begin..end]` items. "
                "Supports open bounds (`col[:end]`, `col[begin:]`) and `HH:MM[:SS]` time values."
              ),
              "schema": {"type": "string"},
              "example": "stop_lat[1:7]",
            },
            {
              "name": "sort",
              "in": "query",
              "required": False,
              "description": "Comma-separated columns to sort by. Prefix a column with `-` for descending order.",
              "schema": {"type": "string"},
              "example": "stop_name,-stop_id",
            },
          ],
          "responses": {
            "200": {
              "description": "Paginated table rows.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/DataResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestText"},
            "404": {
              "description": "Unknown provider or table not compiled into the provider's schema.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Table 'unknown' not found",
                }
              },
            },
            "405": {"$ref": "#/components/responses/MethodNotAllowedText"},
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
          },
        },
      },
      "/{provider}/sql": {
        "parameters": [{"$ref": "#/components/parameters/Provider"}],
        "post": {
          "tags": ["SQL"],
          "operationId": "executeSqlQuery",
          "summary": "Run a read-only SQL query",
          "description": (
            "Executes one read-only `SELECT` or `WITH ... SELECT` statement wrapped in a subquery "
            f"capped at `WORKER_SQL_MAX_ROWS` ({sql_max_rows}). SQL comments (`--`, `/*`) and multiple statements are rejected; "
            "a single trailing semicolon is allowed.\n\n"
            "Requires `WORKER_ADMIN_KEY` via `Authorization: Bearer <key>` or `X-Admin-Key: <key>` "
            "(unless `WORKER_ALLOW_ANONYMOUS_SQL=true` or `WORKER_TEST_NOW` is set for local/test environments)."
          ),
          "security": [
            {"BearerAuth": []},
            {"AdminKeyHeader": []},
          ],
          "requestBody": {
            "required": True,
            "description": "Single read-only SQL `SELECT` or `WITH ... SELECT` statement.",
            "content": {
              "text/plain": {
                "schema": {"type": "string", "minLength": 1},
                "example": "SELECT stop_id, stop_name FROM stops LIMIT 10",
              }
            },
          },
          "responses": {
            "200": {
              "description": "Query result rows.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/SqlResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestText"},
            "401": {
              "description": "Missing or invalid admin key.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Unauthorized",
                }
              },
            },
            "403": {
              "description": "`WORKER_ADMIN_KEY` is not configured and anonymous SQL is disabled.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Forbidden: WORKER_ADMIN_KEY is not configured",
                }
              },
            },
            "404": {"$ref": "#/components/responses/ProviderNotFound"},
            "405": {
              "description": "Method not allowed. Only `POST` is accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Method Not Allowed",
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
          },
        },
      },
      "/{provider}/schedule": {
        "parameters": [{"$ref": "#/components/parameters/ManualProvider"}],
        "put": {
          "tags": ["Schedule"],
          "operationId": "replaceProviderSchedule",
          "summary": "Replace one operator's timetable in a manual provider",
          "description": (
            "Atomically replaces one operator's `routes`, `route_stops`, and `departures` while upserting `operators`, "
            "shared `stops`, per-operator `0_import_progress` (`<operator_id>.json`), and `0_dataset_versions` for a `[[manual_providers]]` provider in one D1 batch.\n\n"
            f"Enforces `WORKER_SCHEDULE_MAX_BYTES` (`{schedule_max_bytes}` bytes) and `WORKER_SCHEDULE_MAX_ROWS` (`{schedule_max_rows}` expanded rows). "
            "Requires `WORKER_ADMIN_KEY` via `Authorization: Bearer <key>` or `X-Admin-Key: <key>`."
          ),
          "security": [
            {"BearerAuth": []},
            {"AdminKeyHeader": []},
          ],
          "requestBody": {
            "required": True,
            "description": "Simplified departure timetable payload.",
            "content": {
              "application/json": {
                "schema": {"$ref": "#/components/schemas/ScheduleUploadRequest"}
              }
            },
          },
          "responses": {
            "200": {
              "description": "Timetable replaced successfully.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ScheduleUploadResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "401": {
              "description": "Missing or invalid admin key.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Unauthorized"},
                }
              },
            },
            "403": {
              "description": "`WORKER_ADMIN_KEY` is not configured, or the provider is not configured under `[[manual_providers]]`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Manual schedule upload is only allowed for manual providers"},
                }
              },
            },
            "404": {
              "description": "Provider does not exist or its D1 database binding is unavailable.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Provider 'unknown' not found or DB not bound"},
                }
              },
            },
            "405": {
              "description": "Method not allowed. Only `PUT` is accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Method not allowed"},
                }
              },
            },
            "413": {
              "description": "Request body exceeds `WORKER_SCHEDULE_MAX_BYTES` or expanded rows exceed `WORKER_SCHEDULE_MAX_ROWS`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
          },
        },
      },
      "/{provider}/route-adjustments": {
        "parameters": [{"$ref": "#/components/parameters/RouteAdjustmentsProvider"}],
        "get": {
          "tags": ["Route Adjustments"],
          "operationId": "getRouteTimeAdjustments",
          "summary": "Get customizable per-route stop-time adjustments for a provider",
          "description": (
            "Returns every route in `routes` with its customizable signed `adjustment_secs` offset (defaulting to `0` when unset) "
            "and last `updated_at` timestamp (`null` when unset). "
            f"Edge-cached for `WORKER_API_CACHE_TTL_SECONDS` (currently `{api_cache_ttl}`s)."
          ),
          "responses": {
            "200": {
              "description": "Per-route stop-time adjustments.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/RouteAdjustmentsResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "404": {
              "description": "Provider does not exist, DB is unavailable, or schema lacks `route_time_adjustments`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Route time adjustments are not available for this provider"},
                }
              },
            },
            "405": {
              "description": "Method not allowed. Only `GET` and `PUT` are accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Method not allowed"},
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
            "503": {
              "description": "Database query failed.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Route time adjustments are unavailable"},
                }
              },
            },
          },
        },
        "put": {
          "tags": ["Route Adjustments"],
          "operationId": "upsertRouteTimeAdjustments",
          "summary": "Upsert customizable per-route stop-time adjustments for a provider",
          "description": (
            "Partially upserts per-route `adjustment_secs` values (`-3600` to `3600` seconds) for existing `route_id` rows "
            "in `routes`, preserving untouched routes. Purges the edge cache for `/route-adjustments`. "
            "Requires `WORKER_ADMIN_KEY` via `Authorization: Bearer <key>` or `X-Admin-Key: <key>`."
          ),
          "security": [
            {"BearerAuth": []},
            {"AdminKeyHeader": []},
          ],
          "requestBody": {
            "required": True,
            "description": "Map of `route_id` to signed adjustment in seconds (`-3600..=3600`).",
            "content": {
              "application/json": {
                "schema": {"$ref": "#/components/schemas/RouteAdjustmentsUpdateRequest"}
              }
            },
          },
          "responses": {
            "200": {
              "description": "Updated per-route stop-time adjustments.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/RouteAdjustmentsResponse"}
                }
              },
            },
            "400": {
              "description": "Invalid JSON body, adjustment range, or unknown `route_id`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "401": {
              "description": "Missing or invalid admin key.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Unauthorized"},
                }
              },
            },
            "403": {
              "description": "`WORKER_ADMIN_KEY` is not configured.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Forbidden: WORKER_ADMIN_KEY is not configured"},
                }
              },
            },
            "404": {
              "description": "Provider does not exist, DB is unavailable, or schema lacks `route_time_adjustments`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Route time adjustments are not available for this provider"},
                }
              },
            },
            "405": {
              "description": "Method not allowed. Only `GET` and `PUT` are accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Method not allowed"},
                }
              },
            },
            "413": {
              "description": "Request body exceeds `65536` bytes.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {
              "description": "Failed to save route time adjustments or unhandled Worker error.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Failed to save route time adjustments"},
                },
                "text/plain": {
                  "schema": {"type": "string"},
                  "example": "Internal Server Error",
                },
              },
            },
            "503": {
              "description": "Route lookup query failed.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Route lookup is unavailable"},
                }
              },
            },
          },
        },
      },
      "/{provider}/busyness": {
        "parameters": [{"$ref": "#/components/parameters/BusynessProvider"}],
        "get": {
          "tags": ["Busyness"],
          "operationId": "getProviderBusyness",
          "summary": "Get station and/or directional segment busyness profiles for a provider",
          "description": (
            "Returns rolling 30-day and 90-day station gate ridership (`kind=stations`), directional track-segment "
            "onboard passenger load (`kind=segments`), or both (`kind=all`) derived from Rapid Explorer daily ridership data. "
            "Canonicalizes cache keys (mapping `date` onto its weekday scope and sorting filter IDs) and edge-caches "
            f"responses for `WORKER_API_CACHE_TTL_SECONDS` (currently `{api_cache_ttl}`s)."
          ),
          "parameters": [
            {
              "name": "kind",
              "in": "query",
              "required": False,
              "description": "Payload kind: `stations` (default), `segments` (directional onboard load), or `all` (both).",
              "schema": {
                "type": "string",
                "enum": ["stations", "segments", "all"],
                "default": "stations",
              },
            },
            {
              "name": "day",
              "in": "query",
              "required": False,
              "description": "Day scope (`all`, `weekday`, `weekend`, or `mon`..`sun`). Defaults to `all`. Mutually exclusive with `date`.",
              "schema": {
                "type": "string",
                "enum": ["all", "weekday", "weekend", "mon", "tue", "wed", "thu", "fri", "sat", "sun"],
                "default": "all",
              },
            },
            {
              "name": "date",
              "in": "query",
              "required": False,
              "description": "Calendar date (`YYYY-MM-DD` or `YYYYMMDD`) resolved to its weekday scope (`mon`..`sun`). Mutually exclusive with `day`.",
              "schema": {"type": "string", "pattern": "^(\\d{4}-\\d{2}-\\d{2}|\\d{8})$"},
              "example": "2026-12-07",
            },
            {
              "name": "stop_id",
              "in": "query",
              "required": False,
              "description": "Comma-separated GTFS `stop_id` values (max 50). Matches `stop_id` on stations and `from_stop_id` or `to_stop_id` on segments.",
              "schema": {"type": "string"},
              "example": "KG18A,KJ15",
            },
            {
              "name": "route_id",
              "in": "query",
              "required": False,
              "description": f"Comma-separated GTFS `route_id` values (max `WORKER_MAP_MAX_ROUTES`, currently `{map_max_routes}`).",
              "schema": {"type": "string"},
              "example": "KGL,KJ",
            },
            {
              "name": "direction_id",
              "in": "query",
              "required": False,
              "description": "Filter directional segments by GTFS `direction_id` (`0` or `1`). Only valid when `kind=segments` or `kind=all`.",
              "schema": {"type": "integer", "enum": [0, 1]},
            },
            {
              "name": "level",
              "in": "query",
              "required": False,
              "description": "Filter by busyness tier.",
              "schema": {"type": "string", "enum": ["low", "moderate", "high", "very_high"]},
            },
            {
              "name": "sort",
              "in": "query",
              "required": False,
              "description": "Segment sort order: `busy_score` (default) or `sequence` (track order). `sequence` is only valid when `kind=segments` or `kind=all`.",
              "schema": {"type": "string", "enum": ["busy_score", "sequence"], "default": "busy_score"},
            },
          ],
          "responses": {
            "200": {
              "description": (
                "Busyness profiles for the requested `kind`. Stations are ordered by `busy_score DESC`, "
                "`(avg_daily_total_90d + avg_daily_transfers_90d) DESC`, `stop_id ASC`. Segments are ordered by `busy_score DESC`, "
                "`utilization_pct DESC`, `avg_daily_onboard_90d DESC`, `route_id ASC`, `direction_id ASC`, `stop_sequence ASC` "
                "(`sort=busy_score`) or by `route_id ASC`, `direction_id ASC`, `stop_sequence ASC`, "
                "`from_stop_id ASC`, `to_stop_id ASC` (`sort=sequence`)."
              ),
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/BusynessResponse"},
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "404": {
              "description": "Provider does not expose busyness data or its D1 binding is unavailable.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Busyness data is not available for this provider"},
                }
              },
            },
            "405": {"$ref": "#/components/responses/MethodNotAllowedJson"},
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
            "503": {
              "description": "Busyness query failed against D1.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Busyness data is unavailable"},
                }
              },
            },
          },
        },
      },
      "/{provider}/map": {
        "parameters": [{"$ref": "#/components/parameters/Provider"}],
        "get": {
          "tags": ["Map"],
          "operationId": "getProviderMap",
          "summary": "Get provider transit network as GeoJSON",
          "description": (
            "Returns active routes and stops for a service date as a GeoJSON `FeatureCollection`. "
            "Providers with a `shapes` table emit `LineString` route features (`geometry_source: \"shape\"`); "
            "providers without shapes (or routes without shape points) fall back to `MultiLineString` stop-to-stop segments "
            "(`geometry_source: \"stop_sequence\"`). Stops emit `Point` features.\n\n"
            f"Edge-cached per route until the next daily `WORKER_MAP_CACHE_EXPIRE_TIME` (`{map_cache_expire_time}` in `{default_timezone}`); multi-route calls query D1 only for cache misses."
          ),
          "parameters": [
            {
              "name": "operator_id",
              "in": "query",
              "required": False,
              "description": "Optional operator identifier filter (supported only for normalized timetable providers such as `intercity-bus`).",
              "schema": {"type": "string", "minLength": 1, "maxLength": 256},
              "example": "central-pahang-omnibus",
            },
            {
              "name": "route_id",
              "in": "query",
              "required": False,
              "description": (
                f"Optional comma-separated GTFS route identifiers to filter the map "
                f"(1 to {map_max_routes} unique routes, each 1 to 256 bytes after trimming). "
                "Returns `404` only if zero requested routes have active trips on the target date."
              ),
              "schema": {"type": "string", "minLength": 1},
              "example": "KJL,PYL",
            },
            {
              "name": "date",
              "in": "query",
              "required": False,
              "description": f"Service date in `YYYY-MM-DD` or `YYYYMMDD` format. Defaults to today in `{default_timezone}`.",
              "schema": {
                "type": "string",
                "pattern": r"^(\d{4}-\d{2}-\d{2}|\d{8})$",
              },
              "example": "2026-09-23",
            },
          ],
          "responses": {
            "200": {
              "description": "GeoJSON FeatureCollection of route geometries and stops.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/MapFeatureCollection"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "404": {
              "description": "Provider database unavailable or requested `route_id` not found.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Not found route_id"},
                }
              },
            },
            "405": {"$ref": "#/components/responses/MethodNotAllowedJson"},
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
            "503": {
              "description": "Map query failed against D1.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Map data is unavailable"},
                }
              },
            },
          },
        },
      },
      "/{provider}/fares": {
        "parameters": [{"$ref": "#/components/parameters/Provider"}],
        "get": {
          "tags": ["Fares"],
          "operationId": "getProviderFares",
          "summary": "Query direct single-leg or single-route fares for a provider",
          "description": (
            "Returns normalized fares across GTFS Fares v2 (`mybas-johor`), manual timetables (`intercity-bus`), "
            "and custom fare tables (`ktmb`, `rapid-rail-kl`, `rapid-bus-kl`, `rapid-bus-mrtfeeder`, `rapid-bus-penang`).\n\n"
            "For `gtfs_v2` providers (`mybas-johor`), at least one of `from_stop_id`, `to_stop_id`, or `route_id` is required. "
            f"Results are bounded by `WORKER_SQL_MAX_ROWS` ({sql_max_rows}) and edge-cached for `WORKER_API_CACHE_TTL_SECONDS` ({api_cache_ttl}s)."
          ),
          "parameters": [
            {
              "name": "from_stop_id",
              "in": "query",
              "required": False,
              "description": "Comma-separated origin `stop_id` values (up to 50).",
              "schema": {"type": "string", "minLength": 1},
              "example": "KJ10",
            },
            {
              "name": "to_stop_id",
              "in": "query",
              "required": False,
              "description": "Comma-separated destination `stop_id` values (up to 50).",
              "schema": {"type": "string", "minLength": 1},
              "example": "KJ15",
            },
            {
              "name": "route_id",
              "in": "query",
              "required": False,
              "description": f"Comma-separated `route_id` values (up to `WORKER_MAP_MAX_ROUTES`, currently {map_max_routes}).",
              "schema": {"type": "string", "minLength": 1},
              "example": "J33CWLMYJB",
            },
            {
              "name": "rider_category",
              "in": "query",
              "required": False,
              "description": "Comma-separated rider category IDs matched case-insensitively (e.g. `adult,concession`).",
              "schema": {"type": "string", "minLength": 1},
              "example": "adult",
            },
            {
              "name": "fare_media",
              "in": "query",
              "required": False,
              "description": "Comma-separated fare media IDs matched case-insensitively (e.g. `cash,cashless`).",
              "schema": {"type": "string", "minLength": 1},
              "example": "cashless",
            },
            {
              "name": "operator_id",
              "in": "query",
              "required": False,
              "description": "Filter by operator identifier (supported only on manual timetable providers such as `intercity-bus`).",
              "schema": {"type": "string", "minLength": 1},
            },
            {
              "name": "date",
              "in": "query",
              "required": False,
              "description": "Active service date (`YYYY-MM-DD` or `YYYYMMDD`, supported only on manual timetable providers such as `intercity-bus`).",
              "schema": {"type": "string"},
            },
          ],
          "responses": {
            "200": {
              "description": "Normalized fare entries (empty array when valid filters match no fares).",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/FaresResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "404": {
              "description": "Provider does not exist, DB is unavailable, or schema lacks fare tables.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "405": {
              "description": "Method not allowed. Only `GET` and `PUT` are accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Method not allowed"},
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
            "503": {
              "description": "Fare query failed against D1.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Fare data is unavailable"},
                }
              },
            },
          },
        },
        "put": {
          "tags": ["Fares"],
          "operationId": "uploadCustomFares",
          "summary": "Upsert or replace custom fare rules for a provider",
          "description": (
            "Admin-protected endpoint for providers with `custom_fares` tables "
            f"({', '.join(f'`{p}`' for p in custom_fares_providers)}). "
            "Supports `mode: \"upsert\"` (with optional `clear_route_ids` and `amount: null` rule deletions) and `mode: \"replace\"`. "
            "Validates non-empty `route_id` and `stop_id` values against live GTFS tables. "
            f"Enforces `WORKER_FARES_MAX_BYTES` (`{fares_max_bytes}` bytes) and `WORKER_FARES_MAX_ROWS` (`{fares_max_rows}` rows)."
          ),
          "security": [
            {"BearerAuth": []},
            {"AdminKeyHeader": []},
          ],
          "requestBody": {
            "required": True,
            "content": {
              "application/json": {
                "schema": {"$ref": "#/components/schemas/CustomFaresUploadRequest"}
              }
            },
          },
          "responses": {
            "200": {
              "description": "Custom fares updated.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Cache-Control": cache_control_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/CustomFaresUploadResponse"}
                }
              },
            },
            "400": {"$ref": "#/components/responses/BadRequestJson"},
            "401": {
              "description": "Missing or invalid admin key.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Unauthorized"},
                }
              },
            },
            "403": {
              "description": "`WORKER_ADMIN_KEY` is not configured or provider does not support custom fare uploads.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "404": {
              "description": "Provider does not exist or DB is unavailable.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "405": {
              "description": "Method not allowed. Only `GET` and `PUT` are accepted.",
              "headers": {
                "Access-Control-Allow-Origin": cors_header_ref,
                "Allow": allow_header_ref,
              },
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                  "example": {"error": "Method not allowed"},
                }
              },
            },
            "413": {
              "description": "Payload exceeds `WORKER_FARES_MAX_BYTES` or `WORKER_FARES_MAX_ROWS`.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
            "429": {"$ref": "#/components/responses/RateLimitExceeded"},
            "500": {"$ref": "#/components/responses/InternalServerError"},
            "503": {
              "description": "Route or stop validation query failed.",
              "headers": {"Access-Control-Allow-Origin": cors_header_ref},
              "content": {
                "application/json": {
                  "schema": {"$ref": "#/components/schemas/ErrorResponse"},
                }
              },
            },
          },
        },
      },
    },
    "components": {
      "securitySchemes": {
        "BearerAuth": {
          "type": "http",
          "scheme": "bearer",
          "description": "Admin key passed as `Authorization: Bearer <WORKER_ADMIN_KEY>`.",
        },
        "AdminKeyHeader": {
          "type": "apiKey",
          "in": "header",
          "name": "X-Admin-Key",
          "description": "Admin key passed via the `X-Admin-Key` header.",
        },
      },
      "parameters": {
        "Provider": {
          "name": "provider",
          "in": "path",
          "required": True,
          "description": "Active GTFS provider identifier from `providers.toml` (matched case-insensitively).",
          "schema": {
            "type": "string",
            "enum": providers,
          },
          "example": providers[0] if providers else "ktmb",
        },
        "ManualProvider": {
          "name": "provider",
          "in": "path",
          "required": True,
          "description": "Active manual provider identifier (`[[manual_providers]]` in `providers.toml`, matched case-insensitively).",
          "schema": {
            "type": "string",
            **({"enum": manual_providers} if manual_providers else {}),
          },
          "example": manual_providers[0] if manual_providers else "intercity-bus",
        },
        "BusynessProvider": {
          "name": "provider",
          "in": "path",
          "required": True,
          "description": (
            "Active provider whose D1 schema exposes `station_busyness` (required for `kind=stations`/`all`) "
            "and/or `segment_busyness` (required for `kind=segments`/`all`), matched case-insensitively."
          ),
          "schema": {
            "type": "string",
            **({"enum": busyness_providers} if busyness_providers else {}),
          },
          "example": busyness_providers[0] if busyness_providers else "rapid-rail-kl",
        },
        "RouteAdjustmentsProvider": {
          "name": "provider",
          "in": "path",
          "required": True,
          "description": "Active provider whose D1 schema exposes `route_time_adjustments`, matched case-insensitively.",
          "schema": {
            "type": "string",
            **({"enum": route_adjustment_providers} if route_adjustment_providers else {}),
          },
          "example": route_adjustment_providers[0] if route_adjustment_providers else "rapid-rail-kl",
        },
        "Table": {
          "name": "table",
          "in": "path",
          "required": True,
          "description": table_description,
          "schema": {
            "type": "string",
            "enum": all_tables,
          },
          "example": "stops",
        },
      },
      "headers": {
        "CorsAllowOrigin": {
          "description": "CORS allowed origin from `WORKER_CORS_ALLOW_ORIGIN`.",
          "schema": {"type": "string"},
        },
        "Allow": {
          "description": "Allowed HTTP method(s) for the endpoint.",
          "schema": {"type": "string"},
        },
        "CacheControl": {
          "description": "HTTP caching directive for the response.",
          "schema": {"type": "string"},
        },
      },
      "responses": {
        "BadRequestText": {
          "description": "Invalid query parameter, column, or SQL statement.",
          "headers": {"Access-Control-Allow-Origin": cors_header_ref},
          "content": {
            "text/plain": {
              "schema": {"type": "string"},
            }
          },
        },
        "BadRequestJson": {
          "description": "Invalid query parameter.",
          "headers": {"Access-Control-Allow-Origin": cors_header_ref},
          "content": {
            "application/json": {
              "schema": {"$ref": "#/components/schemas/ErrorResponse"},
            }
          },
        },
        "ProviderNotFound": {
          "description": "Provider does not exist or its D1 database binding is unavailable.",
          "headers": {"Access-Control-Allow-Origin": cors_header_ref},
          "content": {
            "text/plain": {
              "schema": {"type": "string"},
              "example": "Provider 'unknown' not found or DB not bound",
            }
          },
        },
        "MethodNotAllowedText": {
          "description": "Method not allowed. Only `GET` is accepted.",
          "headers": {
            "Access-Control-Allow-Origin": cors_header_ref,
            "Allow": allow_header_ref,
          },
          "content": {
            "text/plain": {
              "schema": {"type": "string"},
              "example": "Method Not Allowed",
            }
          },
        },
        "MethodNotAllowedJson": {
          "description": "Method not allowed. Only `GET` is accepted.",
          "headers": {
            "Access-Control-Allow-Origin": cors_header_ref,
            "Allow": allow_header_ref,
          },
          "content": {
            "application/json": {
              "schema": {"$ref": "#/components/schemas/ErrorResponse"},
              "example": {"error": "Method not allowed"},
            }
          },
        },
        "RateLimitExceeded": {
          "description": "Cloudflare D1 daily row read limit exceeded.",
          "headers": {"Access-Control-Allow-Origin": cors_header_ref},
          "content": {
            "application/json": {
              "schema": {"$ref": "#/components/schemas/ErrorResponse"},
              "example": {"error": "Database daily row read limit exceeded. Please try again after midnight UTC."},
            }
          },
        },
        "InternalServerError": {
          "description": "Unhandled server or configuration error.",
          "headers": {"Access-Control-Allow-Origin": cors_header_ref},
          "content": {
            "text/plain": {
              "schema": {"type": "string"},
              "example": "Internal Server Error",
            }
          },
        },
      },
      "schemas": {
        "ErrorResponse": {
          "type": "object",
          "required": ["error"],
          "additionalProperties": False,
          "properties": {
            "error": {"type": "string", "description": "Human-readable error message."}
          },
        },
        "ImportProgress": {
          "type": "object",
          "required": [
            "FileName",
            "CRC",
            "LastProcessedLine",
            "LastProcessedByte",
            "Status",
            "UpdatedAt",
          ],
          "additionalProperties": False,
          "properties": {
            "FileName": {"type": ["string", "null"], "description": "GTFS CSV file name in the upstream archive, or standalone derived dataset file name (e.g. `station_busyness.parquet`)."},
            "CRC": {"type": ["string", "null"], "description": "CRC32 checksum of the CSV file, or versioned ETag for standalone datasets."},
            "LastProcessedLine": {"type": ["integer", "null"], "format": "int64", "description": "Last committed CSV data line, or total rows written for standalone datasets."},
            "LastProcessedByte": {"type": ["integer", "null"], "format": "int64", "description": "Byte offset checkpoint for resumable imports, or source byte size for standalone datasets."},
            "Status": {
              "type": ["integer", "null"],
              "enum": [0, 1, 2, None],
              "description": "Import status: `0` = COMPLETED, `1` = IN_PROGRESS, `2` = STAGED.",
            },
            "UpdatedAt": {"type": ["string", "null"], "description": "Timestamp of the last progress update."},
          },
        },
        "DataRow": {
          "type": "object",
          "description": "Arbitrary table row whose keys match the selected columns.",
          "additionalProperties": True,
        },
        "DataResponse": {
          "type": "object",
          "required": ["data", "limit", "offset"],
          "additionalProperties": False,
          "properties": {
            "data": {
              "type": "array",
              "items": {"$ref": "#/components/schemas/DataRow"},
            },
            "limit": {"type": "integer", "minimum": 0, "description": "Effective row limit applied to the query."},
            "offset": {"type": "integer", "minimum": 0, "description": "Row offset applied to the query."},
          },
        },
        "SqlResponse": {
          "type": "object",
          "required": ["data"],
          "additionalProperties": False,
          "properties": {
            "data": {
              "type": "array",
              "items": {"$ref": "#/components/schemas/DataRow"},
            }
          },
        },
        "GeoJsonPosition": {
          "type": "array",
          "description": "GeoJSON `[longitude, latitude]` coordinate pair.",
          "prefixItems": [
            {"type": "number", "minimum": -180, "maximum": 180},
            {"type": "number", "minimum": -90, "maximum": 90},
          ],
          "items": False,
          "minItems": 2,
          "maxItems": 2,
        },
        "LineStringGeometry": {
          "type": "object",
          "required": ["type", "coordinates"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "LineString"},
            "coordinates": {
              "type": "array",
              "minItems": 2,
              "items": {"$ref": "#/components/schemas/GeoJsonPosition"},
            },
          },
        },
        "MultiLineStringGeometry": {
          "type": "object",
          "required": ["type", "coordinates"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "MultiLineString"},
            "coordinates": {
              "type": "array",
              "items": {
                "type": "array",
                "minItems": 2,
                "maxItems": 2,
                "items": {"$ref": "#/components/schemas/GeoJsonPosition"},
              },
            },
          },
        },
        "PointGeometry": {
          "type": "object",
          "required": ["type", "coordinates"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "Point"},
            "coordinates": {"$ref": "#/components/schemas/GeoJsonPosition"},
          },
        },
        "ShapeRouteProperties": {
          "type": "object",
          "required": [
            "kind",
            "route_id",
            "shape_id",
            "geometry_source",
            "route_short_name",
            "route_long_name",
            "route_color",
          ],
          "additionalProperties": False,
          "properties": {
            "kind": {"type": "string", "const": "route"},
            "route_id": {"type": "string"},
            "shape_id": {"type": "string"},
            "trip_ids": {
              "type": "array",
              "items": {"type": "string"},
              "description": "Sorted active `trip_id` values using this `(route_id, shape_id)` shape on unfiltered `/map` requests.",
            },
            "geometry_source": {"type": "string", "const": "shape"},
            "route_short_name": {"type": ["string", "null"]},
            "route_long_name": {"type": ["string", "null"]},
            "route_color": {"type": ["string", "null"]},
          },
        },
        "SegmentRouteProperties": {
          "type": "object",
          "required": [
            "kind",
            "route_id",
            "geometry_source",
            "route_short_name",
            "route_long_name",
            "route_color",
          ],
          "additionalProperties": False,
          "properties": {
            "kind": {"type": "string", "const": "route"},
            "operator_id": {"type": "string", "description": "Operator identifier (present for multi-operator timetable providers such as `intercity-bus`)."},
            "route_id": {"type": "string"},
            "geometry_source": {"type": "string", "const": "stop_sequence"},
            "route_short_name": {"type": ["string", "null"]},
            "route_long_name": {"type": ["string", "null"]},
            "route_color": {"type": ["string", "null"]},
          },
        },
        "StopProperties": {
          "type": "object",
          "required": [
            "kind",
            "route_id",
            "stop_id",
            "stop_name",
            "arrival_times",
          ],
          "additionalProperties": False,
          "properties": {
            "kind": {"type": "string", "const": "stop"},
            "operator_id": {"type": "string", "description": "Operator identifier (present for multi-operator timetable providers such as `intercity-bus`)."},
            "route_id": {"type": "string"},
            "stop_id": {"type": "string"},
            "stop_name": {"type": ["string", "null"]},
            "trip_ids": {
              "type": "array",
              "items": {"type": "string"},
              "description": "Ordered GTFS trip_ids aligned with arrival_times (present on unfiltered /map responses).",
            },
            "arrival_times": {"type": ["string", "null"], "description": "Aggregated arrival times ordered by trip_id and stop_sequence."},
            "departure_times": {
              "type": "string",
              "description": (
                "Aggregated departure times aligned with arrival_times"
                + (f" (present for providers with `map_departure_times = true`: {departure_times_providers_text})." if departure_times_providers_text else ".")
              ),
            },
          },
        },
        "ShapeRouteFeature": {
          "type": "object",
          "required": ["type", "geometry", "properties"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "Feature"},
            "geometry": {"$ref": "#/components/schemas/LineStringGeometry"},
            "properties": {"$ref": "#/components/schemas/ShapeRouteProperties"},
          },
        },
        "SegmentRouteFeature": {
          "type": "object",
          "required": ["type", "geometry", "properties"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "Feature"},
            "geometry": {"$ref": "#/components/schemas/MultiLineStringGeometry"},
            "properties": {"$ref": "#/components/schemas/SegmentRouteProperties"},
          },
        },
        "StopFeature": {
          "type": "object",
          "required": ["type", "geometry", "properties"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "Feature"},
            "geometry": {"$ref": "#/components/schemas/PointGeometry"},
            "properties": {"$ref": "#/components/schemas/StopProperties"},
          },
        },
        "MapFeature": {
          "oneOf": [
            {"$ref": "#/components/schemas/ShapeRouteFeature"},
            {"$ref": "#/components/schemas/SegmentRouteFeature"},
            {"$ref": "#/components/schemas/StopFeature"},
          ]
        },
        "ScheduleOperatorInput": {
          "type": "object",
          "required": ["id", "name"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 256},
            "name": {"type": "string", "minLength": 1},
            "website": {"type": ["string", "null"]},
            "phone": {"type": ["string", "null"]},
            "notes": {"type": ["string", "null"]},
          },
        },
        "ScheduleStopInput": {
          "type": "object",
          "required": ["id", "name"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 256},
            "name": {"type": "string", "minLength": 1},
            "lat": {"type": ["number", "null"]},
            "lon": {"type": ["number", "null"]},
            "terminal_name": {"type": ["string", "null"]},
            "platform": {"type": ["string", "null"]},
            "notes": {"type": ["string", "null"]},
          },
        },
        "ScheduleRouteStopDetail": {
          "type": "object",
          "required": ["stop_id"],
          "additionalProperties": False,
          "properties": {
            "stop_id": {"type": "string", "minLength": 1, "maxLength": 256},
            "offset_mins": {"type": ["integer", "null"], "minimum": 0},
            "fare_from_origin": {"type": ["number", "null"], "minimum": 0},
            "platform": {"type": ["string", "null"]},
            "notes": {"type": ["string", "null"]},
          },
        },
        "ScheduleDepartureDetail": {
          "type": "object",
          "required": ["time"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": ["string", "null"], "minLength": 1, "maxLength": 256},
            "time": {"type": "string", "description": "Departure time in 24-hour (`HH:MM`, `HH:MM:SS`, including `>=24:00`) or 12-hour AM/PM (`6.00AM`, `1:00 PM`) format."},
            "arrival_time": {"type": ["string", "null"], "description": "Optional arrival time in 24-hour or 12-hour AM/PM format."},
            "duration_mins": {"type": ["integer", "null"], "minimum": 0},
            "days": {"type": ["array", "null"], "items": {"type": "string"}},
            "effective_date": {"type": ["string", "null"]},
            "end_date": {"type": ["string", "null"]},
            "fare": {"type": ["number", "null"], "minimum": 0},
            "currency": {"type": ["string", "null"]},
            "bus_type": {"type": ["string", "null"]},
            "platform": {"type": ["string", "null"]},
            "notes": {"type": ["string", "null"]},
          },
        },
        "ScheduleRouteInput": {
          "type": "object",
          "required": ["id", "name"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": "string", "minLength": 1, "maxLength": 256},
            "name": {"type": "string", "minLength": 1},
            "short_name": {"type": ["string", "null"]},
            "origin_stop_id": {"type": ["string", "null"], "minLength": 1, "maxLength": 256},
            "destination_stop_id": {"type": ["string", "null"], "minLength": 1, "maxLength": 256},
            "color": {"type": ["string", "null"], "description": "Optional hex color (leading `#` is stripped)."},
            "duration_mins": {"type": ["integer", "null"], "minimum": 0},
            "fare": {"type": ["number", "null"], "minimum": 0},
            "currency": {"type": ["string", "null"]},
            "bus_type": {"type": ["string", "null"]},
            "platform": {"type": ["string", "null"]},
            "notes": {"type": ["string", "null"]},
            "effective_date": {"type": ["string", "null"]},
            "end_date": {"type": ["string", "null"]},
            "days": {"type": ["array", "null"], "items": {"type": "string"}},
            "stops": {
              "type": "array",
              "items": {
                "oneOf": [
                  {"type": "string", "minLength": 1, "maxLength": 256},
                  {"$ref": "#/components/schemas/ScheduleRouteStopDetail"},
                ]
              },
              "description": "Ordered stop IDs or stop detail objects along this route direction.",
            },
            "departures": {
              "type": "array",
              "items": {
                "oneOf": [
                  {"type": "string"},
                  {"$ref": "#/components/schemas/ScheduleDepartureDetail"},
                ]
              },
              "description": "Departure times (shorthand strings) or detailed departure objects.",
            },
          },
        },
        "ScheduleUploadRequest": {
          "type": "object",
          "required": ["operator"],
          "additionalProperties": False,
          "properties": {
            "operator": {"$ref": "#/components/schemas/ScheduleOperatorInput"},
            "effective_date": {"type": ["string", "null"], "description": "Optional default start date (`YYYY-MM-DD` or `YYYYMMDD`, default `19700101`)."},
            "end_date": {"type": ["string", "null"], "description": "Optional default end date (`YYYY-MM-DD` or `YYYYMMDD`, default `20991231`)."},
            "days": {
              "type": ["array", "null"],
              "items": {"type": "string"},
              "description": "Optional default active weekdays (`mon`..`sun` or full names; defaults to all 7 days).",
            },
            "currency": {"type": ["string", "null"], "description": "Optional default currency code (defaults to `MYR` when a fare is present)."},
            "stops": {"type": "array", "items": {"$ref": "#/components/schemas/ScheduleStopInput"}},
            "routes": {"type": "array", "items": {"$ref": "#/components/schemas/ScheduleRouteInput"}},
          },
        },
        "ScheduleUploadCounts": {
          "type": "object",
          "required": ["operators", "stops", "routes", "route_stops", "departures"],
          "additionalProperties": False,
          "properties": {
            "operators": {"type": "integer", "minimum": 1},
            "stops": {"type": "integer", "minimum": 0},
            "routes": {"type": "integer", "minimum": 0},
            "route_stops": {"type": "integer", "minimum": 0},
            "departures": {"type": "integer", "minimum": 0},
          },
        },
        "ScheduleUploadResponse": {
          "type": "object",
          "required": ["provider", "operator_id", "version", "counts"],
          "additionalProperties": False,
          "properties": {
            "provider": {"type": "string"},
            "operator_id": {"type": "string"},
            "version": {"type": "string", "description": "Deterministic 64-bit FNV-1a hex hash of the uploaded payload."},
            "counts": {"$ref": "#/components/schemas/ScheduleUploadCounts"},
          },
        },
        "MapFeatureCollection": {
          "type": "object",
          "required": ["type", "features"],
          "additionalProperties": False,
          "properties": {
            "type": {"type": "string", "const": "FeatureCollection"},
            "features": {
              "type": "array",
              "items": {"$ref": "#/components/schemas/MapFeature"},
            },
          },
        },
        "BusynessStation": {
          "type": "object",
          "required": [
            "stop_id",
            "source_station_code",
            "busy_level",
            "busy_score",
            "avg_daily_entries_30d",
            "avg_daily_exits_30d",
            "avg_daily_total_30d",
            "avg_daily_transfers_30d",
            "avg_daily_entries_90d",
            "avg_daily_exits_90d",
            "avg_daily_total_90d",
            "avg_daily_transfers_90d",
            "sample_days_30d",
            "sample_days_90d",
          ],
          "additionalProperties": False,
          "properties": {
            "stop_id": {"type": "string", "description": "GTFS stop_id (e.g. `KG18A`, `KJ15`, `SP1`)."},
            "stop_name": {"type": ["string", "null"]},
            "route_id": {"type": ["string", "null"]},
            "stop_lat": {"type": ["number", "null"]},
            "stop_lon": {"type": ["number", "null"]},
            "source_station_code": {"type": "string", "description": "Canonical Rapid Explorer station code (shared across integrated single-faregate interchanges)."},
            "busy_level": {"type": "string", "enum": ["low", "moderate", "high", "very_high"]},
            "busy_score": {"type": "integer", "minimum": 0, "maximum": 100},
            "avg_daily_entries_30d": {"type": "number"},
            "avg_daily_exits_30d": {"type": "number"},
            "avg_daily_total_30d": {"type": "number"},
            "avg_daily_transfers_30d": {"type": "number"},
            "avg_daily_entries_90d": {"type": "number"},
            "avg_daily_exits_90d": {"type": "number"},
            "avg_daily_total_90d": {"type": "number"},
            "avg_daily_transfers_90d": {"type": "number"},
            "sample_days_30d": {"type": "integer", "minimum": 0},
            "sample_days_90d": {"type": "integer", "minimum": 0},
          },
        },
        "BusynessSegment": {
          "type": "object",
          "required": [
            "route_id",
            "direction_id",
            "stop_sequence",
            "from_stop_id",
            "to_stop_id",
            "direction_headsign",
            "busy_level",
            "busy_score",
            "route_busy_score",
            "avg_daily_onboard_30d",
            "avg_daily_onboard_90d",
            "avg_train_load_30d",
            "avg_train_load_90d",
            "utilization_pct",
            "sample_days_30d",
            "sample_days_90d",
          ],
          "additionalProperties": False,
          "properties": {
            "route_id": {"type": "string"},
            "direction_id": {"type": "integer", "enum": [0, 1]},
            "stop_sequence": {"type": "integer", "minimum": 0},
            "from_stop_id": {"type": "string"},
            "from_stop_name": {"type": ["string", "null"]},
            "from_stop_lat": {"type": ["number", "null"]},
            "from_stop_lon": {"type": ["number", "null"]},
            "to_stop_id": {"type": "string"},
            "to_stop_name": {"type": ["string", "null"]},
            "to_stop_lat": {"type": ["number", "null"]},
            "to_stop_lon": {"type": ["number", "null"]},
            "direction_headsign": {"type": "string"},
            "busy_level": {"type": "string", "enum": ["low", "moderate", "high", "very_high"]},
            "busy_score": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Weekday-calibrated crowding score (0-100) derived from capacity utilization across all directed segments."},
            "route_busy_score": {"type": "integer", "minimum": 0, "maximum": 100, "description": "Weekday-calibrated crowding score (0-100) derived from per-train load within route_id."},
            "avg_daily_onboard_30d": {"type": "number"},
            "avg_daily_onboard_90d": {"type": "number"},
            "avg_train_load_30d": {"type": "number"},
            "avg_train_load_90d": {"type": "number"},
            "utilization_pct": {"type": "number"},
            "sample_days_30d": {"type": "integer", "minimum": 0},
            "sample_days_90d": {"type": "integer", "minimum": 0},
          },
        },
        "BusynessResponse": {
          "type": "object",
          "required": ["provider", "day_scope", "data_as_of"],
          "additionalProperties": False,
          "properties": {
            "provider": {"type": "string"},
            "day_scope": {"type": "string", "enum": ["all", "weekday", "weekend", "mon", "tue", "wed", "thu", "fri", "sat", "sun"]},
            "data_as_of": {"type": ["string", "null"], "description": "Latest observation date (`YYYY-MM-DD`) in the source dataset, or `null` when empty."},
            "stations": {
              "type": "array",
              "description": "Included when `kind=stations` (default) or `kind=all`.",
              "items": {"$ref": "#/components/schemas/BusynessStation"},
            },
            "segments": {
              "type": "array",
              "description": "Included when `kind=segments` or `kind=all`.",
              "items": {"$ref": "#/components/schemas/BusynessSegment"},
            },
          },
        },
        "RouteAdjustment": {
          "type": "object",
          "required": [
            "route_id",
            "route_short_name",
            "route_long_name",
            "adjustment_secs",
            "updated_at",
          ],
          "additionalProperties": False,
          "properties": {
            "route_id": {"type": "string"},
            "route_short_name": {"type": ["string", "null"]},
            "route_long_name": {"type": ["string", "null"]},
            "adjustment_secs": {
              "type": "integer",
              "format": "int64",
              "minimum": -3600,
              "maximum": 3600,
              "description": "Signed stop-time adjustment in seconds (defaults to `0` when unset).",
            },
            "updated_at": {
              "type": ["string", "null"],
              "description": "UTC timestamp of the last update, or `null` when never customized.",
            },
          },
        },
        "RouteAdjustmentsResponse": {
          "type": "object",
          "required": ["provider", "adjustments"],
          "additionalProperties": False,
          "properties": {
            "provider": {"type": "string"},
            "adjustments": {
              "type": "array",
              "items": {"$ref": "#/components/schemas/RouteAdjustment"},
            },
          },
        },
        "RouteAdjustmentsUpdateRequest": {
          "type": "object",
          "required": ["adjustments"],
          "additionalProperties": False,
          "properties": {
            "adjustments": {
              "type": "object",
              "minProperties": 1,
              "description": "Map of `route_id` to signed adjustment in seconds (`-3600..=3600`).",
              "additionalProperties": {
                "type": "integer",
                "format": "int64",
                "minimum": -3600,
                "maximum": 3600,
              },
              "example": {"KJ": 60, "AG": -30},
            }
          },
        },
        "FareRiderCategory": {
          "type": "object",
          "required": ["id", "name", "is_default"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": "string"},
            "name": {"type": ["string", "null"]},
            "is_default": {"type": "boolean"},
          },
        },
        "FareMedia": {
          "type": "object",
          "required": ["id", "name", "type"],
          "additionalProperties": False,
          "properties": {
            "id": {"type": "string"},
            "name": {"type": ["string", "null"]},
            "type": {"type": ["integer", "null"], "minimum": 0, "maximum": 4},
          },
        },
        "FareItem": {
          "type": "object",
          "required": ["route_id", "from_stop_id", "to_stop_id", "amount", "currency"],
          "additionalProperties": False,
          "properties": {
            "operator_id": {"type": "string"},
            "route_id": {"type": ["string", "null"]},
            "from_stop_id": {"type": ["string", "null"]},
            "to_stop_id": {"type": ["string", "null"]},
            "amount": {"type": "number", "minimum": 0},
            "currency": {"type": "string"},
            "rider_category": {"$ref": "#/components/schemas/FareRiderCategory"},
            "fare_media": {"$ref": "#/components/schemas/FareMedia"},
            "bus_type": {"type": "string"},
          },
        },
        "FaresResponse": {
          "type": "object",
          "required": ["provider", "source", "fares"],
          "additionalProperties": False,
          "properties": {
            "provider": {"type": "string"},
            "source": {"type": "string", "enum": ["gtfs_v2", "timetable", "custom"]},
            "fares": {
              "type": "array",
              "items": {"$ref": "#/components/schemas/FareItem"},
            },
          },
        },
        "CustomFaresUploadRequest": {
          "type": "object",
          "additionalProperties": False,
          "properties": {
            "mode": {"type": "string", "enum": ["upsert", "replace"], "default": "upsert"},
            "currency": {"type": ["string", "null"], "default": "MYR"},
            "clear_route_ids": {"type": "array", "items": {"type": "string"}},
            "rider_categories": {
              "type": "array",
              "items": {
                "type": "object",
                "required": ["id"],
                "additionalProperties": False,
                "properties": {
                  "id": {"type": "string", "minLength": 1},
                  "name": {"type": ["string", "null"]},
                  "is_default": {"type": "boolean", "default": False},
                },
              },
            },
            "fare_media": {
              "type": "array",
              "items": {
                "type": "object",
                "required": ["id"],
                "additionalProperties": False,
                "properties": {
                  "id": {"type": "string", "minLength": 1},
                  "name": {"type": ["string", "null"]},
                  "type": {"type": ["integer", "null"], "minimum": 0, "maximum": 4},
                },
              },
            },
            "fares": {
              "type": "array",
              "items": {
                "type": "object",
                "additionalProperties": False,
                "properties": {
                  "route_id": {"type": ["string", "null"]},
                  "from_stop_id": {"type": ["string", "null"]},
                  "to_stop_id": {"type": ["string", "null"]},
                  "rider_category": {"type": ["string", "null"]},
                  "fare_media": {"type": ["string", "null"]},
                  "amount": {"type": ["number", "null"], "minimum": 0},
                  "currency": {"type": ["string", "null"]},
                },
              },
            },
          },
        },
        "CustomFaresUploadCounts": {
          "type": "object",
          "required": ["rider_categories_upserted", "fare_media_upserted", "fares_upserted", "fares_deleted", "routes_cleared"],
          "additionalProperties": False,
          "properties": {
            "rider_categories_upserted": {"type": "integer", "minimum": 0},
            "fare_media_upserted": {"type": "integer", "minimum": 0},
            "fares_upserted": {"type": "integer", "minimum": 0},
            "fares_deleted": {"type": "integer", "minimum": 0},
            "routes_cleared": {"type": "integer", "minimum": 0},
          },
        },
        "CustomFaresUploadResponse": {
          "type": "object",
          "required": ["provider", "mode", "counts"],
          "additionalProperties": False,
          "properties": {
            "provider": {"type": "string"},
            "mode": {"type": "string", "enum": ["upsert", "replace"]},
            "counts": {"$ref": "#/components/schemas/CustomFaresUploadCounts"},
          },
        },
      },
    },
  }


def format_yaml_scalar(value: Any) -> str:
  if value is None:
    return "null"
  if isinstance(value, bool):
    return "true" if value else "false"
  if isinstance(value, (int, float)):
    return str(value)
  if isinstance(value, str):
    if (
      value
      and value.lower() not in YAML_RESERVED
      and not YAML_NUMBER_RE.match(value)
      and not YAML_DATE_RE.match(value)
      and YAML_PLAIN_SAFE_RE.match(value)
      and not value.startswith(("-", "@", "`"))
      and ": " not in value
      and not value.endswith((" ", ":"))
    ):
      return value
    escaped = value.replace("\\", "\\\\").replace('"', '\\"').replace("\t", "\\t")
    return f'"{escaped}"'
  raise TypeError(f"Unsupported YAML scalar type: {type(value)!r}")


def format_yaml_key(key: str) -> str:
  if (
    key
    and key.lower() not in YAML_RESERVED
    and not YAML_NUMBER_RE.match(key)
    and re.match(r"^[A-Za-z0-9_.-]+$", key)
  ):
    return key
  escaped = key.replace("\\", "\\\\").replace('"', '\\"')
  return f'"{escaped}"'


def dump_yaml(value: Any, indent: int = 0) -> list[str]:
  prefix = " " * indent
  if isinstance(value, dict):
    if not value:
      return [f"{prefix}{{}}"]
    lines: list[str] = []
    for k, v in value.items():
      key_str = format_yaml_key(str(k))
      if isinstance(v, str) and "\n" in v:
        block_header = "|" if v.endswith("\n") else "|-"
        lines.append(f"{prefix}{key_str}: {block_header}")
        for line in v.rstrip("\n").split("\n"):
          lines.append(f"{' ' * (indent + 2)}{line}" if line else "")
      elif isinstance(v, dict) and v:
        lines.append(f"{prefix}{key_str}:")
        lines.extend(dump_yaml(v, indent + 2))
      elif isinstance(v, list) and v:
        if all(not isinstance(item, (dict, list)) and (not isinstance(item, str) or "\n" not in item) for item in v) and len(v) <= 4:
          inline = ", ".join(format_yaml_scalar(item) for item in v)
          if len(inline) <= 60:
            lines.append(f"{prefix}{key_str}: [{inline}]")
            continue
        lines.append(f"{prefix}{key_str}:")
        lines.extend(dump_yaml(v, indent + 2))
      else:
        scalar = "{}" if isinstance(v, dict) else "[]" if isinstance(v, list) else format_yaml_scalar(v)
        lines.append(f"{prefix}{key_str}: {scalar}")
    return lines
  if isinstance(value, list):
    if not value:
      return [f"{prefix}[]"]
    lines = []
    for item in value:
      if isinstance(item, dict) and item:
        sub = dump_yaml(item, indent + 2)
        lines.append(f"{prefix}- {sub[0].lstrip()}")
        lines.extend(sub[1:])
      elif isinstance(item, list) and item:
        lines.append(f"{prefix}-")
        lines.extend(dump_yaml(item, indent + 2))
      elif isinstance(item, str) and "\n" in item:
        block_header = "|" if item.endswith("\n") else "|-"
        lines.append(f"{prefix}- {block_header}")
        for line in item.rstrip("\n").split("\n"):
          lines.append(f"{' ' * (indent + 2)}{line}" if line else "")
      else:
        scalar = "{}" if isinstance(item, dict) else "[]" if isinstance(item, list) else format_yaml_scalar(item)
        lines.append(f"{prefix}- {scalar}")
    return lines
  return [f"{prefix}{format_yaml_scalar(value)}"]


def main() -> None:
  spec = build_openapi_spec()
  header = (
    "# AUTO-GENERATED from providers.toml, migrations/*/0_gtfs_schema.sql, Cargo.toml, and wrangler.toml — do not edit directly.\n"
    "# Regenerate with: python3 scripts/generate-openapi.py\n"
  )
  yaml_body = "\n".join(dump_yaml(spec)) + "\n"
  OUTPUT_PATH.write_text(header + yaml_body, encoding="utf-8")
  provider_count = len(spec["components"]["parameters"]["Provider"]["schema"]["enum"])
  table_count = len(spec["components"]["parameters"]["Table"]["schema"]["enum"])
  print(f"Generated {OUTPUT_PATH} ({provider_count} providers, {table_count} tables)")


if __name__ == "__main__":
  main()
