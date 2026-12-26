-- Migration: Add customizable per-route stop-time adjustment table for rapid-rail-kl
CREATE TABLE IF NOT EXISTS route_time_adjustments (
  route_id TEXT PRIMARY KEY,
  adjustment_secs INTEGER NOT NULL DEFAULT 0,
  updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP
) WITHOUT ROWID;
