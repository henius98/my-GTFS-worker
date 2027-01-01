use super::*;

#[test]
fn parses_calendar_dates_in_iso_and_gtfs_formats() {
  assert_eq!(parse_calendar_date("2026-08-15"), Ok(20260815));
  assert_eq!(parse_calendar_date(" 20260815 "), Ok(20260815));
  assert!(parse_calendar_date("2026-02-30").is_err());
  assert!(parse_calendar_date("15/8/26").is_err());
  assert!(parse_calendar_date("").is_err());
}

#[test]
fn parses_weekdays_with_fallback() {
  assert_eq!(parse_days(None, [true; 7]), Ok([true; 7]));
  let days = vec!["Mon".into(), "friday".into(), "SUN".into()];
  assert_eq!(parse_days(Some(&days), [true; 7]), Ok([true, false, false, false, true, false, true]));
  assert_eq!(parse_days(Some(&[]), [true; 7]), Ok([false; 7]));
  assert!(parse_days(Some(&["funday".into()]), [true; 7]).is_err());
}

#[test]
fn parses_24h_and_12h_departure_times() {
  assert_eq!(parse_departure_time("6.00AM"), Ok("06:00:00".into()));
  assert_eq!(parse_departure_time("12.00AM"), Ok("00:00:00".into()));
  assert_eq!(parse_departure_time("12.40PM"), Ok("12:40:00".into()));
  assert_eq!(parse_departure_time("1.00PM"), Ok("13:00:00".into()));
  assert_eq!(parse_departure_time("7:30 pm"), Ok("19:30:00".into()));
  assert_eq!(parse_departure_time("6:05"), Ok("06:05:00".into()));
  assert_eq!(parse_departure_time("06:05:10"), Ok("06:05:10".into()));
  assert_eq!(parse_departure_time("24:30"), Ok("24:30:00".into()));
  assert_eq!(parse_departure_time("25:15:05"), Ok("25:15:05".into()));

  for bad in ["", "0.00AM", "13.00PM", "6.00", "06:60", "06:00:60", "100:00", "6:00.00AM", "noon"] {
    assert!(parse_departure_time(bad).is_err(), "{bad}");
  }
}

#[test]
fn normalizes_shorthand_and_rich_timetable_with_cascading_defaults() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let payload: SchedulePayload = serde_json::from_str(
    r##"{
      "operator": {
        "id": "central-pahang-omnibus",
        "name": "Central Pahang Omnibus",
        "phone": "+609-2221234",
        "notes": "Stage & intercity bus"
      },
      "effective_date": "2026-08-15",
      "stops": [
        { "id": "bentong", "name": "Bentong", "lat": 3.522, "lon": 101.908, "terminal_name": "Bentong Terminal", "platform": "Bay 1" },
        { "id": "karak", "name": "Karak" },
        { "id": "pekeliling", "name": "Pekeliling", "lat": 3.172, "lon": 101.698 }
      ],
      "routes": [
        {
          "id": "bentong-pekeliling",
          "name": "Bentong -> Pekeliling",
          "color": "#E51B24",
          "duration_mins": 75,
          "fare": 10.0,
          "bus_type": "Express",
          "stops": [
            { "stop_id": "bentong", "offset_mins": 0, "fare_from_origin": 0.0 },
            { "stop_id": "karak", "offset_mins": 25, "fare_from_origin": 4.5, "notes": "Pick-up only" },
            "pekeliling"
          ],
          "departures": [
            "6.00AM",
            {
              "id": "fri-special",
              "time": "1.00PM",
              "arrival_time": "2.25PM",
              "days": ["fri", "sat", "sun"],
              "fare": 12.5,
              "platform": "Bay 3",
              "notes": "Weekend extra trip"
            }
          ]
        }
      ]
    }"##,
  )?;

  let schedule = normalize_schedule(payload, 5_000).map_err(|err| format!("{err:?}"))?;
  assert_eq!(schedule.operator.operator_id, "central-pahang-omnibus");
  assert_eq!(schedule.operator.operator_name, "Central Pahang Omnibus");
  assert_eq!(schedule.operator.phone.as_deref(), Some("+609-2221234"));
  assert_eq!(schedule.stops.len(), 3);
  assert_eq!(schedule.stops[0].terminal_name.as_deref(), Some("Bentong Terminal"));
  assert_eq!(schedule.stops[1].stop_lat, None);

  assert_eq!(schedule.routes.len(), 1);
  assert_eq!(schedule.routes[0].origin_stop_id.as_deref(), Some("bentong"));
  assert_eq!(schedule.routes[0].destination_stop_id.as_deref(), Some("pekeliling"));
  assert_eq!(schedule.routes[0].route_color.as_deref(), Some("E51B24"));
  assert_eq!(schedule.routes[0].currency.as_deref(), Some("MYR"));

  assert_eq!(schedule.route_stops.len(), 3);
  assert_eq!(schedule.route_stops[1].offset_mins, Some(25));
  assert_eq!(schedule.route_stops[1].fare_from_origin, Some(4.5));
  assert_eq!(schedule.route_stops[2].stop_id, "pekeliling");
  assert_eq!(schedule.route_stops[2].stop_sequence, 3);

  assert_eq!(schedule.departures.len(), 2);
  assert_eq!(schedule.departures[0].departure_id, "bentong-pekeliling-0001");
  assert_eq!(schedule.departures[0].departure_time, "06:00:00");
  assert_eq!(schedule.departures[0].duration_mins, Some(75));
  assert_eq!(schedule.departures[0].fare, Some(10.0));
  assert_eq!(schedule.departures[0].currency.as_deref(), Some("MYR"));
  assert_eq!(schedule.departures[0].bus_type.as_deref(), Some("Express"));
  assert_eq!(schedule.departures[0].days, [true; 7]);
  assert_eq!(schedule.departures[0].start_date, 20260815);
  assert_eq!(schedule.departures[0].end_date, 20991231);

  assert_eq!(schedule.departures[1].departure_id, "fri-special");
  assert_eq!(schedule.departures[1].departure_time, "13:00:00");
  assert_eq!(schedule.departures[1].arrival_time.as_deref(), Some("14:25:00"));
  assert_eq!(schedule.departures[1].days, [false, false, false, false, true, true, true]);
  assert_eq!(schedule.departures[1].fare, Some(12.5));
  assert_eq!(schedule.departures[1].platform.as_deref(), Some("Bay 3"));
  assert_eq!(schedule.departures[1].notes.as_deref(), Some("Weekend extra trip"));
  Ok(())
}

