-- Migration: Initial schema (Infrastructure + normalized intercity bus timetable tables)
-- Provider: intercity-bus
-- ============================================================================
-- Infrastructure Tables
-- ============================================================================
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
-- Intercity Bus Timetable Tables (intercity-bus)
-- ============================================================================
CREATE TABLE IF NOT EXISTS operators (
  operator_id TEXT PRIMARY KEY,
  operator_name TEXT NOT NULL,
  website TEXT,
  phone TEXT,
  notes TEXT
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS stops (
  stop_id TEXT PRIMARY KEY,
  stop_name TEXT NOT NULL,
  stop_lat REAL,
  stop_lon REAL,
  terminal_name TEXT,
  platform TEXT,
  notes TEXT
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS routes (
  operator_id TEXT NOT NULL,
  route_id TEXT NOT NULL,
  route_short_name TEXT,
  route_long_name TEXT NOT NULL,
  origin_stop_id TEXT,
  destination_stop_id TEXT,
  route_color TEXT,
  duration_mins INTEGER,
  fare REAL,
  currency TEXT,
  notes TEXT,
  PRIMARY KEY (operator_id, route_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS route_stops (
  operator_id TEXT NOT NULL,
  route_id TEXT NOT NULL,
  stop_sequence INTEGER NOT NULL,
  stop_id TEXT NOT NULL,
  offset_mins INTEGER,
  fare_from_origin REAL,
  platform TEXT,
  notes TEXT,
  PRIMARY KEY (operator_id, route_id, stop_sequence)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS departures (
  operator_id TEXT NOT NULL,
  route_id TEXT NOT NULL,
  departure_id TEXT NOT NULL,
  departure_time TEXT NOT NULL,
  arrival_time TEXT,
  duration_mins INTEGER,
  monday BOOLEAN NOT NULL,
  tuesday BOOLEAN NOT NULL,
  wednesday BOOLEAN NOT NULL,
  thursday BOOLEAN NOT NULL,
  friday BOOLEAN NOT NULL,
  saturday BOOLEAN NOT NULL,
  sunday BOOLEAN NOT NULL,
  start_date INTEGER NOT NULL,
  end_date INTEGER NOT NULL,
  fare REAL,
  currency TEXT,
  bus_type TEXT,
  platform TEXT,
  notes TEXT,
  PRIMARY KEY (operator_id, route_id, departure_id)
) WITHOUT ROWID;
