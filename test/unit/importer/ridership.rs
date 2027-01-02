use super::aggregate::{aggregate_parquet_file, build_segment_busyness_rows, build_station_busyness_rows, detect_holiday_weekdays};
use super::graph::{FrequencyWindowRow, RouteSupply, SegmentInfo, TopologyEdgeRow};
use super::rapid_rail_kl::map_rapid_rail_stop_ids;
use super::*;
use crate::d1::tests::InMemoryTransport;
use crate::d1::{D1Meta, D1Result};
use crate::feed::TempFeedStorage;
use crate::feed::tests::{InMemoryFeedFetcher, RecordedFeedRequest};
use chrono::NaiveDate;
use parquet::column::writer::ColumnWriter;
use parquet::data_type::ByteArray;
use parquet::file::properties::WriterProperties;
use parquet::file::writer::SerializedFileWriter;
use parquet::schema::parser::parse_message_type;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

fn test_runtime() -> RuntimeConfig {
  RuntimeConfig {
    csv_concurrency_limit: 4,
    d1_account_concurrency_limit: 4,
    d1_database_concurrency_limit: 2,
    d1_max_databases: 10,
    query_statement_batch_size: 2000,
    d1_statements_per_request: 4,
    d1_daily_write_limit: 100_000,
    max_rows_per_workflow: 100_000,
    max_feed_download_bytes: 16 * 1024 * 1024,
    max_uncompressed_feed_bytes: 32 * 1024 * 1024,
    max_feed_archive_entries: 64,
    max_csv_record_bytes: 64 * 1024,
    max_statement_payload_bytes: 512 * 1024,
    max_temp_feed_storage_bytes: 32 * 1024 * 1024,
    db_size_threshold_bytes: 500 * 1024 * 1024,
    http_connect_timeout: Duration::from_secs(10),
    http_request_timeout: Duration::from_secs(30),
    d1_query_timeout: Duration::from_secs(30),
    d1_max_query_retries: 0,
    d1_max_retry_delay: Duration::from_secs(1),
    workflow_max_duration: None,
  }
}

fn ok_rows(results: Vec<serde_json::Value>) -> D1Result {
  D1Result { meta: Some(D1Meta { rows_read: u64::try_from(results.len()).unwrap_or(u64::MAX), rows_written: Some(0) }), results, success: Some(true) }
}

fn date_days(y: i32, m: u32, d: u32) -> Result<i32, Box<dyn std::error::Error>> {
  let date = NaiveDate::from_ymd_opt(y, m, d).ok_or("invalid date")?;
  let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).ok_or("invalid epoch")?;
  Ok(i32::try_from((date - epoch).num_days())?)
}

fn sample_topology() -> Vec<TopologyEdgeRow> {
  vec![
    TopologyEdgeRow {
      route_id: "KGL".to_owned(),
      direction_id: 0,
      stop_sequence: 1,
      from_stop_id: "KG16".to_owned(),
      to_stop_id: "KG18A".to_owned(),
      direction_headsign: "From Kwasa Damansara to Kajang".to_owned(),
      sample_departure_time: Some("06:00:00".to_owned()),
      sample_arrival_time: Some("06:03:00".to_owned()),
      sample_next_departure_time: Some("06:03:30".to_owned()),
    },
    TopologyEdgeRow {
      route_id: "KGL".to_owned(),
      direction_id: 1,
      stop_sequence: 1,
      from_stop_id: "KG18A".to_owned(),
      to_stop_id: "KG16".to_owned(),
      direction_headsign: "From Kajang to Kwasa Damansara".to_owned(),
      sample_departure_time: Some("06:00:00".to_owned()),
      sample_arrival_time: Some("06:03:00".to_owned()),
      sample_next_departure_time: Some("06:03:30".to_owned()),
    },
    TopologyEdgeRow {
      route_id: "KJ".to_owned(),
      direction_id: 0,
      stop_sequence: 1,
      from_stop_id: "KJ14".to_owned(),
      to_stop_id: "KJ1".to_owned(),
      direction_headsign: "From Putra Heights to Gombak".to_owned(),
      sample_departure_time: Some("06:00:00".to_owned()),
      sample_arrival_time: Some("06:15:00".to_owned()),
      sample_next_departure_time: Some("06:15:20".to_owned()),
    },
    TopologyEdgeRow {
      route_id: "KJ".to_owned(),
      direction_id: 1,
      stop_sequence: 1,
      from_stop_id: "KJ1".to_owned(),
      to_stop_id: "KJ14".to_owned(),
      direction_headsign: "From Gombak to Putra Heights".to_owned(),
      sample_departure_time: Some("06:00:00".to_owned()),
      sample_arrival_time: Some("06:15:00".to_owned()),
      sample_next_departure_time: Some("06:15:20".to_owned()),
    },
  ]
}

