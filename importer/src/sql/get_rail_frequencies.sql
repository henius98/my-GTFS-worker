WITH active_calendar AS (
  SELECT *
  FROM calendar
  WHERE start_date <= ?1
    AND end_date >= ?1
),
effective_calendar AS (
  SELECT * FROM active_calendar
  UNION ALL
  SELECT * FROM calendar
  WHERE NOT EXISTS (SELECT 1 FROM active_calendar)
)
SELECT
  t.route_id,
  t.direction_id,
  c.monday,
  c.tuesday,
  c.wednesday,
  c.thursday,
  c.friday,
  c.saturday,
  c.sunday,
  f.start_time,
  f.end_time,
  f.headway_secs
FROM frequencies AS f
JOIN trips AS t ON t.trip_id = f.trip_id
JOIN effective_calendar AS c ON c.service_id = t.service_id
WHERE f.headway_secs > 0
ORDER BY t.route_id, t.direction_id, t.service_id, f.start_time
