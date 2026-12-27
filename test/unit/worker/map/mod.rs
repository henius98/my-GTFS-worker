use super::*;

#[test]
fn coordinates_validates_bounds_and_finiteness() {
  assert_eq!(coordinates(Some(3.1), Some(101.7)), Some([101.7, 3.1]));
  assert_eq!(coordinates(Some(-90.0), Some(180.0)), Some([180.0, -90.0]));
  for (lat, lng) in [(None, Some(101.7)), (Some(90.1), Some(101.7)), (Some(3.1), Some(-180.1)), (Some(f64::NAN), Some(101.7)), (Some(3.1), Some(f64::INFINITY))] {
    assert_eq!(coordinates(lat, lng), None);
  }
}

#[test]
fn parse_params_validates_route_id_and_date() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let today = ServiceDate { yyyymmdd: 20260924, weekday: "thursday" };
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map")?, today, 20, false), Ok(MapParams { operator_id: None, route_ids: Vec::new(), date: today }));
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?route_id=KJL")?, today, 20, false), Ok(MapParams { operator_id: None, route_ids: vec!["KJL".to_owned()], date: today }));
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?route_id=%20KJL%20")?, today, 20, false), Ok(MapParams { operator_id: None, route_ids: vec!["KJL".to_owned()], date: today }));
  assert_eq!(
    parse_params(&Url::parse("https://example.com/ktmb/map?route_id=%20PYL%20,KJL,PYL")?, today, 2, false),
    Ok(MapParams { operator_id: None, route_ids: vec!["KJL".to_owned(), "PYL".to_owned()], date: today })
  );
  assert_eq!(
    parse_params(&Url::parse("https://example.com/ktmb/map?date=2026-09-21&route_id=KJL,AGL")?, today, 20, false),
    Ok(MapParams { operator_id: None, route_ids: vec!["AGL".to_owned(), "KJL".to_owned()], date: ServiceDate { yyyymmdd: 20260921, weekday: "monday" } })
  );
  assert_eq!(
    parse_params(&Url::parse("https://example.com/ktmb/map?date=%2020260927%20")?, today, 20, false),
    Ok(MapParams { operator_id: None, route_ids: Vec::new(), date: ServiceDate { yyyymmdd: 20260927, weekday: "sunday" } })
  );
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?route_id=A,B,C")?, today, 2, false), Err((400, Cow::Owned("Too many route_id values; maximum is 2".to_owned()))));
  let long = "x".repeat(257);
  for query in
    ["?route_id=", "?route_id=%20%20", "?route_id=A,", "?route_id=,A", "?route_id=A,,B", "?route_id=A,%20,B", "?route_id=A&route_id=B", &format!("?route_id={long}"), &format!("?route_id=A,{long}")]
  {
    let url = Url::parse(&format!("https://example.com/ktmb/map{query}"))?;
    assert_eq!(parse_params(&url, today, 20, false), Err((400, Cow::Borrowed("Expected at most one route_id parameter with non-empty comma-separated route IDs"))), "{query}");
  }
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?other=1")?, today, 20, false), Err((400, Cow::Borrowed("Unexpected query parameter; expected route_id and/or date"))));
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?operator_id=cpo")?, today, 20, false), Err((400, Cow::Borrowed("Unexpected query parameter; expected route_id and/or date"))));
  assert_eq!(
    parse_params(&Url::parse("https://example.com/intercity-bus/map?operator_id=%20cpo%20&route_id=R1")?, today, 20, true),
    Ok(MapParams { operator_id: Some("cpo".to_owned()), route_ids: vec!["R1".to_owned()], date: today })
  );
  assert_eq!(parse_params(&Url::parse("https://example.com/intercity-bus/map?operator_id=")?, today, 20, true), Err((400, Cow::Borrowed("Expected at most one non-empty operator_id parameter"))));
  assert_eq!(
    parse_params(&Url::parse("https://example.com/intercity-bus/map?operator_id=a&operator_id=b")?, today, 20, true),
    Err((400, Cow::Borrowed("Expected at most one non-empty operator_id parameter")))
  );
  assert_eq!(parse_params(&Url::parse("https://example.com/ktmb/map?date=2026-09-24&date=2026-09-25")?, today, 20, false), Err((400, Cow::Borrowed("Expected at most one date"))));
  Ok(())
}