fn sample_frequencies() -> Vec<FrequencyWindowRow> {
  vec![
    FrequencyWindowRow { route_id: "KGL".to_owned(), direction_id: 0, days_mask: 0b001_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 450 },
    FrequencyWindowRow { route_id: "KGL".to_owned(), direction_id: 1, days_mask: 0b001_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 450 },
    FrequencyWindowRow { route_id: "KJ".to_owned(), direction_id: 0, days_mask: 0b001_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 360 },
    FrequencyWindowRow { route_id: "KJ".to_owned(), direction_id: 1, days_mask: 0b001_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 360 },
  ]
}

fn sample_topology_json() -> Vec<serde_json::Value> {
  sample_topology()
    .into_iter()
    .map(|row| {
      serde_json::json!({
        "route_id": row.route_id,
        "direction_id": row.direction_id,
        "stop_sequence": row.stop_sequence,
        "from_stop_id": row.from_stop_id,
        "to_stop_id": row.to_stop_id,
        "direction_headsign": row.direction_headsign,
        "sample_departure_time": row.sample_departure_time,
        "sample_arrival_time": row.sample_arrival_time,
        "sample_next_departure_time": row.sample_next_departure_time,
      })
    })
    .collect()
}

fn sample_frequencies_json() -> Vec<serde_json::Value> {
  sample_frequencies()
    .into_iter()
    .map(|row| {
      serde_json::json!({
        "route_id": row.route_id,
        "direction_id": row.direction_id,
        "monday": 1,
        "tuesday": 1,
        "wednesday": 1,
        "thursday": 1,
        "friday": 1,
        "saturday": 0,
        "sunday": 0,
        "start_time": row.start_time,
        "end_time": row.end_time,
        "headway_secs": row.headway_secs,
      })
    })
    .collect()
}

pub(crate) fn write_parquet_fixture(row_groups: &[Vec<(&str, &str, i32, i64)>]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
  let schema = Arc::new(parse_message_type(
    "message schema {
      REQUIRED BYTE_ARRAY origin (UTF8);
      REQUIRED BYTE_ARRAY destination (UTF8);
      REQUIRED INT32 date (DATE);
      REQUIRED INT64 passengers;
    }",
  )?);
  let props = Arc::new(WriterProperties::builder().build());
  let mut buffer = Vec::new();
  {
    let mut writer = SerializedFileWriter::new(&mut buffer, schema, props)?;
    for group in row_groups {
      let mut rg_writer = writer.next_row_group()?;
      let origins: Vec<ByteArray> = group.iter().map(|(o, _, _, _)| ByteArray::from(*o)).collect();
      let dests: Vec<ByteArray> = group.iter().map(|(_, d, _, _)| ByteArray::from(*d)).collect();
      let dates: Vec<i32> = group.iter().map(|(_, _, dt, _)| *dt).collect();
      let passengers: Vec<i64> = group.iter().map(|(_, _, _, p)| *p).collect();

      if let Some(mut col_writer) = rg_writer.next_column()? {
        if let ColumnWriter::ByteArrayColumnWriter(typed) = col_writer.untyped() {
          typed.write_batch(&origins, None, None)?;
        }
        col_writer.close()?;
      }
      if let Some(mut col_writer) = rg_writer.next_column()? {
        if let ColumnWriter::ByteArrayColumnWriter(typed) = col_writer.untyped() {
          typed.write_batch(&dests, None, None)?;
        }
        col_writer.close()?;
      }
      if let Some(mut col_writer) = rg_writer.next_column()? {
        if let ColumnWriter::Int32ColumnWriter(typed) = col_writer.untyped() {
          typed.write_batch(&dates, None, None)?;
        }
        col_writer.close()?;
      }
      if let Some(mut col_writer) = rg_writer.next_column()? {
        if let ColumnWriter::Int64ColumnWriter(typed) = col_writer.untyped() {
          typed.write_batch(&passengers, None, None)?;
        }
        col_writer.close()?;
      }
      rg_writer.close()?;
    }
    writer.close()?;
  }
  Ok(buffer)
}

