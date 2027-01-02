use super::*;

#[test]
fn static_schemas_discover_known_tables() {
  assert!(columns("ktmb", "stops").is_some());
  assert!(columns("KTMB", "stops").is_some());
  assert!(columns("ktmb", "STOPS").is_some());
  assert!(columns("KTMB", "STOPS").is_some());
  assert!(columns("ktmb", "unknown_table").is_none());
  assert!(columns("unknown_provider", "stops").is_none());
}

#[test]
fn static_schemas_check_columns() {
  assert!(has_column("ktmb", "stops", "stop_id"));
  assert!(has_column("ktmb", "STOPS", "stop_id"));
  assert!(!has_column("ktmb", "stops", "nonexistent_col"));
  assert!(has_column("ktmb", "trips", "trip_headsign"));
  assert!(!has_column("ktmb", "trips", "shape_id"));
  assert!(has_column("rapid-bus-kl", "trips", "trip_headsign"));
  assert!(has_column("rapid-bus-kl", "frequencies", "trip_id"));
  assert!(!has_column("ktmb", "frequencies", "trip_id"));
  assert!(has_column("intercity-bus", "operators", "operator_id"));
  assert!(has_column("intercity-bus", "stops", "terminal_name"));
  assert!(has_column("intercity-bus", "routes", "origin_stop_id"));
  assert!(has_column("intercity-bus", "route_stops", "offset_mins"));
  assert!(has_column("intercity-bus", "departures", "departure_time"));
  assert!(!has_column("intercity-bus", "stop_times", "departure_time"));
}

#[test]
fn manual_and_timetable_provider_detection_is_case_insensitive() {
  assert!(is_manual("intercity-bus"));
  assert!(is_manual("INTERCITY-BUS"));
  assert!(is_timetable_schema("intercity-bus"));
  assert!(is_timetable_schema("INTERCITY-BUS"));
  assert!(!is_manual("ktmb"));
  assert!(!is_manual("unknown-provider"));
  assert!(!is_timetable_schema("ktmb"));
  assert!(!is_timetable_schema("unknown-provider"));
}

#[test]
fn map_departure_times_detection_matches_providers_toml() {
  assert!(include_map_departure_times("ktmb"));
  assert!(include_map_departure_times("KTMB"));
  assert!(include_map_departure_times("rapid-rail-kl"));
  assert!(include_map_departure_times("RAPID-RAIL-KL"));
  assert!(include_map_departure_times("intercity-bus"));
  assert!(include_map_departure_times("INTERCITY-BUS"));
  for provider in ["mybas-johor", "rapid-bus-kl", "rapid-bus-mrtfeeder", "rapid-bus-penang", "unknown-provider"] {
    assert!(!include_map_departure_times(provider), "{provider}");
  }
}

#[test]
fn route_time_adjustments_detection_matches_provider_schemas() {
  assert!(has_route_time_adjustments("rapid-rail-kl"));
  assert!(has_route_time_adjustments("RAPID-RAIL-KL"));
  for provider in ["ktmb", "mybas-johor", "rapid-bus-kl", "rapid-bus-mrtfeeder", "rapid-bus-penang", "intercity-bus", "unknown-provider"] {
    assert!(!has_route_time_adjustments(provider), "{provider}");
  }
}

#[test]
fn fare_backend_detection_matches_provider_schemas() {
  assert!(has_gtfs_v2_fares("mybas-johor"));
  assert!(has_gtfs_v2_fares("MYBAS-JOHOR"));
  assert!(!has_custom_fares("mybas-johor"));
  assert!(!has_custom_fares("intercity-bus"));
  assert!(!has_gtfs_v2_fares("intercity-bus"));
  for provider in ["ktmb", "rapid-rail-kl", "rapid-bus-kl", "rapid-bus-mrtfeeder", "rapid-bus-penang"] {
    assert!(has_custom_fares(provider), "{provider}");
    assert!(!has_gtfs_v2_fares(provider), "{provider}");
  }
  assert!(!has_custom_fares("unknown-provider"));
}