#[test]
fn route_cache_key_and_merge_route_features_order_deterministically() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let url = Url::parse("https://example.com/KTMB/map?route_id=R2,R1&date=2026-09-24")?;
  let date = ServiceDate { yyyymmdd: 20260924, weekday: "thursday" };
  assert_eq!(route_cache_key(&url, "KTMB", None, Some("R1"), date), "https://example.com/ktmb/map?route_id=R1&date=20260924");
  assert_eq!(route_cache_key(&url, "KTMB", None, None, date), "https://example.com/ktmb/map?date=20260924");
  assert_eq!(route_cache_key(&url, "intercity-bus", Some("cpo"), Some("R1"), date), "https://example.com/intercity-bus/map?operator_id=cpo&route_id=R1&date=20260924");

  let mut by_route = BTreeMap::new();
  by_route.insert(
    "R2".to_owned(),
    vec![serde_json::json!({"type":"Feature","properties":{"kind":"route","route_id":"R2"}}), serde_json::json!({"type":"Feature","properties":{"kind":"stop","route_id":"R2","stop_id":"S2"}})],
  );
  by_route.insert(
    "R1".to_owned(),
    vec![serde_json::json!({"type":"Feature","properties":{"kind":"route","route_id":"R1"}}), serde_json::json!({"type":"Feature","properties":{"kind":"stop","route_id":"R1","stop_id":"S1"}})],
  );
  let merged = merge_route_features(by_route);
  let summary: Vec<(&str, &str)> = merged.iter().filter_map(|f| Some((f.get("properties")?.get("kind")?.as_str()?, f.get("properties")?.get("route_id")?.as_str()?))).collect();
  assert_eq!(summary, vec![("route", "R1"), ("route", "R2"), ("stop", "R1"), ("stop", "R2")]);
  Ok(())
}

#[test]
fn parse_service_date_calculates_weekday_and_rejects_invalid_dates() {
  for (input, yyyymmdd, weekday) in [
    ("2026-09-21", 20260921, "monday"),
    ("20260922", 20260922, "tuesday"),
    ("2026-09-23", 20260923, "wednesday"),
    ("20260924", 20260924, "thursday"),
    ("2026-09-25", 20260925, "friday"),
    ("20260926", 20260926, "saturday"),
    ("2026-09-27", 20260927, "sunday"),
    ("2024-02-29", 20240229, "thursday"),
  ] {
    assert_eq!(parse_service_date(input), Ok(ServiceDate { yyyymmdd, weekday }), "{input}");
  }
  for invalid in ["", " ", "monday", "2026-9-24", "2026-02-29", "2026-13-01", "0999-01-01", "2026/09/24", "202609241", "2026-09-24T00:00:00Z"] {
    assert_eq!(parse_service_date(invalid), Err((400, "Invalid date; expected YYYY-MM-DD or YYYYMMDD")), "{invalid}");
  }
}

#[test]
fn active_services_cte_renders_calendar_and_exception_variants() {
  let d = ServiceDate { yyyymmdd: 20260921, weekday: "monday" };

  let cal_only = active_services_cte(d, false);
  assert!(cal_only.contains("FROM calendar") && cal_only.contains("monday = 1") && cal_only.contains("20260921"));
  assert!(!cal_only.contains("calendar_dates"));

  let with_exc = active_services_cte(d, true);
  assert!(with_exc.contains("FROM calendar") && with_exc.contains("UNION") && with_exc.contains("exception_type = 2") && with_exc.contains("exception_type = 1"));
}

