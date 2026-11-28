use super::*;

#[test]
fn positional_sql_quotes_identifiers_and_ignores_conflicts() {
  assert_eq!(
    SchemaCatalog::positional_insert_sql("stop\"times", &["trip\"id", "stop_sequence"]),
    "INSERT INTO \"stop\"\"times\" (\"trip\"\"id\", \"stop_sequence\") SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]') FROM json_each(?) WHERE TRUE ON CONFLICT DO NOTHING"
  );
}

#[test]
fn plan_table_import_projects_matching_headers_and_targets_staging_table() {
  let headers = csv::StringRecord::from(vec!["\u{feff}stop_id", " extra_col ", "arrival_time ", "trip_id", "stop_sequence"]);
  let plan = SchemaCatalog::plan_table_import("stop_times", &["stop_id", "trip_id", "stop_sequence", "arrival_time", "missing_col"], &headers);
  assert!(plan.is_some());
  let Some(plan) = plan else {
    return;
  };
  assert_eq!(
    plan.columns,
    vec![
      PlannedColumn { csv_index: 0, db_column: "stop_id", formatter: ColumnFormatter::None },
      PlannedColumn { csv_index: 3, db_column: "trip_id", formatter: ColumnFormatter::None },
      PlannedColumn { csv_index: 4, db_column: "stop_sequence", formatter: ColumnFormatter::None },
      PlannedColumn { csv_index: 2, db_column: "arrival_time", formatter: ColumnFormatter::GtfsTime },
    ]
  );
  assert!(plan.insert_sql.starts_with("INSERT INTO \"stop_times__staging\""));
  assert!(plan.insert_sql.ends_with("FROM json_each(?) WHERE TRUE ON CONFLICT DO NOTHING"));

  let freq_headers = csv::StringRecord::from(vec!["trip_id", "start_time", "end_time", "headway_secs"]);
  let freq_plan = SchemaCatalog::plan_table_import("frequencies", &["trip_id", "start_time", "end_time", "headway_secs"], &freq_headers);
  let Some(freq_plan) = freq_plan else {
    panic!("frequencies plan must match");
  };
  assert_eq!(
    freq_plan.columns.iter().map(|column| (column.db_column, column.formatter)).collect::<Vec<_>>(),
    vec![("trip_id", ColumnFormatter::None), ("start_time", ColumnFormatter::GtfsTime), ("end_time", ColumnFormatter::GtfsTime), ("headway_secs", ColumnFormatter::None)]
  );

  let unmatched = csv::StringRecord::from(vec!["unrelated"]);
  assert!(SchemaCatalog::plan_table_import("stop_times", &["stop_id"], &unmatched).is_none());
}

#[test]
fn base_schema_statements_strip_comments_and_never_split_comment_semicolons() {
  let providers = ["mybas-johor", "ktmb", "rapid-bus-mrtfeeder", "rapid-rail-kl", "rapid-bus-kl", "rapid-bus-penang"];
  for provider in providers {
    let statements = SchemaCatalog::base_schema_statements(provider);
    assert!(statements.is_some(), "base schema statements missing for {provider}");
    for statement in statements.unwrap_or_default() {
      assert!(!statement.is_empty(), "empty statement in {provider}");
      assert!(!statement.starts_with("--"), "unstripped comment in {provider}: {statement}");
      assert!(!statement.starts_with("empty route_id"), "comment semicolon split in {provider}: {statement}");
    }
  }
  assert!(SchemaCatalog::base_schema_statements("unknown-provider").is_none());
}

#[test]
fn staging_create_sql_covers_all_gtfs_tables_and_excludes_infrastructure_tables() {
  let providers = ["mybas-johor", "ktmb", "rapid-bus-mrtfeeder", "rapid-rail-kl", "rapid-bus-kl", "rapid-bus-penang"];
  for provider in providers {
    let schemas = SchemaCatalog::provider_schemas(provider).unwrap_or_default();
    assert!(!schemas.is_empty(), "schemas missing for {provider}");
    for &(table_name, _) in schemas {
      let ddl = SchemaCatalog::staging_create_sql(provider, table_name);
      if SchemaCatalog::is_infrastructure_table(table_name) {
        assert!(ddl.is_none(), "infrastructure table {table_name} in {provider} must not produce staging DDL");
      } else {
        let expected_prefix = format!("CREATE TABLE {}", SchemaCatalog::quote_identifier(&SchemaCatalog::staging_table_name(table_name)));
        let Some(ddl) = ddl else {
          panic!("missing staging DDL for {provider}.{table_name}");
        };
        assert!(ddl.starts_with(&expected_prefix), "unexpected staging DDL for {provider}.{table_name}: {ddl}");
        if table_name == "stop_times" {
          assert!(ddl.ends_with("WITHOUT ROWID"), "stop_times staging DDL in {provider} must use WITHOUT ROWID: {ddl}");
        }
      }
    }
  }
  assert!(SchemaCatalog::staging_create_sql("unknown-provider", "stops").is_none());
}

#[test]
fn max_writes_per_staging_row_uses_1_for_without_rowid_tables_and_2_as_fallback() {
  let providers = ["mybas-johor", "ktmb", "rapid-bus-mrtfeeder", "rapid-rail-kl", "rapid-bus-kl", "rapid-bus-penang"];
  for provider in providers {
    let schemas = SchemaCatalog::provider_schemas(provider).unwrap_or_default();
    for &(table_name, _) in schemas {
      if !SchemaCatalog::is_infrastructure_table(table_name) {
        assert_eq!(SchemaCatalog::max_writes_per_staging_row(provider, table_name), 1, "{provider}.{table_name} should reserve 1 write per row");
      }
    }
  }
  assert_eq!(SchemaCatalog::max_writes_per_staging_row("ktmb", "0_dataset_versions"), 2);
  assert_eq!(SchemaCatalog::max_writes_per_staging_row("unknown-provider", "stops"), 2);
}
