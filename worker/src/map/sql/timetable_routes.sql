SELECT
  routes.operator_id,
  routes.route_id,
  routes.route_short_name,
  routes.route_long_name,
  routes.route_color,
  routes.duration_mins,
  EXISTS (
    SELECT 1
    FROM departures
    WHERE departures.operator_id = routes.operator_id
      AND departures.route_id = routes.route_id
      AND departures.__WEEKDAY__ = 1
      AND departures.start_date <= __DATE__
      AND departures.end_date >= __DATE__
  ) AS has_active_departures
FROM routes
__FILTER_CLAUSE__
ORDER BY routes.operator_id, routes.route_id