#[test]
fn collect_paths_groups_direct_and_shared_shapes() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let row_without_route: ShapePoint = serde_json::from_str(r#"{"shape_id":"SH1","lat":3.1,"lng":101.6}"#)?;
  assert!(row_without_route.route_id.is_none());
  assert!(row_without_route.trip_ids_json.is_none());
  let mut shape_routes = BTreeMap::new();
  shape_routes.insert("SH1".to_owned(), vec!["R1".to_owned(), "R2".to_owned()]);
  let paths = collect_paths_by_shape(vec![row_without_route], &shape_routes);
  assert_eq!(paths.get(&("R1".to_owned(), "SH1".to_owned())), Some(&ShapePath { points: vec![[101.6, 3.1]], trip_ids: None }));
  assert_eq!(paths.get(&("R2".to_owned(), "SH1".to_owned())), Some(&ShapePath { points: vec![[101.6, 3.1]], trip_ids: None }));

  // First point has invalid coordinates but carries trip_ids_json; subsequent valid points must still keep sorted trip_ids.
  let rows_with_trips: Vec<ShapePoint> = serde_json::from_str(
    r#"[
      {"route_id":"R2","shape_id":"SH2","trip_ids_json":"[\"T2\",\"T1\"]","lat":99.0,"lng":101.7},
      {"route_id":"R2","shape_id":"SH2","trip_ids_json":null,"lat":3.2,"lng":101.7},
      {"route_id":"R2","shape_id":"SH2","trip_ids_json":null,"lat":3.3,"lng":101.8},
      {"route_id":"R3","shape_id":"SH_BAD","trip_ids_json":"[\"T3\"]","lat":null,"lng":101.7}
    ]"#,
  )?;
  let paths = collect_paths(rows_with_trips)?;
  assert_eq!(paths.get(&("R2".to_owned(), "SH2".to_owned())), Some(&ShapePath { points: vec![[101.7, 3.2], [101.8, 3.3]], trip_ids: Some(vec!["T1".to_owned(), "T2".to_owned()]) }));
  assert!(!paths.contains_key(&("R3".to_owned(), "SH_BAD".to_owned())));

  let routes = HashMap::from([("R2".to_owned(), MapRoute { route_id: "R2".to_owned(), route_short_name: Some("R2".to_owned()), route_long_name: None, route_color: None })]);
  let unfiltered_json = serde_json::to_value(build_features(&routes, paths, BTreeMap::new(), Vec::new()))?;
  assert_eq!(unfiltered_json[0]["properties"]["trip_ids"], serde_json::json!(["T1", "T2"]));

  let filtered_paths = BTreeMap::from([(("R2".to_owned(), "SH2".to_owned()), ShapePath { points: vec![[101.7, 3.2], [101.8, 3.3]], trip_ids: None })]);
  let filtered_json = serde_json::to_value(build_features(&routes, filtered_paths, BTreeMap::new(), Vec::new()))?;
  assert!(filtered_json[0]["properties"].get("trip_ids").is_none());

  let stop: StopPoint = serde_json::from_str(
    r#"{"route_id":"R1","stop_id":"S1","stop_name":"A","lat":3.1,"lng":101.6,"trip_ids_json":"[\"T1\",\"T2\"]","arrival_times":"08:00:00, 08:10:00","departure_times":"08:01:00, 08:12:00"}"#,
  )?;
  assert_eq!(stop.route_id, "R1");
  let stop_features = serde_json::to_value(build_features(&routes, BTreeMap::new(), BTreeMap::new(), vec![stop]))?;
  assert_eq!(stop_features[0]["properties"]["trip_ids"], serde_json::json!(["T1", "T2"]));
  assert_eq!(stop_features[0]["properties"]["arrival_times"], "08:00:00, 08:10:00");
  assert_eq!(stop_features[0]["properties"]["departure_times"], "08:01:00, 08:12:00");
  let filtered_stop: StopPoint = serde_json::from_str(r#"{"route_id":"R1","stop_id":"S1","stop_name":"A","lat":3.1,"lng":101.6,"arrival_times":null}"#)?;
  let filtered_stop_features = serde_json::to_value(build_features(&routes, BTreeMap::new(), BTreeMap::new(), vec![filtered_stop]))?;
  assert!(filtered_stop_features[0]["properties"].get("trip_ids").is_none());
  assert!(filtered_stop_features[0]["properties"].get("departure_times").is_none());
  let seg: StopSegment = serde_json::from_str(r#"{"route_id":"R1","lat":3.1,"lng":101.6,"to_lat":3.2,"to_lng":101.7}"#)?;
  assert_eq!(seg.route_id, "R1");
  Ok(())
}

#[test]
fn stop_sql_builders_toggle_departure_times_columns() {
  let active = active_services_cte(ServiceDate { yyyymmdd: 20260921, weekday: "monday" }, false);

  for (with_dep, without_dep) in [
    (stops_sql(&active, true), stops_sql(&active, false)),
    (stops_by_route_sql(true), stops_by_route_sql(false)),
    (segments_and_stops_sql(&active, true), segments_and_stops_sql(&active, false)),
    (segments_and_stops_by_route_sql(true), segments_and_stops_by_route_sql(false)),
  ] {
    assert!(with_dep.contains("AS departure_times"), "{with_dep}");
    assert!(!with_dep.contains("__DEPARTURE_TIMES_"), "{with_dep}");
    assert!(!without_dep.contains("departure_time"), "{without_dep}");
    assert!(!without_dep.contains("__DEPARTURE_TIMES_"), "{without_dep}");
  }
}

#[test]
fn collect_segments_and_stops_groups_multilinestring_and_splits_stops() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let rows: Vec<SegmentOrStop> = serde_json::from_str(
    r#"[
      {"row_kind":"segment","route_id":"R1","lat":3.1,"lng":101.6,"to_lat":3.2,"to_lng":101.7,"stop_id":null,"stop_name":null,"arrival_times":null},
      {"row_kind":"segment","route_id":"R1","lat":3.2,"lng":101.7,"to_lat":3.3,"to_lng":101.8,"stop_id":null,"stop_name":null,"arrival_times":null},
      {"row_kind":"segment","route_id":"R1","lat":99.0,"lng":101.7,"to_lat":3.3,"to_lng":101.8,"stop_id":null,"stop_name":null,"arrival_times":null},
      {"row_kind":"segment","route_id":"R2","lat":4.0,"lng":102.0,"to_lat":4.1,"to_lng":102.1,"stop_id":null,"stop_name":null,"arrival_times":null},
      {"row_kind":"stop","route_id":"R1","lat":3.1,"lng":101.6,"to_lat":null,"to_lng":null,"stop_id":"S1","stop_name":"First","arrival_times":"08:00:00"}
    ]"#,
  )?;
  let (segments, stops) = collect_segments_and_stops(rows);
  assert_eq!(segments.get("R1"), Some(&vec![[[101.6, 3.1], [101.7, 3.2]], [[101.7, 3.2], [101.8, 3.3]]]));
  assert_eq!(segments.get("R2"), Some(&vec![[[102.0, 4.0], [102.1, 4.1]]]));
  assert_eq!(stops.len(), 1);
  assert_eq!(stops[0].route_id, "R1");
  assert_eq!(stops[0].stop_id, "S1");
  assert_eq!(stops[0].arrival_times.as_deref(), Some("08:00:00"));

  let feature = Feature {
    kind: "Feature",
    geometry: Geometry::MultiLineString(segments.get("R1").cloned().unwrap_or_default()),
    properties: FeatureProperties::SegmentRoute {
      operator_id: None,
      route_id: "R1".to_owned(),
      geometry_source: "stop_sequence",
      route_short_name: Some("101"),
      route_long_name: None,
      route_color: Some("112233"),
    },
  };
  let json = serde_json::to_value(&feature)?;
  assert_eq!(json["geometry"]["type"], "MultiLineString");
  assert_eq!(json["geometry"]["coordinates"], serde_json::json!([[[101.6, 3.1], [101.7, 3.2]], [[101.7, 3.2], [101.8, 3.3]]]));
  assert_eq!(json["properties"]["kind"], "route");
  assert_eq!(json["properties"]["route_id"], "R1");
  assert_eq!(json["properties"]["geometry_source"], "stop_sequence");
  assert!(json["properties"].get("from_stop_id").is_none());
  assert!(json["properties"].get("to_stop_id").is_none());
  Ok(())
}