#[test]
fn map_rapid_rail_stop_ids_handles_trunk_padding_aliases_and_special_codes() {
  assert_eq!(map_rapid_rail_stop_ids("AG01"), vec!["SP1"]);
  assert_eq!(map_rapid_rail_stop_ids("AG10"), vec!["SP10"]);
  assert_eq!(map_rapid_rail_stop_ids("AG11"), vec!["AG11", "SP11"]);
  assert_eq!(map_rapid_rail_stop_ids("SP31"), vec!["SP31", "KJ37"]);
  assert_eq!(map_rapid_rail_stop_ids("KG04"), vec!["KG04", "PY01"]);
  assert_eq!(map_rapid_rail_stop_ids("KG20"), vec!["KG20", "PY23"]);
  assert_eq!(map_rapid_rail_stop_ids("PYL03"), vec!["PY03"]);
  assert_eq!(map_rapid_rail_stop_ids("PYL24"), vec!["PY24"]);
  assert_eq!(map_rapid_rail_stop_ids("KG18"), vec!["KG18A"]);
  assert_eq!(map_rapid_rail_stop_ids("KG09"), vec!["KG09"]);
  assert_eq!(map_rapid_rail_stop_ids("KJ01"), vec!["KJ1"]);
  assert_eq!(map_rapid_rail_stop_ids("KJ15"), vec!["KJ15"]);
  assert_eq!(map_rapid_rail_stop_ids("MR06"), vec!["MR6"]);
  assert_eq!(map_rapid_rail_stop_ids("BRT01"), vec!["BRT1"]);
  assert_eq!(map_rapid_rail_stop_ids("SA05"), vec!["SA5"]);
  assert_eq!(map_rapid_rail_stop_ids("SP20"), vec!["SP20"]);
  assert!(map_rapid_rail_stop_ids("A0").is_empty());
}

