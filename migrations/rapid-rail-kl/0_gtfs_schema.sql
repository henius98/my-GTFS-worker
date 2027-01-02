-- Migration: Initial schema (Infrastructure + GTFS tables)
-- Provider: rapid-rail-kl
-- ============================================================================
-- Infrastructure Tables
-- ============================================================================
CREATE TABLE IF NOT EXISTS "0_daily_import_budget" (Id INTEGER PRIMARY KEY CHECK (Id = 1), DAY TEXT NOT NULL, Reserved INTEGER NOT NULL CHECK (Reserved >= 0)) WITHOUT ROWID,
STRICT;

INSERT OR IGNORE INTO
  "0_daily_import_budget" (Id, DAY, Reserved)
VALUES
  (1, '', 0);

CREATE TABLE IF NOT EXISTS "0_import_progress" (
  FileName TEXT PRIMARY KEY,
  CRC TEXT,
  LastProcessedLine INTEGER,
  LastProcessedByte INTEGER NOT NULL DEFAULT 0 CHECK (LastProcessedByte >= 0),
  Status TINYINT CHECK (Status IN (0, 1, 2)), -- 0 = COMPLETED, 1 = IN_PROGRESS, 2 = STAGED
  UpdatedAt DATETIME DEFAULT CURRENT_TIMESTAMP
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS "0_dataset_versions" (ETag TEXT, UpdatedAt DATETIME DEFAULT CURRENT_TIMESTAMP);

-- ============================================================================
-- GTFS Tables (rapid-rail-kl)
-- ============================================================================
CREATE TABLE IF NOT EXISTS trips (
  route_id TEXT,
  service_id TEXT,
  trip_id VARCHAR(20),
  trip_headsign TEXT,
  direction_id INTEGER,
  shape_id TEXT,
  PRIMARY KEY (route_id, service_id, trip_id)
  -- FOREIGN KEY (route_id) REFERENCES routes(route_id),
  -- FOREIGN KEY (service_id) REFERENCES calendar(service_id),
  -- FOREIGN KEY (shape_id) REFERENCES shapes(shape_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS calendar (
  service_id TEXT PRIMARY KEY,
  monday BOOLEAN,
  tuesday BOOLEAN,
  wednesday BOOLEAN,
  thursday BOOLEAN,
  friday BOOLEAN,
  saturday BOOLEAN,
  sunday BOOLEAN,
  start_date INTEGER,
  end_date INTEGER
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS routes (
  route_id TEXT PRIMARY KEY,
  agency_id TEXT,
  route_short_name TEXT,
  route_long_name TEXT,
  route_desc TEXT,
  route_type INTEGER,
  route_color TEXT,
  route_text_color TEXT,
  category TEXT,
  status TEXT
  -- FOREIGN KEY (agency_id) REFERENCES agency(agency_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS shapes (
  shape_id TEXT,
  shape_pt_lon REAL,
  shape_pt_lat REAL,
  shape_pt_sequence INTEGER,
  PRIMARY KEY (shape_id, shape_pt_sequence)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS stops (
  stop_id TEXT PRIMARY KEY,
  stop_name TEXT,
  stop_lat REAL,
  stop_lon REAL,
  category TEXT,
  route_id TEXT,
  geometry TEXT,
  isOKU INTEGER,
  status TEXT,
  search TEXT
  -- FOREIGN KEY (route_id) REFERENCES routes(route_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS stop_times (
  route_id TEXT,
  direction_id INTEGER,
  trip_id TEXT,
  arrival_time TEXT,
  departure_time TEXT,
  stop_id TEXT,
  stop_sequence INTEGER,
  PRIMARY KEY (trip_id, stop_id, stop_sequence)
  -- FOREIGN KEY (route_id) REFERENCES routes(route_id),
  -- FOREIGN KEY (trip_id) REFERENCES trips(trip_id),
  -- FOREIGN KEY (stop_id) REFERENCES stops(stop_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS agency (
  agency_id TEXT PRIMARY KEY,
  agency_name TEXT,
  agency_url TEXT,
  agency_timezone TEXT,
  agency_phone TEXT,
  agency_lang TEXT
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS frequencies (
  trip_id TEXT,
  start_time TEXT,
  end_time TEXT,
  headway_secs INTEGER,
  PRIMARY KEY (trip_id, start_time)
  -- FOREIGN KEY (trip_id) REFERENCES trips(trip_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS station_busyness (
  day_scope TEXT NOT NULL,
  stop_id TEXT NOT NULL,
  route_id TEXT,
  source_station_code TEXT NOT NULL,
  avg_daily_entries_30d REAL NOT NULL,
  avg_daily_exits_30d REAL NOT NULL,
  avg_daily_total_30d REAL NOT NULL,
  avg_daily_transfers_30d REAL NOT NULL,
  avg_daily_entries_90d REAL NOT NULL,
  avg_daily_exits_90d REAL NOT NULL,
  avg_daily_total_90d REAL NOT NULL,
  avg_daily_transfers_90d REAL NOT NULL,
  sample_days_30d INTEGER NOT NULL,
  sample_days_90d INTEGER NOT NULL,
  busy_score INTEGER NOT NULL,
  busy_level TEXT NOT NULL,
  data_as_of TEXT NOT NULL,
  PRIMARY KEY (day_scope, stop_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS segment_busyness (
  day_scope TEXT NOT NULL,
  route_id TEXT NOT NULL,
  direction_id INTEGER NOT NULL,
  stop_sequence INTEGER NOT NULL,
  from_stop_id TEXT NOT NULL,
  to_stop_id TEXT NOT NULL,
  direction_headsign TEXT NOT NULL,
  avg_daily_onboard_30d REAL NOT NULL,
  avg_daily_onboard_90d REAL NOT NULL,
  avg_train_load_30d REAL NOT NULL,
  avg_train_load_90d REAL NOT NULL,
  utilization_pct REAL NOT NULL,
  sample_days_30d INTEGER NOT NULL,
  sample_days_90d INTEGER NOT NULL,
  busy_score INTEGER NOT NULL,
  route_busy_score INTEGER NOT NULL,
  busy_level TEXT NOT NULL,
  data_as_of TEXT NOT NULL,
  PRIMARY KEY (day_scope, route_id, direction_id, from_stop_id, to_stop_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS route_time_adjustments (
  route_id TEXT PRIMARY KEY,
  adjustment_secs INTEGER NOT NULL DEFAULT 0,
  updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS custom_rider_categories (
  rider_category_id TEXT PRIMARY KEY,
  rider_category_name TEXT,
  is_default_fare_category INTEGER NOT NULL DEFAULT 0
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS custom_fare_media (
  fare_media_id TEXT PRIMARY KEY,
  fare_media_name TEXT,
  fare_media_type INTEGER
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS custom_fares (
  from_stop_id TEXT NOT NULL DEFAULT '',
  to_stop_id TEXT NOT NULL DEFAULT '',
  route_id TEXT NOT NULL DEFAULT '',
  rider_category_id TEXT NOT NULL DEFAULT 'adult',
  fare_media_id TEXT NOT NULL DEFAULT 'cash',
  amount REAL NOT NULL,
  currency TEXT NOT NULL DEFAULT 'MYR',
  updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY (from_stop_id, to_stop_id, route_id, rider_category_id, fare_media_id)
) WITHOUT ROWID;
