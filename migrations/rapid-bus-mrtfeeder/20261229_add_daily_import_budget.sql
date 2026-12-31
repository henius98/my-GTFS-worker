-- Migration: Add 0_daily_import_budget infrastructure table for multi-account budget ownership.
-- Provider: rapid-bus-mrtfeeder
CREATE TABLE IF NOT EXISTS "0_daily_import_budget" (Id INTEGER PRIMARY KEY CHECK (Id = 1), DAY TEXT NOT NULL, Reserved INTEGER NOT NULL CHECK (Reserved >= 0)) WITHOUT ROWID,
STRICT;

INSERT OR IGNORE INTO
  "0_daily_import_budget" (Id, DAY, Reserved)
VALUES
  (1, '', 0);
