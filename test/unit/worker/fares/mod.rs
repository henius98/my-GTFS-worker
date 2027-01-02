use std::collections::{BTreeMap, BTreeSet};

use worker::Url;

use super::custom::{CustomFareRow, CustomFaresUploadPayload, UploadError, UploadMode, normalize_upload, resolve_custom_fares};
use super::timetable::{TimetableDepartureRow, TimetableRouteRow, TimetableRouteStopRow, compute_timetable_fares};
use super::{FareBackend, FaresParams, canonical_cache_key, parse_params, round_currency};

fn sample_url(query: &str) -> Result<Url, Box<dyn std::error::Error>> {
  let suffix = if query.is_empty() { String::new() } else { format!("?{query}") };
  Ok(Url::parse(&format!("https://example.com/rapid-rail-kl/fares{suffix}"))?)
}

#[test]
fn parse_params_validates_selectors_and_canonical_cache_keys() -> Result<(), Box<dyn std::error::Error>> {
  assert!(parse_params(&sample_url("")?, 20, FareBackend::GtfsV2).is_err());
  assert!(parse_params(&sample_url("")?, 20, FareBackend::Custom).is_ok());
  assert!(parse_params(&sample_url("")?, 20, FareBackend::Timetable).is_ok());

  assert!(parse_params(&sample_url("operator_id=op1")?, 20, FareBackend::Custom).is_err());
  assert!(parse_params(&sample_url("date=2026-09-24")?, 20, FareBackend::GtfsV2).is_err());

  let parsed = parse_params(&sample_url("from_stop_id=KJ15,KJ10&to_stop_id=KG16&rider_category=Adult,CONCESSION&fare_media=Cashless")?, 20, FareBackend::Custom)
    .map_err(|(code, msg)| format!("unexpected parse error {code}: {msg}"))?;
  assert_eq!(parsed.from_stop_ids, vec!["KJ10", "KJ15"]);
  assert_eq!(parsed.to_stop_ids, vec!["KG16"]);
  assert_eq!(parsed.rider_categories, vec!["adult", "concession"]);
  assert_eq!(parsed.fare_media, vec!["cashless"]);

  let key_a = canonical_cache_key(&sample_url("")?, "Rapid-Rail-KL", &parsed);
  let parsed_reordered = parse_params(&sample_url("fare_media=cashless&rider_category=concession,ADULT&to_stop_id=KG16&from_stop_id=KJ10,KJ15")?, 20, FareBackend::Custom)
    .map_err(|(code, msg)| format!("unexpected parse error {code}: {msg}"))?;
  let key_b = canonical_cache_key(&sample_url("")?, "rapid-rail-kl", &parsed_reordered);
  assert_eq!(key_a, key_b);
  Ok(())
}

#[test]
fn compute_timetable_fares_handles_origin_dest_and_intermediate_subtraction() {
  let routes = vec![TimetableRouteRow {
    operator_id: "op1".into(),
    route_id: "r1".into(),
    origin_stop_id: Some("bentong".into()),
    destination_stop_id: Some("pekeliling".into()),
    fare: Some(10.0),
    currency: Some("MYR".into()),
  }];
  let stops = vec![
    TimetableRouteStopRow { operator_id: "op1".into(), route_id: "r1".into(), stop_sequence: 1, stop_id: "bentong".into(), fare_from_origin: Some(0.0) },
    TimetableRouteStopRow { operator_id: "op1".into(), route_id: "r1".into(), stop_sequence: 2, stop_id: "karak".into(), fare_from_origin: Some(4.5) },
    TimetableRouteStopRow { operator_id: "op1".into(), route_id: "r1".into(), stop_sequence: 3, stop_id: "gombak".into(), fare_from_origin: Some(8.0) },
    TimetableRouteStopRow { operator_id: "op1".into(), route_id: "r1".into(), stop_sequence: 4, stop_id: "pekeliling".into(), fare_from_origin: Some(10.0) },
  ];
  let deps = vec![
    TimetableDepartureRow { operator_id: "op1".into(), route_id: "r1".into(), fare: Some(10.0), currency: Some("MYR".into()), bus_type: Some("Standard".into()) },
    TimetableDepartureRow { operator_id: "op1".into(), route_id: "r1".into(), fare: Some(12.5), currency: Some("MYR".into()), bus_type: Some("Executive".into()) },
  ];

  // Full origin -> destination returns both bus_type departure fares.
  let od_params =
    FaresParams { from_stop_ids: vec!["bentong".into()], to_stop_ids: vec!["pekeliling".into()], route_ids: vec![], rider_categories: vec![], fare_media: vec![], operator_id: None, date: None };
  let od_fares = compute_timetable_fares(&routes, &stops, &deps, &od_params, 100);
  assert_eq!(od_fares.len(), 2);
  assert_eq!(od_fares[0].bus_type.as_deref(), Some("Executive"));
  assert_eq!(od_fares[0].amount, 12.5);
  assert_eq!(od_fares[1].bus_type.as_deref(), Some("Standard"));
  assert_eq!(od_fares[1].amount, 10.0);

  // Intermediate stop pair karak -> gombak computes 8.0 - 4.5 = 3.5.
  let mid_params = FaresParams { from_stop_ids: vec!["karak".into()], to_stop_ids: vec!["gombak".into()], ..od_params.clone() };
  let mid_fares = compute_timetable_fares(&routes, &stops, &deps, &mid_params, 100);
  assert_eq!(mid_fares.len(), 1);
  assert_eq!(mid_fares[0].amount, 3.5);
  assert_eq!(mid_fares[0].bus_type, None);

  // Reverse direction gombak -> karak returns empty.
  let rev_params = FaresParams { from_stop_ids: vec!["gombak".into()], to_stop_ids: vec!["karak".into()], ..od_params };
  assert!(compute_timetable_fares(&routes, &stops, &deps, &rev_params, 100).is_empty());
}

