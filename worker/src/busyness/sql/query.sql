SELECT
  sb.stop_id,
  s.stop_name,
  COALESCE(sb.route_id, s.route_id) AS route_id,
  s.stop_lat,
  s.stop_lon,
  sb.source_station_code,
  sb.busy_level,
  sb.busy_score,
  sb.avg_daily_entries_30d,
  sb.avg_daily_exits_30d,
  sb.avg_daily_total_30d,
  sb.avg_daily_transfers_30d,
  sb.avg_daily_entries_90d,
  sb.avg_daily_exits_90d,
  sb.avg_daily_total_90d,
  sb.avg_daily_transfers_90d,
  sb.sample_days_30d,
  sb.sample_days_90d,
  sb.data_as_of
FROM station_busyness AS sb
LEFT JOIN stops AS s ON s.stop_id = sb.stop_id
WHERE sb.day_scope = ?1__EXTRA_FILTERS__
ORDER BY sb.busy_score DESC, (sb.avg_daily_total_90d + sb.avg_daily_transfers_90d) DESC, sb.stop_id ASC
