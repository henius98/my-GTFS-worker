//! Exercise Worker fare SQL queries and EXPLAIN QUERY PLAN primary-key index usage against SQLite.

use gtfs_checks::{CheckResult, root};
use rusqlite::{Connection, params};
use std::fs;

fn explain_plan(db: &Connection, statement: &str, args: &[&dyn rusqlite::ToSql]) -> CheckResult<Vec<String>> {
  let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {statement}"))?;
  let rows = stmt.query_map(args, |row| row.get::<_, String>(3))?;
  Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[test]
fn mybas_johor_gtfs_v2_queries_use_primary_keys_without_scanning_fare_leg_rules() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/mybas-johor/0_gtfs_schema.sql"))?)?;
  db.execute_batch(
    "INSERT INTO routes (route_id, route_short_name, route_long_name) VALUES ('J33CWLMYJB', 'J33', 'Route J33');
     INSERT INTO trips (route_id, service_id, trip_id, direction_id) VALUES ('J33CWLMYJB', 'WD', 'T1', 0);
     INSERT INTO stops (stop_id, stop_name) VALUES ('80000012', 'Origin'), ('80000371', 'Dest');
     INSERT INTO stop_times (trip_id, stop_id, stop_sequence) VALUES ('T1', '80000012', 1), ('T1', '80000371', 2);
     INSERT INTO areas (area_id, area_name) VALUES ('area_80000012', 'Origin'), ('area_80000371', 'Dest');
     INSERT INTO stop_areas (area_id, stop_id) VALUES ('area_80000012', '80000012'), ('area_80000371', '80000371');
     INSERT INTO rider_categories (rider_category_id, rider_category_name, is_default_fare_category) VALUES ('Adult', 'Adult', 1);
     INSERT INTO fare_media (fare_media_id, fare_media_name, fare_media_type) VALUES ('Card', 'Manjalink Card', 2);
     INSERT INTO fare_products (fare_product_id, fare_product_name, amount, currency, fare_media_id, rider_category_id)
       VALUES ('J33CWLMYJB_12_371_Adult_Card', 'J33CWLMYJB_12_371_Adult_Card', 1.4, 'MYR', 'Card', 'Adult');
     INSERT INTO fare_leg_rules (leg_group_id, from_area_id, to_area_id, fare_product_id)
       VALUES ('BA', 'area_80000012', 'area_80000371', 'J33CWLMYJB_12_371_Adult_Card');",
  )?;

  let od_sql = "SELECT sa_from.stop_id, sa_to.stop_id, r.route_id, fp.amount
     FROM stop_areas sa_from
     CROSS JOIN stop_areas sa_to
     CROSS JOIN fare_leg_rules flr
       ON flr.from_area_id = sa_from.area_id AND flr.to_area_id = sa_to.area_id
     JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id
     LEFT JOIN routes r ON r.route_id = CASE WHEN instr(fp.fare_product_id, '_') > 1 THEN substr(fp.fare_product_id, 1, instr(fp.fare_product_id, '_') - 1) ELSE NULL END
     WHERE sa_from.stop_id IN (SELECT value FROM json_each(?1))
       AND sa_to.stop_id IN (SELECT value FROM json_each(?2))";
  let od_plan = explain_plan(&db, od_sql, &[&r#"["80000012"]"#, &r#"["80000371"]"#])?;
  assert!(od_plan.iter().any(|step| step.contains("SEARCH flr USING PRIMARY KEY (from_area_id=? AND to_area_id=?)")), "{od_plan:?}");
  assert!(!od_plan.iter().any(|step| step.contains("SCAN flr")), "{od_plan:?}");

  let (from_id, to_id, route_id, amount): (String, String, String, f64) = db.query_row(od_sql, params![r#"["80000012"]"#, r#"["80000371"]"#], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
  assert_eq!((from_id, to_id, route_id, amount), ("80000012".into(), "80000371".into(), "J33CWLMYJB".into(), 1.4));

  let to_only_sql = "SELECT sa_from.stop_id, sa_to.stop_id, fp.amount
     FROM stop_areas sa_to
     CROSS JOIN stop_areas sa_from
     CROSS JOIN fare_leg_rules flr
       ON flr.from_area_id = sa_from.area_id AND flr.to_area_id = sa_to.area_id
     JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id
     WHERE sa_to.stop_id IN (SELECT value FROM json_each(?1))";
  let to_plan = explain_plan(&db, to_only_sql, &[&r#"["80000371"]"#])?;
  assert!(to_plan.iter().any(|step| step.contains("SEARCH flr USING PRIMARY KEY (from_area_id=? AND to_area_id=?)")), "{to_plan:?}");
  assert!(!to_plan.iter().any(|step| step.contains("SCAN flr")), "{to_plan:?}");
  Ok(())
}

#[test]
fn custom_fares_destination_and_od_queries_use_primary_key() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/rapid-rail-kl/0_gtfs_schema.sql"))?)?;
  db.execute_batch(
    "INSERT INTO stops (stop_id, stop_name) VALUES ('KJ10', 'KLCC'), ('KJ15', 'KL Sentral');
     INSERT INTO custom_fares (from_stop_id, to_stop_id, route_id, rider_category_id, fare_media_id, amount, currency)
       VALUES ('KJ10', 'KJ15', '', 'adult', 'cashless', 2.1, 'MYR');",
  )?;

  let to_only_sql = "SELECT cf.from_stop_id, cf.to_stop_id, cf.amount
     FROM custom_fares cf
     WHERE cf.from_stop_id IN (SELECT stop_id FROM stops UNION ALL SELECT '')
       AND (cf.to_stop_id IN (SELECT value FROM json_each(?1)) OR (cf.from_stop_id = '' AND cf.to_stop_id = ''))";
  let to_plan = explain_plan(&db, to_only_sql, &[&r#"["KJ15"]"#])?;
  assert!(to_plan.iter().any(|step| step.contains("SEARCH cf USING PRIMARY KEY (from_stop_id=?)")), "{to_plan:?}");
  assert!(!to_plan.iter().any(|step| step.contains("SCAN cf")), "{to_plan:?}");
  Ok(())
}