#[test]
fn seconds_until_next_expire_time_targets_upcoming_time_in_local_timezone() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let parse = |rfc3339: &str, tz: Tz| -> std::result::Result<DateTime<Tz>, chrono::ParseError> { Ok(DateTime::parse_from_rfc3339(rfc3339)?.with_timezone(&tz)) };
  let time = |h: u32, m: u32| -> std::result::Result<NaiveTime, &'static str> { NaiveTime::from_hms_opt(h, m, 0).ok_or("invalid test time") };

  let kl = chrono_tz::Asia::Kuala_Lumpur;
  let five_am = time(5, 0)?;
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T00:00:00+08:00", kl)?, five_am), 5 * 3600);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T04:59:59+08:00", kl)?, five_am), 1);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T04:59:59.500+08:00", kl)?, five_am), 0);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T05:00:00+08:00", kl)?, five_am), 24 * 3600);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T00:00:00Z", kl)?, five_am), 21 * 3600);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T23:59:59+08:00", kl)?, five_am), 5 * 3600 + 1);
  assert_eq!(map_cache_control(parse("2026-09-24T00:00:00Z", kl)?, five_am), "public, max-age=75600, immutable");

  let five_thirty = time(5, 30)?;
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T05:29:59+08:00", kl)?, five_thirty), 1);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T05:30:00+08:00", kl)?, five_thirty), 24 * 3600);

  let midnight = time(0, 0)?;
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T00:00:00+08:00", kl)?, midnight), 24 * 3600);
  assert_eq!(seconds_until_next_expire_time(parse("2026-09-24T23:59:59+08:00", kl)?, midnight), 1);

  let ny = chrono_tz::America::New_York;
  assert_eq!(seconds_until_next_expire_time(parse("2026-03-07T08:00:00-05:00", ny)?, five_am), 20 * 3600);
  assert_eq!(seconds_until_next_expire_time(parse("2026-10-31T08:00:00-04:00", ny)?, five_am), 22 * 3600);
  // DST spring-forward gap across 02:30 steps forward by one hour to 03:30 EDT.
  assert_eq!(seconds_until_next_expire_time(parse("2026-03-08T01:30:00-05:00", ny)?, time(2, 30)?), 3600);
  // DST fall-back fold at 01:30 picks the second 01:30 EST when already past the first.
  assert_eq!(seconds_until_next_expire_time(parse("2026-11-01T01:15:00-05:00", ny)?, time(1, 30)?), 15 * 60);
  Ok(())
}

