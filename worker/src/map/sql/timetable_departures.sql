SELECT
  departures.operator_id,
  departures.route_id,
  departures.departure_id,
  departures.departure_time,
  departures.arrival_time,
  departures.duration_mins
FROM departures
WHERE departures.__WEEKDAY__ = 1
  AND departures.start_date <= __DATE__
  AND departures.end_date >= __DATE__
__AND_FILTER_CLAUSE__
ORDER BY departures.operator_id, departures.route_id, departures.departure_time, departures.departure_id
