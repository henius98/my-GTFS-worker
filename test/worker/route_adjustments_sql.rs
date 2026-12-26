//! Exercise the Worker's route_adjustments SQL queries against SQLite.

use gtfs_checks::{CheckResult, root};
use rusqlite::{Connection, params};
use std::fs;

fn explain_plan(db: &Connection, statement: &str, args: &[&dyn rusqlite::ToSql]) -> CheckResult<Vec<String>> {
  let mut stmt = db.prepare(&format!("EXPLAIN QUERY PLAN {statement}"))?;
  let rows = stmt.query_map(args, |row| row.get::<_, String>(3))?;
  Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

#[test]
fn rapid_rail_kl_route_adjustments_sql_uses_primary_keys_and_defaults_to_zero() -> CheckResult {
  let db = Connection::open_in_memory()?;
  db.execute_batch(&fs::read_to_string(root().join("migrations/rapid-rail-kl/0_gtfs_schema.sql"))?)?;
  db.execute(
    "INSERT INTO routes (route_id, route_short_name, route_long_name, route_color) VALUES ('AG', 'AGL', 'Ampang Line', 'e57200'), ('KJ', 'KJL', 'Kelana Jaya Line', 'D50032'), ('MR', 'MRL', 'KL Monorail', '84bd00')",
    [],
  )?;

  let upsert_sql = fs::read_to_string(root().join("worker/src/route_adjustments/sql/upsert.sql"))?;
  db.execute(&upsert_sql, params![r#"[["KJ",90]]"#])?;
  db.execute(&upsert_sql, params![r#"[["KJ",45],["AG",-30]]"#])?;

  let list_sql = fs::read_to_string(root().join("worker/src/route_adjustments/sql/list.sql"))?;
  let plan = explain_plan(&db, &list_sql, &[])?;
  assert!(plan.iter().any(|step| step.contains("SEARCH adj USING PRIMARY KEY (route_id=?)")), "{plan:?}");

  let list_rows = db.prepare(&list_sql)?.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(3)?, row.get::<_, Option<String>>(4)?)))?.collect::<Result<Vec<_>, _>>()?;
  assert_eq!(list_rows.len(), 3);
  assert_eq!(list_rows[0].0, "AG");
  assert_eq!(list_rows[0].1, -30);
  assert!(list_rows[0].2.is_some());
  assert_eq!(list_rows[1].0, "KJ");
  assert_eq!(list_rows[1].1, 45);
  assert!(list_rows[1].2.is_some());
  assert_eq!(list_rows[2], ("MR".into(), 0, None));
  Ok(())
}