#[test]
fn build_station_busyness_rows_scores_transfers_ties_and_weekday_calibrated_weekends() -> Result<(), Box<dyn std::error::Error>> {
  let d_old = NaiveDate::from_ymd_opt(2026, 8, 1).ok_or("invalid date")?;
  let d_90 = NaiveDate::from_ymd_opt(2026, 10, 5).ok_or("invalid date")?; // Monday
  let d_30_sun = NaiveDate::from_ymd_opt(2026, 11, 29).ok_or("invalid date")?; // Sunday
  let d_30_mon = NaiveDate::from_ymd_opt(2026, 11, 30).ok_or("invalid date")?; // Monday
  let d_max = NaiveDate::from_ymd_opt(2026, 12, 1).ok_or("invalid date")?; // Tuesday

  let mut daily = HashMap::new();
  // Station 1: KG20 (busiest on weekday, drops on Sunday).
  daily.insert(("KG20".to_owned(), d_old), (999_999, 999_999));
  daily.insert(("KG20".to_owned(), d_90), (10_000, 12_000));
  daily.insert(("KG20".to_owned(), d_30_mon), (14_000, 16_000));
  daily.insert(("KG20".to_owned(), d_30_sun), (5_000, 5_000));
  daily.insert(("KG20".to_owned(), d_max), (12_000, 12_000));

  // Station 2 & 3: KJ15 and KJ14 have identical weekday demand -> must receive identical tie-symmetric score.
  for code in ["KJ15", "KJ14"] {
    daily.insert((code.to_owned(), d_30_mon), (6_000, 6_000));
    daily.insert((code.to_owned(), d_max), (6_000, 6_000));
    daily.insert((code.to_owned(), d_30_sun), (3_000, 3_000));
  }

  // Station 4: AG01 -> SP1 (lowest street gate count, boosted by transfer footfall only on d_30_mon? Keep 0 transfers here).
  daily.insert(("AG01".to_owned(), d_30_mon), (1_000, 1_000));
  daily.insert(("AG01".to_owned(), d_max), (1_000, 1_000));
  daily.insert(("AG01".to_owned(), d_30_sun), (500, 500));

  // Station 5: KG04 (low street gate count, huge paid-area transfers).
  daily.insert(("KG04".to_owned(), d_30_mon), (500, 500));
  daily.insert(("KG04".to_owned(), d_max), (500, 500));
  daily.insert(("KG04".to_owned(), d_30_sun), (200, 200));

  let mut transfers = HashMap::new();
  transfers.insert(("KG04".to_owned(), d_30_mon), 20_000.0);
  transfers.insert(("KG04".to_owned(), d_max), 20_000.0);
  transfers.insert(("KG04".to_owned(), d_30_sun), 8_000.0);

  let stop_routes = HashMap::from([("KG20".to_owned(), "KGL".to_owned()), ("PY23".to_owned(), "PYL".to_owned()), ("KJ15".to_owned(), "KJ".to_owned())]);

  let rows = build_station_busyness_rows(&daily, &transfers, &stop_routes, &HashSet::new(), d_max, "rapid-rail-kl");
  let find = |scope: &str, stop_id: &str| rows.iter().find(|row| row.day_scope == scope && row.stop_id == stop_id);

  let kg20_mon = find("mon", "KG20").ok_or("missing KG20 mon")?;
  let py23_mon = find("mon", "PY23").ok_or("missing PY23 mon")?;
  assert_eq!(kg20_mon.route_id.as_deref(), Some("KGL"));
  assert_eq!(py23_mon.route_id.as_deref(), Some("PYL"));
  assert_eq!(kg20_mon.sample_days_30d, 1);
  assert_eq!(kg20_mon.sample_days_90d, 2);
  assert_eq!(kg20_mon.avg_daily_total_30d, 30_000.0);
  assert_eq!(kg20_mon.avg_daily_total_90d, 26_000.0);
  assert_eq!(kg20_mon.busy_score, 100);
  assert_eq!(py23_mon.busy_score, 100);

  // Tie symmetry: KJ14 and KJ15 have identical weekday demand, so scores must match exactly.
  let kj14_wk = find("weekday", "KJ14").ok_or("missing KJ14 weekday")?;
  let kj15_wk = find("weekday", "KJ15").ok_or("missing KJ15 weekday")?;
  assert_eq!(kj14_wk.busy_score, kj15_wk.busy_score);

  // Transfer-heavy hub KG04 (1,000 gate + 20,000 transfers = 21,000 footfall) must outrank KJ15 (12,000) and SP1 (2,000).
  let kg04_wk = find("weekday", "KG04").ok_or("missing KG04 weekday")?;
  assert_eq!(kg04_wk.avg_daily_transfers_90d, 20_000.0);
  assert!(kg04_wk.busy_score > kj15_wk.busy_score);

  // Weekday-anchored calibration: quiet Sunday KG20 (10,000) must score strictly below weekday KG20 (25,000+).
  let kg20_sun = find("sun", "KG20").ok_or("missing KG20 sun")?;
  assert!(kg20_sun.busy_score < kg20_mon.busy_score, "expected Sunday score {} < Monday score {}", kg20_sun.busy_score, kg20_mon.busy_score);
  Ok(())
}

#[test]
fn detect_holiday_weekdays_flags_sharp_weekday_drops_only() -> Result<(), Box<dyn std::error::Error>> {
  let mut totals = HashMap::new();
  for day in [2, 3, 4, 5, 6, 9, 10, 11, 12, 13] {
    totals.insert(NaiveDate::from_ymd_opt(2026, 11, day).ok_or("invalid date")?, 900_000.0);
  }
  let holiday_mon = NaiveDate::from_ymd_opt(2026, 11, 16).ok_or("invalid date")?;
  totals.insert(holiday_mon, 420_000.0);
  let normal_sun = NaiveDate::from_ymd_opt(2026, 11, 15).ok_or("invalid date")?;
  totals.insert(normal_sun, 400_000.0);

  let flagged = detect_holiday_weekdays(&totals);
  assert!(flagged.contains(&holiday_mon));
  assert!(!flagged.contains(&normal_sun));
  assert_eq!(flagged.len(), 1);
  Ok(())
}

