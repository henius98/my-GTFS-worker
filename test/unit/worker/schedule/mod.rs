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
fn parses_weekdays_with_daily_default() {
  assert_eq!(parse_days(None), Ok([true; 7]));
  assert_eq!(parse_days(Some(vec!["Mon".into(), "friday".into(), "SUN".into()])), Ok([true, false, false, false, true, false, true]));
  assert_eq!(parse_days(Some(Vec::new())), Ok([false; 7]));
  assert!(parse_days(Some(vec!["funday".into()])).is_err());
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
fn normalizes_departure_list_into_gtfs_tables() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let payload: SchedulePayload = serde_json::from_str(
    r##"{
      "effective_date": "2026-08-15",
      "stops": [
        { "id": "bentong", "name": "Bentong", "lat": 3.522, "lon": 101.908 },
        { "id": "pekeliling", "name": "Pekeliling", "lat": 3.172, "lon": 101.698 }
      ],
      "routes": [
        {
          "id": "bentong-pekeliling",
          "name": "Bentong -> Pekeliling",
          "color": "#E51B24",
          "stops": ["bentong", "pekeliling"],
          "departures": ["6.00AM", "1.00PM"]
        }
      ]
    }"##,
  )?;

  let schedule = normalize_schedule(payload, 5_000).map_err(|err| format!("{err:?}"))?;
  assert_eq!(schedule.calendar, CalendarRow { service_id: "manual", days: [true; 7], start_date: 20260815, end_date: 20991231 });
  assert_eq!(schedule.routes.len(), 1);
  assert_eq!(schedule.routes[0].route_color.as_deref(), Some("E51B24"));
  assert_eq!(schedule.stops.len(), 2);
  assert_eq!(schedule.trips.len(), 2);
  assert_eq!(schedule.trips[0].trip_id, "bentong-pekeliling-0001");
  assert_eq!(schedule.trips[1].trip_id, "bentong-pekeliling-0002");
  assert_eq!(schedule.stop_times.len(), 4);
  assert_eq!(schedule.stop_times[0].arrival_time.as_deref(), Some("06:00:00"));
  assert_eq!(schedule.stop_times[0].departure_time.as_deref(), Some("06:00:00"));
  assert_eq!(schedule.stop_times[1].arrival_time, None);
  assert_eq!(schedule.stop_times[1].stop_sequence, 2);
  assert_eq!(schedule.stop_times[2].arrival_time.as_deref(), Some("13:00:00"));
  Ok(())
}

#[test]
fn allows_lenient_partial_drafts_and_rejects_invalid_dates_coords_duplicates_and_row_overflow() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let draft: SchedulePayload = serde_json::from_str(
    r#"{
      "routes": [
        {
          "id": "draft-1",
          "name": "Draft Route",
          "stops": ["unlisted-stop"],
          "departures": ["08:00"]
        }
      ]
    }"#,
  )?;
  let schedule = normalize_schedule(draft, 5_000).map_err(|err| format!("{err:?}"))?;
  assert_eq!(schedule.calendar.start_date, 19700101);
  assert_eq!(schedule.calendar.end_date, 20991231);
  assert_eq!(schedule.stops.len(), 0);
  assert_eq!(schedule.trips.len(), 1);
  assert_eq!(schedule.stop_times.len(), 1);

  let bad_dates: SchedulePayload = serde_json::from_str(r#"{ "effective_date": "2026-09-01", "end_date": "2026-08-01" }"#)?;
  assert!(matches!(normalize_schedule(bad_dates, 5_000), Err(ScheduleError::BadRequest(_))));

  let swapped_coords: SchedulePayload = serde_json::from_str(r#"{ "stops": [{ "id": "bentong", "name": "Bentong", "lat": 101.908, "lon": 3.522 }] }"#)?;
  assert!(matches!(normalize_schedule(swapped_coords, 5_000), Err(ScheduleError::BadRequest(_))));

  let dup_routes: SchedulePayload = serde_json::from_str(
    r#"{
      "routes": [
        { "id": "main", "name": "Outbound", "stops": ["a", "b"], "departures": ["06:00"] },
        { "id": "main", "name": "Return", "stops": ["b", "a"], "departures": ["07:00"] }
      ]
    }"#,
  )?;
  assert!(matches!(normalize_schedule(dup_routes, 5_000), Err(ScheduleError::BadRequest(_))));

  let oversized: SchedulePayload = serde_json::from_str(
    r#"{
      "routes": [
        { "id": "r1", "name": "Big", "stops": ["s1", "s2", "s3"], "departures": ["06:00", "07:00", "08:00"] }
      ]
    }"#,
  )?;
  // 1 route + 0 stops + 1 calendar + 3 trips + 9 stop_times = 14 rows.
  assert!(matches!(normalize_schedule(oversized, 13), Err(ScheduleError::PayloadTooLarge(_))));
  Ok(())
}

#[test]
fn builds_multi_row_insert_sql_and_deterministic_version_hash() {
  assert_eq!(multi_row_insert_sql("trips", &["route_id", "service_id", "trip_id"], 2), "INSERT OR REPLACE INTO trips (route_id, service_id, trip_id) VALUES (?1, ?2, ?3), (?4, ?5, ?6)");
  assert_eq!(fnv1a_hex(b"hello"), fnv1a_hex(b"hello"));
  assert_ne!(fnv1a_hex(b"hello"), fnv1a_hex(b"world"));
  assert_eq!(fnv1a_hex(b"hello").len(), 16);
}
