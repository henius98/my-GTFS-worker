//! Exercise the Worker's map SQL queries without compiling Worker code.

use gtfs_checks::{CheckResult, root};
use rusqlite::{Connection, params};
use std::fs;

fn database() -> CheckResult<Connection> {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/ktmb/0_gtfs_schema.sql"))?)?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/ktmb/20261028_prefix_infrastructure_tables.sql"))?)?;
  Ok(db)
}

#[path = "../../worker/src/map/sql_render.rs"]
mod sql_render;

fn map_sql(name: &str) -> CheckResult<String> {
  Ok(fs::read_to_string(root().join("worker/src/map/sql").join(name))?)
}

fn explain_plan(db: &Connection, statement: &str, args: &[&dyn rusqlite::ToSql]) -> CheckResult<Vec<String>> {
  let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {statement}"))?;
  let rows = stmt.query_map(args, |row| row.get::<_, String>(3))?;
  Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[test]
fn ktmb_map_queries_deduplicate_and_use_primary_keys() -> CheckResult {
  let db = database()?;
  db.execute("INSERT INTO routes (route_id) VALUES ('R1'), ('R2')", [])?;
  db.execute("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES ('S1', 'A', 3.1, 101.6), ('S2', 'B', 3.2, 101.7), ('S3', 'C', 3.3, 101.8)", [])?;
  db.execute("INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES ('SVC', 1, 1, 1, 1, 1, 1, 1, 20260101, 20261231)", [])?;
  db.execute("INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES ('T1', 'R1', 'SVC', 0), ('T2', 'R1', 'SVC', 1), ('T3', 'R2', 'SVC', 0)", [])?;
  db.execute(
    "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES ('T1', 'S1', 1, '08:00:00', '08:01:00'), ('T1', 'S2', 2, '08:10:00', '08:11:00'), ('T2', 'S2', 1, '09:00:00', '09:01:00'), ('T2', 'S1', 2, '09:10:00', '09:11:00'), ('T3', 'S2', 1, '10:00:00', '10:01:00'), ('T3', 'S3', 2, '10:10:00', '10:11:00')",
    [],
  )?;

  let active_services = map_sql("active_services_calendar.sql")?.trim_end().replace("__WEEKDAY__", "monday").replace("__DATE__", "20260921");

  let route_trips_sql = map_sql("route_trips.sql")?
    .replace("__ACTIVE_SERVICES__", &active_services)
    .replace("__ROUTE_COLUMNS__", "routes.route_short_name, routes.route_long_name, routes.route_color")
    .replace("__SHAPE_IDS_EXPR__", "'[]' AS shape_ids_json");
  let route_trips_plan = explain_plan(&db, &route_trips_sql, &[&r#"["R1","R2"]"#])?;
  assert!(route_trips_plan.first().is_some_and(|step| step.contains("SEARCH routes USING PRIMARY KEY (route_id=?)")), "{route_trips_plan:?}");
  assert!(route_trips_plan.iter().any(|step| step.contains("SEARCH trips USING PRIMARY KEY (route_id=?")), "{route_trips_plan:?}");
  let multi_route_rows = db
    .prepare(&route_trips_sql)?
    .query_map(params![r#"["R1","R2","MISSING"]"#], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?)))?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(multi_route_rows.len(), 2);
  assert_eq!(multi_route_rows[0].0, "R1");
  assert_eq!(serde_json::from_str::<Vec<String>>(&multi_route_rows[0].1)?, vec!["T1", "T2"]);
  assert_eq!(multi_route_rows[0].2, "[]");
  assert_eq!(multi_route_rows[1].0, "R2");
  assert_eq!(serde_json::from_str::<Vec<String>>(&multi_route_rows[1].1)?, vec!["T3"]);
  assert_eq!(multi_route_rows[1].2, "[]");
  let missing_trips = db.prepare(&route_trips_sql)?.query_map(params![r#"["MISSING"]"#], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert!(missing_trips.is_empty());

  let route_trip_pairs_json = r#"[["R1","T1"],["R1","T2"],["R2","T3"]]"#;

  // Reverse trips (S1 -> S2 and S2 -> S1) collapse into one undirected coordinate pair per route in a single materialized scan.
  let merged_by_route_sql = sql_render::render_segments_and_stops_by_route_sql(&map_sql("segments_and_stops_by_route.sql")?, true);
  let merged_plan = explain_plan(&db, &merged_by_route_sql, &[&route_trip_pairs_json])?;
  assert!(merged_plan.iter().any(|step| step.contains("MATERIALIZE trip_stop_times")), "{merged_plan:?}");
  assert!(merged_plan.iter().any(|step| step.contains("SEARCH stop_times USING PRIMARY KEY (trip_id=?)")), "{merged_plan:?}");
  assert!(merged_plan.iter().any(|step| step.contains("SEARCH stops USING PRIMARY KEY (stop_id=?)")), "{merged_plan:?}");
  let merged_rows = db
    .prepare(&merged_by_route_sql)?
    .query_map(params![route_trip_pairs_json], |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, f64>(4)?, row.get::<_, Option<f64>>(6)?, row.get::<_, Option<String>>(9)?))
    })?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(
    merged_rows,
    vec![
      ("segment".into(), "R1".into(), None, 3.1, Some(3.2), None),
      ("segment".into(), "R2".into(), None, 3.2, Some(3.3), None),
      ("stop".into(), "R1".into(), Some("S1".into()), 3.1, None, Some("08:01:00, 09:11:00".into())),
      ("stop".into(), "R1".into(), Some("S2".into()), 3.2, None, Some("08:11:00, 09:01:00".into())),
      ("stop".into(), "R2".into(), Some("S2".into()), 3.2, None, Some("10:01:00".into())),
      ("stop".into(), "R2".into(), Some("S3".into()), 3.3, None, Some("10:11:00".into())),
    ]
  );

  let stops_by_route_sql = sql_render::render_stops_by_route_sql(&map_sql("stops_by_route.sql")?, true);
  let plan = explain_plan(&db, &stops_by_route_sql, &[&route_trip_pairs_json])?;
  assert!(plan.iter().any(|step| step.contains("SEARCH stop_times USING PRIMARY KEY (trip_id=?)")), "{plan:?}");
  assert!(plan.iter().any(|step| step.contains("SEARCH stops USING PRIMARY KEY (stop_id=?)")), "{plan:?}");
  assert!(!plan.iter().any(|step| step.contains("trips")), "{plan:?}");

  let filtered_stops = db
    .prepare(&stops_by_route_sql)?
    .query_map(params![route_trip_pairs_json], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(5)?, row.get::<_, Option<String>>(6)?)))?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(
    filtered_stops,
    vec![
      ("R1".into(), "S1".into(), Some("08:00:00, 09:10:00".into()), Some("08:01:00, 09:11:00".into())),
      ("R1".into(), "S2".into(), Some("08:10:00, 09:00:00".into()), Some("08:11:00, 09:01:00".into())),
      ("R2".into(), "S2".into(), Some("10:00:00".into()), Some("10:01:00".into())),
      ("R2".into(), "S3".into(), Some("10:10:00".into()), Some("10:11:00".into())),
    ]
  );

  let all_merged_sql = sql_render::render_segments_and_stops_sql(&map_sql("segments_and_stops.sql")?, &active_services, true);
  let all_merged = db
    .prepare(&all_merged_sql)?
    .query_map([], |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(2)?, row.get::<_, f64>(4)?, row.get::<_, Option<f64>>(6)?, row.get::<_, Option<String>>(10)?))
    })?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(
    all_merged,
    vec![
      ("segment".into(), "R1".into(), None, 3.1, Some(3.2), None),
      ("segment".into(), "R2".into(), None, 3.2, Some(3.3), None),
      ("stop".into(), "R1".into(), Some("S1".into()), 3.1, None, Some("08:01:00, 09:11:00".into())),
      ("stop".into(), "R1".into(), Some("S2".into()), 3.2, None, Some("08:11:00, 09:01:00".into())),
      ("stop".into(), "R2".into(), Some("S2".into()), 3.2, None, Some("10:01:00".into())),
      ("stop".into(), "R2".into(), Some("S3".into()), 3.3, None, Some("10:11:00".into())),
    ]
  );

  let all_stops_sql = sql_render::render_stops_sql(&map_sql("stops.sql")?, &active_services, true);
  let all_stops = db
    .prepare(&all_stops_sql)?
    .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(5)?, row.get::<_, Option<String>>(6)?, row.get::<_, Option<String>>(7)?)))?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(
    all_stops,
    vec![
      ("R1".into(), "S1".into(), Some(r#"["T1","T2"]"#.into()), Some("08:00:00, 09:10:00".into()), Some("08:01:00, 09:11:00".into())),
      ("R1".into(), "S2".into(), Some(r#"["T1","T2"]"#.into()), Some("08:10:00, 09:00:00".into()), Some("08:11:00, 09:01:00".into())),
      ("R2".into(), "S2".into(), Some(r#"["T3"]"#.into()), Some("10:00:00".into()), Some("10:01:00".into())),
      ("R2".into(), "S3".into(), Some(r#"["T3"]"#.into()), Some("10:10:00".into()), Some("10:11:00".into())),
    ]
  );
  Ok(())
}

#[test]
fn map_queries_filter_by_date_with_calendar_and_calendar_dates_exceptions() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/rapid-bus-mrtfeeder/0_gtfs_schema.sql"))?)?;
  db.execute("INSERT INTO routes (route_id) VALUES ('U1')", [])?;
  db.execute("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES ('S1', 'A', 3.1, 101.6), ('S2', 'B', 3.2, 101.7), ('S3', 'C', 3.3, 101.8), ('S4', 'D', 3.4, 101.9)", [])?;
  db.execute(
    "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES ('SH_WD', 3.1, 101.6, 1), ('SH_WD', 3.2, 101.7, 2), ('SH_WE', 3.1, 101.6, 1), ('SH_WE', 3.3, 101.8, 2), ('SH_HOL', 3.1, 101.6, 1), ('SH_HOL', 3.4, 101.9, 2)",
    [],
  )?;
  db.execute(
    "INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES ('WD', 1, 1, 1, 1, 1, 0, 0, 20260901, 20260930), ('WE', 0, 0, 0, 0, 0, 1, 1, 20260901, 20260930)",
    [],
  )?;
  // 2026-09-21 (Monday): remove WD (exception_type = 2), add HOL (calendar_dates-only, exception_type = 1)
  // 2026-09-28 (Monday): normal WD schedule
  db.execute("INSERT INTO calendar_dates (service_id, date, exception_type) VALUES ('WD', 20260921, 2), ('HOL', 20260921, 1)", [])?;
  db.execute("INSERT INTO trips (trip_id, route_id, service_id, shape_id) VALUES ('T_WD', 'U1', 'WD', 'SH_WD'), ('T_WE', 'U1', 'WE', 'SH_WE'), ('T_HOL', 'U1', 'HOL', 'SH_HOL')", [])?;
  db.execute(
    "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES ('T_WD', 'S1', 1, '08:00:00', '08:00:00'), ('T_WD', 'S2', 2, '08:10:00', '08:10:00'), ('T_WE', 'S1', 1, '09:00:00', '09:00:00'), ('T_WE', 'S3', 2, '09:10:00', '09:10:00'), ('T_HOL', 'S1', 1, '10:00:00', '10:00:00'), ('T_HOL', 'S4', 2, '10:10:00', '10:10:00')",
    [],
  )?;

  let exc_cte_template = map_sql("active_services_with_exceptions.sql")?;
  let exc_cte = |yyyymmdd: i32, weekday: &str| exc_cte_template.trim_end().replace("__WEEKDAY__", weekday).replace("__DATE__", &yyyymmdd.to_string());
  let cal_only_cte = map_sql("active_services_calendar.sql")?.trim_end().replace("__WEEKDAY__", "monday").replace("__DATE__", "20260928");
  let route_trips_template = map_sql("route_trips.sql")?
    .replace("__ROUTE_COLUMNS__", "routes.route_short_name, routes.route_long_name, NULL AS route_color")
    .replace("__SHAPE_IDS_EXPR__", "json_group_array(DISTINCT trips.shape_id) FILTER (WHERE trips.shape_id IS NOT NULL AND trips.shape_id <> '') AS shape_ids_json");

  // Filtered-route query starts from routes primary key and returns JSON trip/shape arrays.
  let cal_trips_sql = route_trips_template.replace("__ACTIVE_SERVICES__", &cal_only_cte);
  let plan = explain_plan(&db, &cal_trips_sql, &[&r#"["U1"]"#])?;
  assert!(plan.first().is_some_and(|step| step.contains("SEARCH routes USING PRIMARY KEY (route_id=?)")), "{plan:?}");
  let (cal_trip_ids_json, cal_shape_ids_json): (String, String) = db.query_row(&cal_trips_sql, params![r#"["U1"]"#], |row| Ok((row.get(4)?, row.get(5)?)))?;
  assert_eq!(cal_trip_ids_json, r#"["T_WD"]"#);
  assert_eq!(cal_shape_ids_json, r#"["SH_WD"]"#);

  let shapes_by_route_sql = map_sql("shapes_by_route.sql")?;
  let shape_plan = explain_plan(&db, &shapes_by_route_sql, &[&cal_shape_ids_json])?;
  assert!(shape_plan.iter().any(|step| step.contains("SEARCH shapes USING PRIMARY KEY (shape_id=?)")), "{shape_plan:?}");
  let cal_shapes = db.prepare(&shapes_by_route_sql)?.query_map(params![&cal_shape_ids_json], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(cal_shapes, vec!["SH_WD", "SH_WD"]);

  // Holiday Monday (2026-09-21): WD removed, HOL added.
  let hol_cte = exc_cte(20260921, "monday");
  let hol_trips_sql = route_trips_template.replace("__ACTIVE_SERVICES__", &hol_cte);
  let (hol_trip_ids_json, hol_shape_ids_json): (String, String) = db.query_row(&hol_trips_sql, params![r#"["U1"]"#], |row| Ok((row.get(4)?, row.get(5)?)))?;
  assert_eq!(hol_trip_ids_json, r#"["T_HOL"]"#);
  assert_eq!(hol_shape_ids_json, r#"["SH_HOL"]"#);
  let hol_trip_pairs_json = r#"[["U1","T_HOL"]]"#;

  // Out-of-range Monday (2026-10-05): existing route returns 1 row with empty trip/shape arrays; unknown route returns 0 rows.
  let oob_cte = exc_cte(20261005, "monday");
  let oob_trips_sql = route_trips_template.replace("__ACTIVE_SERVICES__", &oob_cte);
  let oob_trips =
    db.prepare(&oob_trips_sql)?.query_map(params![r#"["U1"]"#], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?)))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(oob_trips, vec![("U1".into(), "[]".into(), "[]".into())]);
  let missing_trips = db.prepare(&oob_trips_sql)?.query_map(params![r#"["NO_SUCH"]"#], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert!(missing_trips.is_empty());

  let hol_shapes = db.prepare(&shapes_by_route_sql)?.query_map(params![&hol_shape_ids_json], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(hol_shapes, vec!["SH_HOL", "SH_HOL"]);

  let hol_merged_sql = sql_render::render_segments_and_stops_by_route_sql(&map_sql("segments_and_stops_by_route.sql")?, false);
  let hol_segments = db
    .prepare(&hol_merged_sql)?
    .query_map(params![hol_trip_pairs_json], |row| {
      Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, f64>(4)?, row.get::<_, f64>(5)?, row.get::<_, Option<f64>>(6)?, row.get::<_, Option<f64>>(7)?))
    })?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(hol_segments.into_iter().filter(|row| row.0 == "segment").collect::<Vec<_>>(), vec![("segment".into(), "U1".into(), 3.1, 101.6, Some(3.4), Some(101.9))]);

  let hol_stops_sql = sql_render::render_stops_by_route_sql(&map_sql("stops_by_route.sql")?, false);
  let hol_stops = db
    .prepare(&hol_stops_sql)?
    .query_map(params![hol_trip_pairs_json], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, Option<String>>(5)?)))?
    .collect::<Result<Vec<_>, _>>()?;
  assert_eq!(hol_stops, vec![("U1".into(), "S1".into(), Some("10:00:00".into())), ("U1".into(), "S4".into(), Some("10:10:00".into()))]);

  let hol_all_stops_sql = sql_render::render_stops_sql(&map_sql("stops.sql")?, &hol_cte, false);
  let hol_all_stops =
    db.prepare(&hol_all_stops_sql)?.query_map([], |row| Ok((row.get::<_, String>(1)?, row.get::<_, Option<String>>(5)?, row.get::<_, Option<String>>(6)?)))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(hol_all_stops, vec![("S1".into(), Some(r#"["T_HOL"]"#.into()), Some("10:00:00".into())), ("S4".into(), Some(r#"["T_HOL"]"#.into()), Some("10:10:00".into()))]);

  // Normal Monday (2026-09-28): WD active, HOL inactive.
  let norm_cte = exc_cte(20260928, "monday");
  let norm_shapes_sql = map_sql("shapes.sql")?.replace("__ACTIVE_SERVICES__", &norm_cte);
  let norm_shapes = db.prepare(&norm_shapes_sql)?.query_map([], |row| row.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(norm_shapes, vec!["SH_WD", "SH_WD"]);

  // Out-of-range Monday (2026-10-05): no active service.
  let oob_shapes_sql = map_sql("shapes.sql")?.replace("__ACTIVE_SERVICES__", &oob_cte);
  let oob_shapes = db.prepare(&oob_shapes_sql)?.query_map([], |row| row.get::<_, String>(1))?.collect::<Result<Vec<_>, _>>()?;
  assert!(oob_shapes.is_empty());
  Ok(())
}

#[test]
fn timetable_map_queries_isolate_operators_sharing_route_id_and_filter_by_date() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/intercity-bus/0_gtfs_schema.sql"))?)?;
  db.execute_batch(
    "INSERT INTO operators (operator_id, operator_name) VALUES
       ('cpo', 'Central Pahang Omnibus'),
       ('trans', 'Transnasional');
     INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES
       ('bentong', 'Bentong', 3.522, 101.908),
       ('pekeliling', 'Pekeliling', 3.172, 101.698);
     INSERT INTO routes (operator_id, route_id, route_long_name, origin_stop_id, destination_stop_id, duration_mins) VALUES
       ('cpo', 'bentong-kl', 'Bentong -> Pekeliling', 'bentong', 'pekeliling', 75),
       ('trans', 'bentong-kl', 'Bentong -> KL (Express)', 'bentong', 'pekeliling', 65);
     INSERT INTO route_stops (operator_id, route_id, stop_sequence, stop_id, offset_mins) VALUES
       ('cpo', 'bentong-kl', 1, 'bentong', 0),
       ('cpo', 'bentong-kl', 2, 'pekeliling', 75),
       ('trans', 'bentong-kl', 1, 'bentong', 0),
       ('trans', 'bentong-kl', 2, 'pekeliling', 65);
     INSERT INTO departures (operator_id, route_id, departure_id, departure_time, arrival_time, duration_mins, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES
       ('cpo', 'bentong-kl', 'cpo-1', '06:00:00', NULL, 75, 1, 1, 1, 1, 1, 1, 1, 20260815, 20991231),
       ('trans', 'bentong-kl', 'trans-1', '09:00:00', '10:05:00', 65, 0, 0, 0, 0, 1, 1, 1, 20260815, 20991231);",
  )?;

  let unfiltered_routes_sql = map_sql("timetable_routes.sql")?.replace("__WEEKDAY__", "monday").replace("__DATE__", "20260921").replace("__FILTER_CLAUSE__", "");
  let all_monday: Vec<(String, String, i64)> = db.prepare(&unfiltered_routes_sql)?.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(6)?)))?.collect::<Result<_, _>>()?;
  assert_eq!(all_monday, vec![("cpo".into(), "bentong-kl".into(), 1), ("trans".into(), "bentong-kl".into(), 0)]);

  let filtered_routes_sql = map_sql("timetable_routes.sql")?
    .replace("__WEEKDAY__", "monday")
    .replace("__DATE__", "20260921")
    .replace("__FILTER_CLAUSE__", "WHERE routes.operator_id = ?1 AND routes.route_id IN (SELECT value FROM json_each(?2))");
  let routes_plan = explain_plan(&db, &filtered_routes_sql, &[&"cpo", &r#"["bentong-kl"]"#])?;
  assert!(routes_plan.iter().any(|step| step.contains("SEARCH routes USING PRIMARY KEY (operator_id=?")), "{routes_plan:?}");
  let cpo_only: Vec<(String, String, i64)> =
    db.prepare(&filtered_routes_sql)?.query_map(params!["cpo", r#"["bentong-kl"]"#], |row| Ok((row.get(0)?, row.get(1)?, row.get(6)?)))?.collect::<Result<_, _>>()?;
  assert_eq!(cpo_only, vec![("cpo".into(), "bentong-kl".into(), 1)]);

  let filtered_stops_sql = map_sql("timetable_route_stops.sql")?.replace("__FILTER_CLAUSE__", "WHERE route_stops.operator_id = ?1 AND route_stops.route_id IN (SELECT value FROM json_each(?2))");
  let stops_plan = explain_plan(&db, &filtered_stops_sql, &[&"cpo", &r#"["bentong-kl"]"#])?;
  assert!(stops_plan.iter().any(|step| step.contains("SEARCH route_stops USING PRIMARY KEY (operator_id=?")), "{stops_plan:?}");

  // Missing endpoint stop row in `stops` must remain in `timetable_route_stops.sql` (LEFT JOIN) so min_seq/max_seq do not shift onto intermediate stops.
  db.execute("INSERT INTO route_stops (operator_id, route_id, stop_sequence, stop_id, offset_mins) VALUES ('cpo', 'bentong-kl', 3, 'unlisted-end', 95)", [])?;
  let seqs: Vec<(i64, String, Option<f64>)> =
    db.prepare(&filtered_stops_sql)?.query_map(params!["cpo", r#"["bentong-kl"]"#], |row| Ok((row.get(2)?, row.get(3)?, row.get(6)?)))?.collect::<Result<_, _>>()?;
  assert_eq!(seqs, vec![(1, "bentong".into(), Some(3.522)), (2, "pekeliling".into(), Some(3.172)), (3, "unlisted-end".into(), None)]);

  let filtered_deps_sql = map_sql("timetable_departures.sql")?
    .replace("__WEEKDAY__", "friday")
    .replace("__DATE__", "20260925")
    .replace("__AND_FILTER_CLAUSE__", "  AND departures.operator_id = ?1 AND departures.route_id IN (SELECT value FROM json_each(?2))");
  let deps_plan = explain_plan(&db, &filtered_deps_sql, &[&"cpo", &r#"["bentong-kl"]"#])?;
  assert!(deps_plan.iter().any(|step| step.contains("SEARCH departures USING PRIMARY KEY (operator_id=?")), "{deps_plan:?}");

  let route_only_deps_sql = map_sql("timetable_departures.sql")?
    .replace("__WEEKDAY__", "friday")
    .replace("__DATE__", "20260925")
    .replace("__AND_FILTER_CLAUSE__", "  AND departures.route_id IN (SELECT value FROM json_each(?1))");
  let fri_deps: Vec<(String, String)> = db.prepare(&route_only_deps_sql)?.query_map(params![r#"["bentong-kl"]"#], |row| Ok((row.get(0)?, row.get(2)?)))?.collect::<Result<_, _>>()?;
  assert_eq!(fri_deps, vec![("cpo".into(), "cpo-1".into()), ("trans".into(), "trans-1".into())]);
  Ok(())
}

#[test]
fn rapid_rail_kl_fallback_segment_queries_handle_stops_route_id_column() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/rapid-rail-kl/0_gtfs_schema.sql"))?)?;
  db.execute("INSERT INTO routes (route_id) VALUES ('AG')", [])?;
  db.execute("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES ('AG11', 'Chan Sow Lin', 3.128, 101.715, 'AG'), ('AG12', 'Miharja', 3.121, 101.718, 'AG')", [])?;
  db.execute("INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES ('ALL', 1, 1, 1, 1, 1, 1, 1, 20260101, 20271231)", [])?;
  db.execute("INSERT INTO trips (route_id, service_id, trip_id, direction_id) VALUES ('AG', 'ALL', 'T1', 0)", [])?;
  db.execute(
    "INSERT INTO stop_times (route_id, direction_id, trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES ('AG', 0, 'T1', 'AG11', 1, '06:00:00', '06:00:18'), ('AG', 0, 'T1', 'AG12', 2, '06:02:00', '06:02:18')",
    [],
  )?;

  let active_services = map_sql("active_services_calendar.sql")?.trim_end().replace("__WEEKDAY__", "monday").replace("__DATE__", "20260921");
  let all_sql = sql_render::render_segments_and_stops_sql(&map_sql("segments_and_stops.sql")?, &active_services, true);
  let all_rows = db.prepare(&all_sql)?.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(all_rows, vec!["segment", "stop", "stop"]);

  let by_route_sql = sql_render::render_segments_and_stops_by_route_sql(&map_sql("segments_and_stops_by_route.sql")?, true);
  let by_route_rows = db.prepare(&by_route_sql)?.query_map(params![r#"[["AG","T1"]]"#], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(by_route_rows, vec!["segment", "stop", "stop"]);
  Ok(())
}
