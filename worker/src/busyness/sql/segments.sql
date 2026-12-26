SELECT
  seg.route_id,
  seg.direction_id,
  seg.stop_sequence,
  seg.from_stop_id,
  fs.stop_name AS from_stop_name,
  fs.stop_lat AS from_stop_lat,
  fs.stop_lon AS from_stop_lon,
  seg.to_stop_id,
  ts.stop_name AS to_stop_name,
  ts.stop_lat AS to_stop_lat,
  ts.stop_lon AS to_stop_lon,
  seg.direction_headsign,
  seg.busy_level,
  seg.busy_score,
  seg.route_busy_score,
  seg.avg_daily_onboard_30d,
  seg.avg_daily_onboard_90d,
  seg.avg_train_load_30d,
  seg.avg_train_load_90d,
  seg.utilization_pct,
  seg.sample_days_30d,
  seg.sample_days_90d,
  seg.data_as_of
FROM segment_busyness AS seg
LEFT JOIN stops AS fs ON fs.stop_id = seg.from_stop_id
LEFT JOIN stops AS ts ON ts.stop_id = seg.to_stop_id
WHERE seg.day_scope = ?1__EXTRA_FILTERS__
ORDER BY __ORDER_BY__