#[test]
fn validates_operator_dates_coords_fares_duplicates_and_row_overflow() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let empty_op: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "   " } }"#)?;
  assert!(matches!(normalize_schedule(empty_op, 5_000), Err(ScheduleError::BadRequest(_))));

  let bad_dates: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "effective_date": "2026-09-01", "end_date": "2026-08-01" }"#)?;
  assert!(matches!(normalize_schedule(bad_dates, 5_000), Err(ScheduleError::BadRequest(_))));

  let swapped_coords: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "stops": [{ "id": "bentong", "name": "Bentong", "lat": 101.908, "lon": 3.522 }] }"#)?;
  assert!(matches!(normalize_schedule(swapped_coords, 5_000), Err(ScheduleError::BadRequest(_))));

  let half_coords: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "stops": [{ "id": "bentong", "name": "Bentong", "lat": 3.522 }] }"#)?;
  assert!(matches!(normalize_schedule(half_coords, 5_000), Err(ScheduleError::BadRequest(_))));

  let dup_stops: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "stops": [{ "id": "bentong", "name": "A" }, { "id": "bentong", "name": "B" }] }"#)?;
  assert!(matches!(normalize_schedule(dup_stops, 5_000), Err(ScheduleError::BadRequest(_))));

  let blank_stop_name: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "stops": [{ "id": "bentong", "name": "   " }] }"#)?;
  assert!(matches!(normalize_schedule(blank_stop_name, 5_000), Err(ScheduleError::BadRequest(_))));

  let blank_route_name: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "routes": [{ "id": "r1", "name": "   " }] }"#)?;
  assert!(matches!(normalize_schedule(blank_route_name, 5_000), Err(ScheduleError::BadRequest(_))));

  let neg_fare: SchedulePayload = serde_json::from_str(r#"{ "operator": { "id": "op1", "name": "Op 1" }, "routes": [{ "id": "r1", "name": "R1", "fare": -1.0 }] }"#)?;
  assert!(matches!(normalize_schedule(neg_fare, 5_000), Err(ScheduleError::BadRequest(_))));

  let dup_routes: SchedulePayload = serde_json::from_str(
    r#"{
      "operator": { "id": "op1", "name": "Op 1" },
      "routes": [
        { "id": "main", "name": "Outbound", "stops": ["a", "b"], "departures": ["06:00"] },
        { "id": "main", "name": "Return", "stops": ["b", "a"], "departures": ["07:00"] }
      ]
    }"#,
  )?;
  assert!(matches!(normalize_schedule(dup_routes, 5_000), Err(ScheduleError::BadRequest(_))));

  let dup_deps: SchedulePayload = serde_json::from_str(
    r#"{
      "operator": { "id": "op1", "name": "Op 1" },
      "routes": [
        { "id": "r1", "name": "R1", "departures": [{ "id": "d1", "time": "06:00" }, { "id": "d1", "time": "07:00" }] }
      ]
    }"#,
  )?;
  assert!(matches!(normalize_schedule(dup_deps, 5_000), Err(ScheduleError::BadRequest(_))));

  let oversized: SchedulePayload = serde_json::from_str(
    r#"{
      "operator": { "id": "op1", "name": "Op 1" },
      "routes": [
        { "id": "r1", "name": "Big", "stops": ["s1", "s2", "s3"], "departures": ["06:00", "07:00", "08:00"] }
      ]
    }"#,
  )?;
  // 1 operator + 0 stops + 1 route + 3 route_stops + 3 departures = 8 rows.
  assert!(matches!(normalize_schedule(oversized, 7), Err(ScheduleError::PayloadTooLarge(_))));
  Ok(())
}

#[test]
fn builds_json_each_insert_sql_and_deterministic_version_hash() {
  assert_eq!(
    json_each_insert_sql("routes", &["operator_id", "route_id", "route_long_name"]),
    "INSERT OR REPLACE INTO routes (operator_id, route_id, route_long_name) SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]'), json_extract(value, '$[2]') FROM json_each(?1)"
  );
  let stop_upsert = json_each_upsert_stops_sql();
  assert!(stop_upsert.contains("FROM json_each(?1) WHERE TRUE ON CONFLICT(stop_id) DO UPDATE SET") && stop_upsert.contains("COALESCE(excluded.terminal_name, stops.terminal_name)"));
  assert_eq!(fnv1a_hex(b"hello"), fnv1a_hex(b"hello"));
  assert_ne!(fnv1a_hex(b"hello"), fnv1a_hex(b"world"));
  assert_eq!(fnv1a_hex(b"hello").len(), 16);
}
