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
  assert!(!has_column("ktmb", "trips", "trip_headsign"));
  assert!(has_column("rapid-bus-kl", "trips", "trip_headsign"));
  assert!(has_column("rapid-bus-kl", "frequencies", "trip_id"));
  assert!(!has_column("ktmb", "frequencies", "trip_id"));
  assert!(has_column("central-pahang-omnibus", "stop_times", "departure_time"));
}

#[test]
fn manual_provider_detection_is_case_insensitive() {
  assert!(is_manual("central-pahang-omnibus"));
  assert!(is_manual("CENTRAL-PAHANG-OMNIBUS"));
  assert!(!is_manual("ktmb"));
  assert!(!is_manual("unknown-provider"));
}

#[test]
fn map_departure_times_detection_matches_providers_toml() {
  assert!(include_map_departure_times("ktmb"));
  assert!(include_map_departure_times("KTMB"));
  assert!(include_map_departure_times("rapid-rail-kl"));
  assert!(include_map_departure_times("RAPID-RAIL-KL"));
  for provider in ["mybas-johor", "rapid-bus-kl", "rapid-bus-mrtfeeder", "rapid-bus-penang", "central-pahang-omnibus", "unknown-provider"] {
    assert!(!include_map_departure_times(provider), "{provider}");
  }
}

#[test]
fn route_time_adjustments_detection_matches_provider_schemas() {
  assert!(has_route_time_adjustments("rapid-rail-kl"));
  assert!(has_route_time_adjustments("RAPID-RAIL-KL"));
  for provider in ["ktmb", "mybas-johor", "rapid-bus-kl", "rapid-bus-mrtfeeder", "rapid-bus-penang", "central-pahang-omnibus", "unknown-provider"] {
    assert!(!has_route_time_adjustments(provider), "{provider}");
  }
}