#[test]
fn timetable_time_arithmetic_and_feature_builder_compute_times_and_skip_unmapped_stops() -> std::result::Result<(), Box<dyn std::error::Error>> {
  assert_eq!(timetable::add_minutes_to_time("06:00:00", 75), Some("07:15:00".to_owned()));
  assert_eq!(timetable::add_minutes_to_time("23:30:00", 90), Some("25:00:00".to_owned()));
  assert_eq!(timetable::add_minutes_to_time("06:00:00", -5), None);
  assert_eq!(timetable::add_minutes_to_time("bad", 10), None);

  let routes = vec![timetable::TimetableRouteRow {
    operator_id: "cpo".into(),
    route_id: "bentong-pekeliling".into(),
    route_short_name: None,
    route_long_name: Some("Bentong -> Pekeliling".into()),
    route_color: Some("E51B24".into()),
    duration_mins: Some(75),
    has_active_departures: 1,
  }];
  let route_stops = vec![
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "bentong-pekeliling".into(),
      stop_sequence: 1,
      stop_id: "bentong".into(),
      offset_mins: Some(0),
      stop_name: Some("Bentong".into()),
      lat: Some(3.522),
      lng: Some(101.908),
    },
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "bentong-pekeliling".into(),
      stop_sequence: 2,
      stop_id: "karak".into(),
      offset_mins: Some(25),
      stop_name: Some("Karak".into()),
      lat: None,
      lng: None,
    },
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "bentong-pekeliling".into(),
      stop_sequence: 3,
      stop_id: "pekeliling".into(),
      offset_mins: None,
      stop_name: Some("Pekeliling".into()),
      lat: Some(3.172),
      lng: Some(101.698),
    },
  ];
  let departures = vec![
    timetable::TimetableDepartureRow {
      operator_id: "cpo".into(),
      route_id: "bentong-pekeliling".into(),
      departure_id: "d1".into(),
      departure_time: "06:00:00".into(),
      arrival_time: None,
      duration_mins: None,
    },
    timetable::TimetableDepartureRow {
      operator_id: "cpo".into(),
      route_id: "bentong-pekeliling".into(),
      departure_id: "d2".into(),
      departure_time: "13:00:00".into(),
      arrival_time: Some("14:30:00".into()),
      duration_mins: Some(90),
    },
  ];

  let features = serde_json::to_value(timetable::build_timetable_features(&routes, route_stops, departures, true, true))?;
  let arr = features.as_array().ok_or("expected array")?;
  assert_eq!(arr.len(), 3); // 1 route + 2 mappable stops (karak skipped)
  assert_eq!(arr[0]["properties"]["operator_id"], "cpo");
  assert_eq!(arr[0]["geometry"]["coordinates"], serde_json::json!([[[101.908, 3.522], [101.698, 3.172]]]));
  assert_eq!(arr[1]["properties"]["stop_id"], "bentong");
  assert_eq!(arr[1]["properties"]["departure_times"], "06:00:00, 13:00:00");
  assert_eq!(arr[2]["properties"]["stop_id"], "pekeliling");
  assert_eq!(arr[2]["properties"]["arrival_times"], "07:15:00, 14:30:00");
  assert_eq!(arr[2]["properties"]["departure_times"], "07:15:00, 14:30:00");
  assert_eq!(arr[2]["properties"]["trip_ids"], serde_json::json!(["d1", "d2"]));

  // When only one departure has an arrival time (no route/departure duration), trip_ids stays aligned 1-to-1.
  let no_dur_routes = vec![timetable::TimetableRouteRow {
    operator_id: "cpo".into(),
    route_id: "r1".into(),
    route_short_name: None,
    route_long_name: Some("R1".into()),
    route_color: None,
    duration_mins: None,
    has_active_departures: 1,
  }];
  let no_dur_stops = vec![
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "r1".into(),
      stop_sequence: 1,
      stop_id: "a".into(),
      offset_mins: None,
      stop_name: Some("A".into()),
      lat: Some(3.1),
      lng: Some(101.6),
    },
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "r1".into(),
      stop_sequence: 2,
      stop_id: "mid".into(),
      offset_mins: None,
      stop_name: Some("Mid".into()),
      lat: Some(3.2),
      lng: Some(101.7),
    },
    timetable::TimetableRouteStopRow {
      operator_id: "cpo".into(),
      route_id: "r1".into(),
      stop_sequence: 3,
      stop_id: "b".into(),
      offset_mins: None,
      stop_name: Some("B".into()),
      lat: Some(3.3),
      lng: Some(101.8),
    },
  ];
  let partial_deps = vec![
    timetable::TimetableDepartureRow { operator_id: "cpo".into(), route_id: "r1".into(), departure_id: "morning".into(), departure_time: "06:00:00".into(), arrival_time: None, duration_mins: None },
    timetable::TimetableDepartureRow {
      operator_id: "cpo".into(),
      route_id: "r1".into(),
      departure_id: "afternoon".into(),
      departure_time: "13:00:00".into(),
      arrival_time: Some("14:25:00".into()),
      duration_mins: None,
    },
  ];
  let partial = serde_json::to_value(timetable::build_timetable_features(&no_dur_routes, no_dur_stops, partial_deps, true, true))?;
  let partial_arr = partial.as_array().ok_or("expected array")?;
  assert!(partial_arr[2]["properties"].get("trip_ids").is_none()); // mid has no times -> no trip_ids
  assert_eq!(partial_arr[2]["properties"]["arrival_times"], serde_json::Value::Null);
  assert_eq!(partial_arr[3]["properties"]["arrival_times"], "14:25:00");
  assert_eq!(partial_arr[3]["properties"]["trip_ids"], serde_json::json!(["afternoon"]));

  assert_eq!(timetable::render_filter_clause("routes", false, false, false), "");
  assert_eq!(timetable::render_filter_clause("routes", true, false, false), "WHERE routes.operator_id = ?1");
  assert_eq!(timetable::render_filter_clause("routes", false, true, false), "WHERE routes.route_id IN (SELECT value FROM json_each(?1))");
  assert_eq!(timetable::render_filter_clause("departures", true, true, true), "  AND departures.operator_id = ?1\n  AND departures.route_id IN (SELECT value FROM json_each(?2))");
  Ok(())
}
