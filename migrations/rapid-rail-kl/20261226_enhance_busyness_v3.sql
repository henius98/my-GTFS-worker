-- Migration: Recreate station_busyness and segment_busyness for busyness-v3
-- (adds pre-resolved route_id, paid-area transfer footfall, per-train load, and utilization_pct).
DROP TABLE IF EXISTS station_busyness;
CREATE TABLE station_busyness (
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

DROP TABLE IF EXISTS segment_busyness;
CREATE TABLE segment_busyness (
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