#[test]
fn build_segment_busyness_rows_ranks_capacity_utilization_over_raw_volume_and_ignores_zeros() -> Result<(), Box<dyn std::error::Error>> {
  let d_mon = NaiveDate::from_ymd_opt(2026, 11, 30).ok_or("invalid date")?;
  let d_sun = NaiveDate::from_ymd_opt(2026, 11, 29).ok_or("invalid date")?;
  let segments = vec![
    SegmentInfo { route_id: "KGL".to_owned(), direction_id: 0, stop_sequence: 1, from_stop_id: "KG16".to_owned(), to_stop_id: "KG18A".to_owned(), direction_headsign: "KGL 0".to_owned() },
    SegmentInfo { route_id: "MR".to_owned(), direction_id: 0, stop_sequence: 1, from_stop_id: "MR5".to_owned(), to_stop_id: "MR6".to_owned(), direction_headsign: "MR 0".to_owned() },
    SegmentInfo { route_id: "SA".to_owned(), direction_id: 0, stop_sequence: 1, from_stop_id: "SA1".to_owned(), to_stop_id: "SA2".to_owned(), direction_headsign: "SA 0".to_owned() },
  ];
  let freqs = vec![
    // KGL: 120 trains/day * 1,200 cap = 144,000 daily capacity.
    FrequencyWindowRow { route_id: "KGL".to_owned(), direction_id: 0, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 480 },
    // MR: 120 trains/day weekday (38,400 cap), 60 trains/day weekend (19,200 cap).
    FrequencyWindowRow { route_id: "MR".to_owned(), direction_id: 0, days_mask: 0b001_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 480 },
    FrequencyWindowRow { route_id: "MR".to_owned(), direction_id: 0, days_mask: 0b110_0000, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 960 },
  ];
  let supply = RouteSupply::from_frequencies(&freqs);
  let mut loads = HashMap::new();
  // Equal raw daily onboard (24,000) on KGL and MR on Monday: MR utilization (62.5%) >> KGL utilization (16.7%).
  loads.insert(d_mon, vec![24_000.0, 24_000.0, 0.0]);
  // Sunday MR carries 18,000 on half the trains -> per-train load rises from 200 to 300!
  loads.insert(d_sun, vec![12_000.0, 18_000.0, 0.0]);

  let rows = build_segment_busyness_rows(&segments, &loads, &supply, &HashSet::new(), d_mon);
  let find = |scope: &str, route: &str| rows.iter().find(|row| row.day_scope == scope && row.route_id == route);

  let mr_mon = find("mon", "MR").ok_or("missing MR mon")?;
  let kgl_mon = find("mon", "KGL").ok_or("missing KGL mon")?;
  let sa_mon = find("mon", "SA").ok_or("missing SA mon")?;
  let mr_sun = find("sun", "MR").ok_or("missing MR sun")?;

  assert_eq!(mr_mon.avg_train_load_90d, 200.0);
  assert_eq!(kgl_mon.avg_train_load_90d, 200.0);
  assert!(mr_mon.utilization_pct > kgl_mon.utilization_pct);
  assert_eq!(mr_mon.busy_score, 100);
  assert_eq!(kgl_mon.busy_score, 0);
  assert_eq!(sa_mon.busy_score, 0);
  assert_eq!(mr_sun.avg_train_load_90d, 300.0);
  assert!(mr_sun.utilization_pct > mr_mon.utilization_pct);
  Ok(())
}

