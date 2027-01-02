-- Migration: Reorder WITHOUT ROWID primary keys on fare_leg_rules and stop_areas for indexed stop-pair fare lookups
CREATE TABLE IF NOT EXISTS "fare_leg_rules_new" (
  leg_group_id TEXT NOT NULL DEFAULT '',
  from_area_id TEXT NOT NULL DEFAULT '',
  to_area_id TEXT NOT NULL DEFAULT '',
  fare_product_id TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (from_area_id, to_area_id, fare_product_id, leg_group_id)
) WITHOUT ROWID;

INSERT OR REPLACE INTO
  "fare_leg_rules_new" (leg_group_id, from_area_id, to_area_id, fare_product_id)
SELECT
  COALESCE(leg_group_id, ''),
  COALESCE(from_area_id, ''),
  COALESCE(to_area_id, ''),
  COALESCE(fare_product_id, '')
FROM
  "fare_leg_rules";

DROP TABLE "fare_leg_rules";

ALTER TABLE "fare_leg_rules_new"
RENAME TO "fare_leg_rules";

CREATE TABLE IF NOT EXISTS "stop_areas_new" (
  area_id TEXT,
  stop_id TEXT,
  PRIMARY KEY (stop_id, area_id)
) WITHOUT ROWID;

INSERT OR REPLACE INTO
  "stop_areas_new" (area_id, stop_id)
SELECT
  area_id,
  stop_id
FROM
  "stop_areas"
WHERE
  area_id IS NOT NULL
  AND stop_id IS NOT NULL;

DROP TABLE "stop_areas";

ALTER TABLE "stop_areas_new"
RENAME TO "stop_areas";
