pub(crate) fn render_stops_sql(template: &str, active_services: &str, include_departure_times: bool) -> String {
  let (agg, select) = if include_departure_times {
    (",\n      GROUP_CONCAT(stop_times.departure_time, ', ' ORDER BY stop_times.trip_id, stop_times.stop_sequence) AS departure_times", ",\n  route_stops.departure_times")
  } else {
    ("", "")
  };
  template.replace("__ACTIVE_SERVICES__", active_services).replace("__DEPARTURE_TIMES_AGG__", agg).replace("__DEPARTURE_TIMES_SELECT__", select)
}

pub(crate) fn render_stops_by_route_sql(template: &str, include_departure_times: bool) -> String {
  let (agg, select) = if include_departure_times { (",\n      GROUP_CONCAT(stop_times.departure_time, ', ') AS departure_times", ",\n  trip_stop_times.departure_times") } else { ("", "") };
  template.replace("__DEPARTURE_TIMES_AGG__", agg).replace("__DEPARTURE_TIMES_SELECT__", select)
}

pub(crate) fn render_segments_and_stops_sql(template: &str, active_services: &str, include_departure_times: bool) -> String {
  let (col, agg, null_col, select) = if include_departure_times {
    (
      "\n      stop_times.departure_time,",
      ",\n      GROUP_CONCAT(departure_time, ', ' ORDER BY trip_id, stop_sequence) AS departure_times",
      ",\n  NULL AS departure_times",
      ",\n  route_stops.departure_times",
    )
  } else {
    ("", "", "", "")
  };
  template
    .replace("__ACTIVE_SERVICES__", active_services)
    .replace("__DEPARTURE_TIMES_COL__", col)
    .replace("__DEPARTURE_TIMES_AGG__", agg)
    .replace("__DEPARTURE_TIMES_NULL__", null_col)
    .replace("__DEPARTURE_TIMES_SELECT__", select)
}

pub(crate) fn render_segments_and_stops_by_route_sql(template: &str, include_departure_times: bool) -> String {
  let (col, agg, null_col, select) = if include_departure_times {
    ("\n      stop_times.departure_time,", ",\n      GROUP_CONCAT(departure_time, ', ') AS departure_times", ",\n  NULL AS departure_times", ",\n  route_stops.departure_times")
  } else {
    ("", "", "", "")
  };
  template
    .replace("__DEPARTURE_TIMES_COL__", col)
    .replace("__DEPARTURE_TIMES_AGG__", agg)
    .replace("__DEPARTURE_TIMES_NULL__", null_col)
    .replace("__DEPARTURE_TIMES_SELECT__", select)
}
