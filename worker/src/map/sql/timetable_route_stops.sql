SELECT
  route_stops.operator_id,
  route_stops.route_id,
  route_stops.stop_sequence,
  route_stops.stop_id,
  route_stops.offset_mins,
  stops.stop_name,
  stops.stop_lat AS lat,
  stops.stop_lon AS lng
FROM route_stops
LEFT JOIN stops ON stops.stop_id = route_stops.stop_id
__FILTER_CLAUSE__
ORDER BY route_stops.operator_id, route_stops.route_id, route_stops.stop_sequence
