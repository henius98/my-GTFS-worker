-- Migration: Add custom fare tables (custom_rider_categories, custom_fare_media, custom_fares)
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