#[test]
fn build_segment_busyness_rows_keeps_per_train_units_when_one_direction_lacks_frequencies() -> Result<(), Box<dyn std::error::Error>> {
  let d_mon = NaiveDate::from_ymd_opt(2026, 11, 30).ok_or("invalid date")?;
  let segments = vec![
    SegmentInfo { route_id: "KJ".to_owned(), direction_id: 0, stop_sequence: 1, from_stop_id: "KJ15".to_owned(), to_stop_id: "KJ14".to_owned(), direction_headsign: "KJ 0".to_owned() },
    SegmentInfo { route_id: "KJ".to_owned(), direction_id: 1, stop_sequence: 1, from_stop_id: "KJ14".to_owned(), to_stop_id: "KJ15".to_owned(), direction_headsign: "KJ 1".to_owned() },
  ];
  // Only direction 0 has frequency rows (150 trains/day); direction 1 hits the 150-trip fallback.
  let freqs = vec![FrequencyWindowRow { route_id: "KJ".to_owned(), direction_id: 0, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 384 }];
  let supply = RouteSupply::from_frequencies(&freqs);
  let mut loads = HashMap::new();
  // Direction 0 carries 10x more passengers than direction 1 -> direction 0 must outrank direction 1 in route_busy_score.
  loads.insert(d_mon, vec![30_000.0, 3_000.0]);

  let rows = build_segment_busyness_rows(&segments, &loads, &supply, &HashSet::new(), d_mon);
  let d0 = rows.iter().find(|r| r.day_scope == "mon" && r.direction_id == 0).ok_or("missing dir 0")?;
  let d1 = rows.iter().find(|r| r.day_scope == "mon" && r.direction_id == 1).ok_or("missing dir 1")?;

  assert_eq!(d0.route_busy_score, 100);
  assert_eq!(d1.route_busy_score, 0);
  assert_eq!(d1.avg_train_load_90d, 20.0);
  assert!(d0.utilization_pct > d1.utilization_pct);
  Ok(())
}

#[test]
fn aggregate_parquet_file_computes_station_transfers_and_directional_segment_loads() -> Result<(), Box<dyn std::error::Error>> {
  let d1 = date_days(2026, 11, 30)?; // Monday
  let d2 = date_days(2026, 12, 1)?; // Tuesday
  let old_d = date_days(2025, 1, 1)?; // pruned by 90d date stats

  let parquet_bytes = write_parquet_fixture(&[
    vec![
      ("A0: All Stations", "A0: All Stations", d1, 500_000),
      ("A0: All Stations", "KG18: Bukit Bintang", d1, 12_000),
      ("A0: All Stations", "KJ01: Gombak", d1, 4_000),
      ("A0: All Stations", "KG16: Pasar Seni", d1, 1_000),
      ("A0: All Stations", "KJ14: Pasar Seni", d1, 1_000),
    ],
    // Cross-line OD via paid-area Pasar Seni (KJ14 <-> KG16).
    vec![("KG18: Bukit Bintang", "KJ01: Gombak", d1, 300), ("KJ01: Gombak", "KG18: Bukit Bintang", d1, 100), ("KJ01: Gombak", "KG18: Bukit Bintang", d2, 500)],
    vec![("KG18: Bukit Bintang", "A0: All Stations", d1, 10_000), ("KJ01: Gombak", "A0: All Stations", d1, 3_000), ("KG18: Bukit Bintang", "A0: All Stations", d2, 11_000)],
    vec![("A0: All Stations", "KJ01: Gombak", old_d, 999_999), ("KG18: Bukit Bintang", "KJ01: Gombak", old_d, 999_999)],
  ])?;

  let temp_path = std::env::temp_dir().join(format!("test-ridership-{}.parquet", std::process::id()));
  std::fs::write(&temp_path, &parquet_bytes)?;
  let aggregated = aggregate_parquet_file(&temp_path, &sample_topology(), &sample_frequencies(), "rapid-rail-kl")?;
  let _ = std::fs::remove_file(&temp_path);

  let bb_all = aggregated.stations.iter().find(|row| row.day_scope == "all" && row.stop_id == "KG18A").ok_or("missing KG18A")?;
  assert_eq!(bb_all.route_id.as_deref(), Some("KGL"));
  assert_eq!(bb_all.sample_days_90d, 2);
  assert_eq!(bb_all.avg_daily_total_90d, 16_500.0);
  assert_eq!(bb_all.busy_score, 100);
  assert_eq!(bb_all.data_as_of, "2026-12-01");

  // Pasar Seni (KG16 & KJ14) receives paid-area transfer footfall: (300 + 100 + 500) / 2 days = 450.0/day.
  let ps_mrt = aggregated.stations.iter().find(|row| row.day_scope == "all" && row.stop_id == "KG16").ok_or("missing KG16")?;
  let ps_lrt = aggregated.stations.iter().find(|row| row.day_scope == "all" && row.stop_id == "KJ14").ok_or("missing KJ14")?;
  assert_eq!(ps_mrt.avg_daily_transfers_90d, 450.0);
  assert_eq!(ps_lrt.avg_daily_transfers_90d, 450.0);

  let find_seg = |scope: &str, route: &str, dir: i64| aggregated.segments.iter().find(|row| row.day_scope == scope && row.route_id == route && row.direction_id == dir);
  let kgl_d0 = find_seg("all", "KGL", 0).ok_or("missing KGL dir 0")?;
  assert_eq!(kgl_d0.avg_daily_onboard_90d, 300.0);
  assert!(kgl_d0.avg_train_load_90d > 0.0);
  assert_eq!(kgl_d0.route_busy_score, 100);
  Ok(())
}

