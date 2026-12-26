SELECT
  routes.route_id,
  routes.route_short_name,
  routes.route_long_name,
  COALESCE(adj.adjustment_secs, 0) AS adjustment_secs,
  adj.updated_at
FROM routes
LEFT JOIN route_time_adjustments AS adj
  ON adj.route_id = routes.route_id
ORDER BY routes.route_id