fn custom_row(route: &str, from: &str, to: &str, amount: f64) -> CustomFareRow {
  CustomFareRow {
    from_stop_id: from.into(),
    to_stop_id: to.into(),
    route_id: route.into(),
    rider_category_id: "adult".into(),
    rider_category_name: Some("Adult".into()),
    is_default_fare_category: Some(1),
    fare_media_id: "cashless".into(),
    fare_media_name: Some("Cashless".into()),
    fare_media_type: Some(2),
    amount,
    currency: "MYR".into(),
  }
}

#[test]
fn resolve_custom_fares_enforces_specificity_and_stop_connectivity() {
  let rows = vec![
    custom_row("", "", "", 1.0),         // tier 1: network_flat
    custom_row("BET1", "", "", 3.0),     // tier 2: route_flat
    custom_row("", "S1", "S2", 2.0),     // tier 3: network_od
    custom_row("BET1", "S1", "S2", 4.5), // tier 4: route_od
  ];
  let valid_from = BTreeSet::from(["S1".to_owned()]);
  let valid_to = BTreeSet::from(["S2".to_owned()]);
  let valid_routes = BTreeSet::from(["BET1".to_owned(), "U1".to_owned()]);
  let mut connecting = BTreeMap::new();
  connecting.insert(("S1".to_owned(), "S2".to_owned()), BTreeSet::from(["BET1".to_owned(), "U1".to_owned()]));

  // BET1 gets tier 4 (4.5), U1 gets tier 3 (2.0) over tier 1 (1.0).
  let params = FaresParams {
    from_stop_ids: vec!["S1".into()],
    to_stop_ids: vec!["S2".into()],
    route_ids: vec!["BET1".into(), "U1".into()],
    rider_categories: vec![],
    fare_media: vec![],
    operator_id: None,
    date: None,
  };
  let resolved = resolve_custom_fares(&rows, &params, &valid_from, &valid_to, &valid_routes, &connecting, 100);
  assert_eq!(resolved.len(), 2);
  assert_eq!(resolved[0].route_id.as_deref(), Some("BET1"));
  assert_eq!(resolved[0].amount, 4.5);
  assert_eq!(resolved[1].route_id.as_deref(), Some("U1"));
  assert_eq!(resolved[1].amount, 2.0);

  // Route-flat rule must NOT match an unconnected stop pair when connecting_routes is empty.
  let flat_only = vec![custom_row("BET1", "", "", 3.0)];
  let empty_connecting = BTreeMap::new();
  let bet1_only = BTreeSet::from(["BET1".to_owned()]);
  let unconnected = resolve_custom_fares(&flat_only, &FaresParams { route_ids: vec!["BET1".into()], ..params }, &valid_from, &valid_to, &bet1_only, &empty_connecting, 100);
  assert!(unconnected.is_empty());
}

#[test]
fn normalize_upload_validates_modes_bounds_pairs_and_duplicates() -> Result<(), Box<dyn std::error::Error>> {
  let empty_upsert: CustomFaresUploadPayload = serde_json::from_str(r#"{}"#)?;
  assert!(matches!(normalize_upload(empty_upsert, 100), Err(UploadError::BadRequest(_))));

  let half_od: CustomFaresUploadPayload = serde_json::from_str(r#"{"fares":[{"from_stop_id":"KJ10","amount":2.0}]}"#)?;
  assert!(matches!(normalize_upload(half_od, 100), Err(UploadError::BadRequest(_))));

  let null_in_replace: CustomFaresUploadPayload = serde_json::from_str(r#"{"mode":"replace","fares":[{"amount":null}]}"#)?;
  assert!(matches!(normalize_upload(null_in_replace, 100), Err(UploadError::BadRequest(_))));

  let too_many: CustomFaresUploadPayload = serde_json::from_str(r#"{"fares":[{"amount":1.0},{"route_id":"U1","amount":2.0}]}"#)?;
  assert!(matches!(normalize_upload(too_many, 1), Err(UploadError::PayloadTooLarge(_))));

  let valid: CustomFaresUploadPayload = serde_json::from_str(
    r#"{
      "mode": "upsert",
      "clear_route_ids": ["U1"],
      "rider_categories": [{"id": "adult", "name": "Adult", "is_default": true}],
      "fare_media": [{"id": "cashless", "name": "TnG", "type": 2}],
      "fares": [
        {"from_stop_id": "KJ10", "to_stop_id": "KJ15", "rider_category": "adult", "fare_media": "cashless", "amount": 2.104},
        {"from_stop_id": "KJ10", "to_stop_id": "KJ14", "rider_category": "adult", "fare_media": "cash", "amount": null}
      ]
    }"#,
  )?;
  let normalized = normalize_upload(valid, 100).map_err(|err| format!("unexpected upload error: {err:?}"))?;
  assert_eq!(normalized.mode, UploadMode::Upsert);
  assert_eq!(normalized.upserts.len(), 1);
  assert_eq!(normalized.upserts[0].amount, 2.1);
  assert_eq!(normalized.deletes.len(), 1);
  assert_eq!(normalized.referenced_stop_ids, BTreeSet::from(["KJ10".to_owned(), "KJ15".to_owned()]));
  assert_eq!(round_currency(8.0 - 4.500000000000001), 3.5);
  Ok(())
}