#[tokio::test]
async fn sync_provider_ridership_stages_swaps_both_tables_and_skips_on_304() -> Result<(), Box<dyn std::error::Error>> {
  let d1 = date_days(2026, 12, 1)?;
  let parquet_bytes =
    write_parquet_fixture(&[vec![("A0: All Stations", "KG18: Bukit Bintang", d1, 8_000), ("KG18: Bukit Bintang", "A0: All Stations", d1, 7_000), ("KJ01: Gombak", "KG18: Bukit Bintang", d1, 1_200)]])?;
  let provider = ProviderConfig {
    name: "rapid-rail-kl".to_owned(),
    account: "1".to_owned(),
    is_active: true,
    static_url: "https://example.invalid/".to_owned(),
    static_provider: "prasarana?category=rapid-rail-kl".to_owned(),
    ridership_url: Some("https://example.invalid/prasarana_explorer.parquet".to_owned()),
    fares_url: None,
    database_id: "db-rail".to_owned(),
  };
  let runtime = test_runtime();
  let shutdown = ShutdownSignal::new();

  // Case 1: Fresh sync loads GTFS version + topology + frequencies, stages both tables, swaps atomically, and updates 0_import_progress.
  let gtfs_v1_tag = ridership_version_tag("\"gtfs-v1\"+norm-v1");
  let transport = InMemoryTransport::new();
  transport.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"gtfs-v1\"+norm-v1" })])]); // get_dataset_version
  transport.push_query_response(vec![ok_rows(Vec::new())]); // get_files_progress
  transport.push_query_response(vec![ok_rows(sample_topology_json())]); // fetch_rail_topology
  transport.push_query_response(vec![ok_rows(sample_frequencies_json())]); // fetch_rail_frequencies
  let client = D1Client::with_in_memory(transport.clone(), 5_000, 1_000);
  let fetcher = InMemoryFeedFetcher::new();
  fetcher.push_stream("\"etag-p1\"", Some(u64::try_from(parquet_bytes.len())?), vec![parquet_bytes.clone()]);
  let store = FeedStore::new(fetcher.clone(), Arc::new(TempFeedStorage::new(16 * 1024 * 1024)), 16 * 1024 * 1024, 32 * 1024 * 1024, 64);

  let outcome = sync_provider_ridership(&client, &store, &provider, &runtime, runtime.max_rows_per_workflow, &shutdown).await?;
  assert!(!outcome.skipped);
  assert!(!outcome.write_budget_exhausted);
  assert_eq!(outcome.rows_written, 50);

  let queries = transport.recorded_queries();
  let progress_upsert = queries.iter().find(|q| q.sql.contains("INSERT INTO \"0_import_progress\"")).ok_or("expected progress upsert")?;
  assert_eq!(progress_upsert.params[1], serde_json::json!(format!("\"etag-p1\"+{gtfs_v1_tag}")));

  // Case 2: Subsequent run with same GTFS ETag sends raw If-None-Match and skips cleanly on 304 without querying topology.
  let transport2 = InMemoryTransport::new();
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"gtfs-v1\"+norm-v1" })])]);
  transport2.push_query_response(vec![ok_rows(vec![serde_json::json!({
    "FileName": BUSYNESS_PROGRESS_FILE,
    "CRC": format!("\"etag-p1\"+{gtfs_v1_tag}"),
    "LastProcessedLine": 50,
    "LastProcessedByte": 512,
    "Status": 0
  })])]);
  let client2 = D1Client::with_in_memory(transport2.clone(), 5_000, 1_000);
  let fetcher2 = InMemoryFeedFetcher::new();
  fetcher2.push_not_modified();
  let store2 = FeedStore::new(fetcher2.clone(), Arc::new(TempFeedStorage::new(16 * 1024 * 1024)), 16 * 1024 * 1024, 32 * 1024 * 1024, 64);

  let outcome2 = sync_provider_ridership(&client2, &store2, &provider, &runtime, runtime.max_rows_per_workflow, &shutdown).await?;
  assert!(outcome2.skipped);
  assert_eq!(fetcher2.recorded_requests(), vec![RecordedFeedRequest { url: "https://example.invalid/prasarana_explorer.parquet".to_owned(), if_none_match: Some("\"etag-p1\"".to_owned()) }]);
  assert_eq!(transport2.recorded_queries().len(), 2);

  // Case 3: After a GTFS ETag change (even on a later run after deferral), ridership omits If-None-Match and recomputes.
  let transport3 = InMemoryTransport::new();
  transport3.push_query_response(vec![ok_rows(vec![serde_json::json!({ "ETag": "\"gtfs-v2\"+norm-v1" })])]);
  transport3.push_query_response(vec![ok_rows(vec![serde_json::json!({
    "FileName": BUSYNESS_PROGRESS_FILE,
    "CRC": format!("\"etag-p1\"+{gtfs_v1_tag}"),
    "LastProcessedLine": 50,
    "LastProcessedByte": 512,
    "Status": 0
  })])]);
  transport3.push_query_response(vec![ok_rows(sample_topology_json())]);
  transport3.push_query_response(vec![ok_rows(sample_frequencies_json())]);
  let client3 = D1Client::with_in_memory(transport3.clone(), 5_000, 1_000);
  let fetcher3 = InMemoryFeedFetcher::new();
  fetcher3.push_stream("\"etag-p1\"", Some(u64::try_from(parquet_bytes.len())?), vec![parquet_bytes]);
  let store3 = FeedStore::new(fetcher3.clone(), Arc::new(TempFeedStorage::new(16 * 1024 * 1024)), 16 * 1024 * 1024, 32 * 1024 * 1024, 64);

  let outcome3 = sync_provider_ridership(&client3, &store3, &provider, &runtime, runtime.max_rows_per_workflow, &shutdown).await?;
  assert!(!outcome3.skipped);
  assert_eq!(outcome3.rows_written, 50);
  assert_eq!(fetcher3.recorded_requests(), vec![RecordedFeedRequest { url: "https://example.invalid/prasarana_explorer.parquet".to_owned(), if_none_match: None }]);

  // Case 4: Older algorithm versions, empty/placeholder ETags, and unsupported providers.
  assert_eq!(conditional_ridership_etag("\"etag-p1\"+busyness-v2", BUSYNESS_ALGO_VERSION), None);
  assert_eq!(conditional_ridership_etag("\"etag-p1\"+busyness-v3", BUSYNESS_ALGO_VERSION), Some("\"etag-p1\""));
  assert_eq!(conditional_ridership_etag("no-etag+busyness-v3", BUSYNESS_ALGO_VERSION), None);
  assert_eq!(versioned_ridership_etag("", BUSYNESS_ALGO_VERSION), "");

  let mut unsupported = provider.clone();
  unsupported.name = "ktmb".to_owned();
  let err = sync_provider_ridership(&client3, &store3, &unsupported, &runtime, runtime.max_rows_per_workflow, &shutdown).await.err().ok_or("expected unsupported provider error")?;
  assert!(err.to_string().contains("unsupported provider"));
  Ok(())
}
