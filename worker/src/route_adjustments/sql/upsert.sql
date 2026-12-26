INSERT INTO route_time_adjustments (route_id, adjustment_secs, updated_at)
SELECT
  json_extract(value, '$[0]'),
  json_extract(value, '$[1]'),
  CURRENT_TIMESTAMP
FROM json_each(?1)
WHERE TRUE
ON CONFLICT(route_id) DO UPDATE SET
  adjustment_secs = excluded.adjustment_secs,
  updated_at = CURRENT_TIMESTAMP
