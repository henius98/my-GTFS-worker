use super::*;
use crate::feed::tests::zip_bytes;
use std::io::Cursor;

fn read_zip_entry(archive_bytes: &[u8], name: &str) -> Result<String, Box<dyn std::error::Error>> {
  let mut archive = ZipArchive::new(Cursor::new(archive_bytes))?;
  let mut entry = archive.by_name(name)?;
  let mut out = String::new();
  entry.read_to_string(&mut out)?;
  Ok(out)
}

type ParsedCsv = (Vec<String>, Vec<Vec<String>>);

fn parse_csv_rows(csv_text: &str) -> Result<ParsedCsv, Box<dyn std::error::Error>> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(csv_text.as_bytes());
  let headers = reader.headers()?.iter().map(|h| normalize_header(h).to_owned()).collect();
  let mut rows = Vec::new();
  for record in reader.records() {
    rows.push(record?.iter().map(str::to_owned).collect());
  }
  Ok((headers, rows))
}

fn fixture_rapid_rail_kl_entries(include_shape_dist: bool) -> Vec<(&'static str, Vec<u8>)> {
  let routes = concat!(
    "route_id,agency_id,route_short_name,route_long_name,route_desc,route_type,route_color,route_text_color,category,status\n",
    "AG,rapidrail,AGL,Ampang Line,Ampang ~ Sentul Timur,1,e57200,FFFFFF,LRT,valid\n",
    "PH,rapidrail,SPL,Sri Petaling Line,Putra Height ~ Sentul Timur,1,76232f,FFFFFF,LRT,valid\n",
  );

  let trips = concat!(
    "route_id,service_id,trip_id,trip_headsign,direction_id,shape_id\n",
    "AG,MonFri,AGL_MonFri_0,From Ampang to Sentul Timur,0,shp_AG_0\n",
    "AG,Sat,AGL_Sat_0,Sentul Timur,0,shp_AG_0\n",
    "AG,MonFri,AGL_MonFri_1,From Sentul Timur to Ampang,1,shp_AG_1\n",
    "AG,Sat,AGL_Sat_1,Ampang,1,shp_AG_1\n",
    "PH,MonFri,SPL_MonFri_0,From Putra Heights to Sentul Timur,0,shp_PH_0\n",
    "PH,MonFri,SPL_MonFri_1,From Sentul Timur to Putra Heights,1,shp_PH_1\n",
  );

  let stops = concat!(
    "stop_id,stop_name,stop_lat,stop_lon,route_id\n",
    "AG18,AMPANG,3.150318,101.760049,AG\n",
    "AG17,CAHAYA,3.140575,101.756677,AG\n",
    "AG16,CEMPAKA,3.138324,101.752979,AG\n",
    "AG15,PANDAN INDAH,3.134581,101.746509,AG\n",
    "AG14,PANDAN JAYA,3.130141,101.739122,AG\n",
    "AG13,MALURI,3.12329,101.727283,AG\n",
    "AG12,MIHARJA,3.120973,101.717922,AG\n",
    "AG11,CHAN SOW LIN,3.128105,101.715637,AG\n",
    "AG10,PUDU,3.134879,101.711957,AG\n",
    "AG9,HANG TUAH,3.140012,101.705984,AG\n",
    "AG1,SENTUL TIMUR,3.185897,101.695217,AG\n",
    "SP31,PUTRA HEIGHTS,2.996016,101.575521,PH\n",
    "SP11,CHAN SOW LIN,3.128105,101.715637,PH\n",
    "SP10,PUDU,3.134879,101.711957,PH\n",
    "SP1,SENTUL TIMUR,3.185897,101.695217,PH\n",
  );

  // Includes UTF-8 BOM and unpadded H:MM:SS times matching upstream RapidKL feed.
  let stop_times = concat!(
    "\u{feff}route_id,direction_id,trip_id,arrival_time,departure_time,stop_id,stop_sequence\n",
    "AGL,0,AGL_MonFri_0,6:00:00,6:00:18,AG18,1\n",
    "AGL,0,AGL_MonFri_0,6:02:03,6:02:21,AG17,2\n",
    "AGL,0,AGL_MonFri_0,6:03:15,6:03:33,AG16,3\n",
    "AGL,0,AGL_MonFri_0,6:04:43,6:05:01,AG15,4\n",
    "AGL,0,AGL_MonFri_0,6:06:21,6:06:39,AG14,5\n",
    "AGL,0,AGL_MonFri_0,6:08:28,6:08:46,AG13,6\n",
    "AGL,0,AGL_MonFri_0,6:10:09,6:10:27,AG12,7\n",
    "AGL,0,AGL_MonFri_0,6:11:49,6:12:07,AG11,8\n",
    "AGL,0,AGL_MonFri_0,6:13:34,6:13:52,AG10,9\n",
    "AGL,0,AGL_MonFri_0,6:15:05,6:15:23,AG9,10\n",
    "AGL,0,AGL_MonFri_0,6:27:47,6:28:05,AG1,18\n",
    "AGL,1,AGL_MonFri_1,6:00:00,6:00:18,AG1,1\n",
    "AGL,1,AGL_MonFri_1,6:12:42,6:13:00,AG9,9\n",
    "AGL,1,AGL_MonFri_1,6:14:13,6:14:31,AG10,10\n",
    "AGL,1,AGL_MonFri_1,6:15:58,6:16:16,AG11,11\n",
    "AGL,1,AGL_MonFri_1,6:17:32,6:17:50,AG12,12\n",
    "AGL,1,AGL_MonFri_1,6:19:16,6:19:34,AG13,13\n",
    "AGL,1,AGL_MonFri_1,6:21:22,6:21:40,AG14,14\n",
    "AGL,1,AGL_MonFri_1,6:23:01,6:23:19,AG15,15\n",
    "AGL,1,AGL_MonFri_1,6:24:31,6:24:49,AG16,16\n",
    "AGL,1,AGL_MonFri_1,6:25:45,6:26:03,AG17,17\n",
    "AGL,1,AGL_MonFri_1,6:28:02,6:28:20,AG18,18\n",
    "SPL,0,SPL_MonFri_0,6:00:00,6:00:18,SP31,1\n",
    "SPL,0,SPL_MonFri_0,6:40:00,6:40:18,SP11,20\n",
    "SPL,0,SPL_MonFri_0,6:41:45,6:42:03,SP10,21\n",
    "SPL,0,SPL_MonFri_0,6:55:58,6:56:16,SP1,29\n",
    "SPL,1,SPL_MonFri_1,6:00:00,6:00:18,SP1,1\n",
    "SPL,1,SPL_MonFri_1,6:14:13,6:14:31,SP10,10\n",
    "SPL,1,SPL_MonFri_1,6:15:58,6:16:16,SP11,11\n",
    "SPL,1,SPL_MonFri_1,6:55:58,6:56:16,SP31,29\n",
  );

  let shapes = if include_shape_dist {
    concat!(
      "shape_id,shape_pt_lon,shape_pt_lat,shape_pt_sequence,shape_dist_traveled\n",
      "shp_AG_0,101.760359,3.150787,1,0\n",
      "shp_AG_0,101.717873,3.121031,2,6000\n",
      "shp_AG_0,101.71558,3.127923,3,7000\n",
      "shp_AG_0,101.715645,3.128252,4,7040\n",
      "shp_AG_0,101.711957,3.134879,5,8000\n",
      "shp_AG_0,101.695208,3.186597,6,14000\n",
      "shp_AG_1,101.695208,3.186597,1,0\n",
      "shp_AG_1,101.711957,3.134879,2,6000\n",
      "shp_AG_1,101.715645,3.128252,3,6960\n",
      "shp_AG_1,101.71558,3.127923,4,7000\n",
      "shp_AG_1,101.717873,3.121031,5,8000\n",
      "shp_AG_1,101.760359,3.150787,6,14000\n",
      "shp_PH_0,101.57332,2.997137,1,0\n",
      "shp_PH_0,101.715637,3.128105,2,20000\n",
      "shp_PH_0,101.695208,3.186597,3,27000\n",
      "shp_PH_1,101.695208,3.186597,1,0\n",
      "shp_PH_1,101.715637,3.128105,2,7000\n",
      "shp_PH_1,101.57332,2.997137,3,27000\n",
    )
  } else {
    concat!(
      "shape_id,shape_pt_lon,shape_pt_lat,shape_pt_sequence\n",
      "shp_AG_0,101.760359,3.150787,1\n",
      "shp_AG_0,101.717873,3.121031,2\n",
      "shp_AG_0,101.71558,3.127923,3\n",
      "shp_AG_0,101.715645,3.128252,4\n",
      "shp_AG_0,101.711957,3.134879,5\n",
      "shp_AG_0,101.695208,3.186597,6\n",
      "shp_AG_1,101.695208,3.186597,1\n",
      "shp_AG_1,101.711957,3.134879,2\n",
      "shp_AG_1,101.715645,3.128252,3\n",
      "shp_AG_1,101.71558,3.127923,4\n",
      "shp_AG_1,101.717873,3.121031,5\n",
      "shp_AG_1,101.760359,3.150787,6\n",
      "shp_PH_0,101.57332,2.997137,1\n",
      "shp_PH_0,101.715637,3.128105,2\n",
      "shp_PH_0,101.695208,3.186597,3\n",
      "shp_PH_1,101.695208,3.186597,1\n",
      "shp_PH_1,101.715637,3.128105,2\n",
      "shp_PH_1,101.57332,2.997137,3\n",
    )
  };

  let frequencies = concat!(
    "trip_id     , start_time, end_time, headway_secs\n",
    "AGL_MonFri_0, 6:00:00   , 9:00:00 ,          180\n",
    "AGL_MonFri_1, 6:00:00   , 9:00:00 ,          180\n",
    "SPL_MonFri_0, 6:00:00   , 9:00:00 ,          180\n",
    "SPL_MonFri_1, 6:00:00   , 9:00:00 ,          180\n",
  );

  vec![
    ("routes.txt", routes.as_bytes().to_vec()),
    ("trips.txt", trips.as_bytes().to_vec()),
    ("stops.txt", stops.as_bytes().to_vec()),
    ("stop_times.txt", stop_times.as_bytes().to_vec()),
    ("shapes.txt", shapes.as_bytes().to_vec()),
    ("frequencies.txt", frequencies.as_bytes().to_vec()),
  ]
}

#[test]
fn rapid_rail_kl_normalization_updates_ag_and_preserves_ph() -> Result<(), Box<dyn std::error::Error>> {
  let entries = fixture_rapid_rail_kl_entries(true);
  let entry_refs: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (*name, bytes.as_slice())).collect();
  let raw_zip = zip_bytes(&entry_refs)?;

  let mut normalized_buf = Cursor::new(Vec::new());
  let changed = normalize_provider_zip("rapid-rail-kl", Cursor::new(&raw_zip), &mut normalized_buf, 16 * 1024 * 1024, 64)?;
  assert!(changed);
  let normalized_zip = normalized_buf.into_inner();

  // 1. routes.txt: AG route_desc updated, PH untouched.
  let (_, route_rows) = parse_csv_rows(&read_zip_entry(&normalized_zip, "routes.txt")?)?;
  assert_eq!(route_rows.len(), 2);
  assert_eq!(route_rows[0][0], "AG");
  assert_eq!(route_rows[0][4], "Ampang ~ Chan Sow Lin");
  assert_eq!(route_rows[1][0], "PH");
  assert_eq!(route_rows[1][4], "Putra Height ~ Sentul Timur");

  // 2. trips.txt: AG headsigns updated from Sentul Timur -> Chan Sow Lin, SPL unchanged.
  let (_, trip_rows) = parse_csv_rows(&read_zip_entry(&normalized_zip, "trips.txt")?)?;
  let headsign_for = |trip_id: &str| -> Option<String> { trip_rows.iter().find(|row| row[2] == trip_id).map(|row| row[3].clone()) };
  assert_eq!(headsign_for("AGL_MonFri_0").as_deref(), Some("From Ampang to Chan Sow Lin"));
  assert_eq!(headsign_for("AGL_Sat_0").as_deref(), Some("Chan Sow Lin"));
  assert_eq!(headsign_for("AGL_MonFri_1").as_deref(), Some("From Chan Sow Lin to Ampang"));
  assert_eq!(headsign_for("AGL_Sat_1").as_deref(), Some("Ampang"));
  assert_eq!(headsign_for("SPL_MonFri_0").as_deref(), Some("From Putra Heights to Sentul Timur"));
  assert_eq!(headsign_for("SPL_MonFri_1").as_deref(), Some("From Sentul Timur to Putra Heights"));

  // 3. stops.txt: AG1-AG10 removed, AG11-AG18 and SP1-SP31 retained.
  let (_, stop_rows) = parse_csv_rows(&read_zip_entry(&normalized_zip, "stops.txt")?)?;
  let stop_ids: Vec<&str> = stop_rows.iter().map(|row| row[0].as_str()).collect();
  assert_eq!(stop_ids, vec!["AG18", "AG17", "AG16", "AG15", "AG14", "AG13", "AG12", "AG11", "SP31", "SP11", "SP10", "SP1"]);

  // 4. stop_times.txt: AGL_*_0 keeps AG18 (06:00:00) -> AG11 (06:11:49), AGL_*_1 rebases AG11 -> 06:00:00 (-00:15:58) to AG18 (06:12:04), SPL untouched.
  let (_, st_rows) = parse_csv_rows(&read_zip_entry(&normalized_zip, "stop_times.txt")?)?;
  let trip_rows_for = |trip_id: &str| -> Vec<&Vec<String>> { st_rows.iter().filter(|row| row[2] == trip_id).collect() };

  let ag0 = trip_rows_for("AGL_MonFri_0");
  assert_eq!(ag0.len(), 8);
  assert_eq!(ag0.iter().map(|r| r[5].as_str()).collect::<Vec<_>>(), vec!["AG18", "AG17", "AG16", "AG15", "AG14", "AG13", "AG12", "AG11"]);
  assert_eq!(ag0.iter().map(|r| r[6].as_str()).collect::<Vec<_>>(), vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
  assert_eq!(
    ag0.iter().map(|r| (r[3].as_str(), r[4].as_str())).collect::<Vec<_>>(),
    vec![
      ("06:00:00", "06:00:18"),
      ("06:02:03", "06:02:21"),
      ("06:03:15", "06:03:33"),
      ("06:04:43", "06:05:01"),
      ("06:06:21", "06:06:39"),
      ("06:08:28", "06:08:46"),
      ("06:10:09", "06:10:27"),
      ("06:11:49", "06:12:07"),
    ]
  );

  let ag1 = trip_rows_for("AGL_MonFri_1");
  assert_eq!(ag1.len(), 8);
  assert_eq!(ag1.iter().map(|r| r[5].as_str()).collect::<Vec<_>>(), vec!["AG11", "AG12", "AG13", "AG14", "AG15", "AG16", "AG17", "AG18"]);
  assert_eq!(ag1.iter().map(|r| r[6].as_str()).collect::<Vec<_>>(), vec!["1", "2", "3", "4", "5", "6", "7", "8"]);
  assert_eq!(
    ag1.iter().map(|r| (r[3].as_str(), r[4].as_str())).collect::<Vec<_>>(),
    vec![
      ("06:00:00", "06:00:18"),
      ("06:01:34", "06:01:52"),
      ("06:03:18", "06:03:36"),
      ("06:05:24", "06:05:42"),
      ("06:07:03", "06:07:21"),
      ("06:08:33", "06:08:51"),
      ("06:09:47", "06:10:05"),
      ("06:12:04", "06:12:22"),
    ]
  );

  let spl0 = trip_rows_for("SPL_MonFri_0");
  assert_eq!(spl0.iter().map(|r| r[5].as_str()).collect::<Vec<_>>(), vec!["SP31", "SP11", "SP10", "SP1"]);
  assert_eq!(spl0[0][3], "6:00:00");
  let spl1 = trip_rows_for("SPL_MonFri_1");
  assert_eq!(spl1.iter().map(|r| r[5].as_str()).collect::<Vec<_>>(), vec!["SP1", "SP10", "SP11", "SP31"]);
  assert_eq!(spl1[2][3], "6:15:58");

  // 5. shapes.txt: shp_AG_0 ends at projected AG11, shp_AG_1 starts at projected AG11, shape_dist_traveled updated, shp_PH_* untouched.
  let (_, shape_rows) = parse_csv_rows(&read_zip_entry(&normalized_zip, "shapes.txt")?)?;
  let shape_for = |shape_id: &str| -> Vec<&Vec<String>> { shape_rows.iter().filter(|row| row[0] == shape_id).collect() };

  let shp_ag0 = shape_for("shp_AG_0");
  assert_eq!(shp_ag0.len(), 4);
  assert_eq!(shp_ag0.iter().map(|r| r[3].as_str()).collect::<Vec<_>>(), vec!["1", "2", "3", "4"]);
  let ag0_end_lon: f64 = shp_ag0[3][1].parse()?;
  let ag0_end_lat: f64 = shp_ag0[3][2].parse()?;
  assert!((ag0_end_lat - 3.128105).abs() < 1e-4, "expected shp_AG_0 end lat near AG11, got {ag0_end_lat}");
  assert!((ag0_end_lon - 101.715637).abs() < 1e-4, "expected shp_AG_0 end lon near AG11, got {ag0_end_lon}");
  let ag0_end_dist: f64 = shp_ag0[3][4].parse()?;
  assert!(ag0_end_dist > 7000.0 && ag0_end_dist < 7040.0, "expected interpolated distance in (7000, 7040), got {ag0_end_dist}");

  let shp_ag1 = shape_for("shp_AG_1");
  assert_eq!(shp_ag1.len(), 4);
  assert_eq!(shp_ag1.iter().map(|r| r[3].as_str()).collect::<Vec<_>>(), vec!["1", "2", "3", "4"]);
  let ag1_start_lon: f64 = shp_ag1[0][1].parse()?;
  let ag1_start_lat: f64 = shp_ag1[0][2].parse()?;
  assert!((ag1_start_lat - ag0_end_lat).abs() < 1e-12);
  assert!((ag1_start_lon - ag0_end_lon).abs() < 1e-12);
  let ag1_start_dist: f64 = shp_ag1[0][4].parse()?;
  let ag1_end_dist: f64 = shp_ag1[3][4].parse()?;
  assert!((ag1_start_dist - 0.0).abs() < 1e-9);
  assert!((ag1_end_dist - ag0_end_dist).abs() < 1e-6);

  assert_eq!(shape_for("shp_PH_0").len(), 3);
  assert_eq!(shape_for("shp_PH_1").len(), 3);

  // 6. frequencies.txt: untouched verbatim.
  let original_freq = entries.iter().find(|(name, _)| *name == "frequencies.txt").map(|(_, bytes)| bytes.as_slice()).ok_or("missing frequencies")?;
  assert_eq!(read_zip_entry(&normalized_zip, "frequencies.txt")?.as_bytes(), original_freq);

  // 7. Re-running normalization on the normalized output is an exact no-op.
  let mut second_pass = Cursor::new(Vec::new());
  let second_changed = normalize_provider_zip("rapid-rail-kl", Cursor::new(&normalized_zip), &mut second_pass, 16 * 1024 * 1024, 64)?;
  assert!(!second_changed, "second normalization pass must be a safe no-op");
  assert!(second_pass.into_inner().is_empty());

  Ok(())
}

#[test]
fn already_truncated_upstream_ag_feed_is_safe_noop() -> Result<(), Box<dyn std::error::Error>> {
  let routes = concat!("route_id,agency_id,route_short_name,route_long_name,route_desc,route_type\n", "AG,rapidrail,AGL,Ampang Line,Ampang - Chan Sow Lin,1\n",);
  let trips = concat!(
    "route_id,service_id,trip_id,trip_headsign,direction_id,shape_id\n",
    "AG,MonFri,AGL_MonFri_0,From Ampang to Chan Sow Lin,0,shp_AG_0\n",
    "AG,MonFri,AGL_MonFri_1,From Chan Sow Lin to Ampang,1,shp_AG_1\n",
  );
  let stops = concat!("stop_id,stop_name,stop_lat,stop_lon,route_id\n", "AG18,AMPANG,3.150318,101.760049,AG\n", "AG12,MIHARJA,3.120973,101.717922,AG\n", "AG11,CHAN SOW LIN,3.128105,101.715637,AG\n",);
  // Valid non-1..=N stop_sequence and shape_pt_sequence values must also stay untouched when already truncated.
  let stop_times = concat!(
    "route_id,direction_id,trip_id,arrival_time,departure_time,stop_id,stop_sequence\n",
    "AGL,0,AGL_MonFri_0,06:00:00,06:00:18,AG18,10\n",
    "AGL,0,AGL_MonFri_0,06:10:09,06:10:27,AG12,20\n",
    "AGL,0,AGL_MonFri_0,06:11:49,06:12:07,AG11,30\n",
    "AGL,1,AGL_MonFri_1,06:00:00,06:00:18,AG11,10\n",
    "AGL,1,AGL_MonFri_1,06:01:34,06:01:52,AG12,20\n",
    "AGL,1,AGL_MonFri_1,06:12:04,06:12:22,AG18,30\n",
  );
  // Shapes already truncated at AG11 (including 6-decimal rounded coordinates).
  let shapes = concat!(
    "shape_id,shape_pt_lon,shape_pt_lat,shape_pt_sequence\n",
    "shp_AG_0,101.760359,3.150787,100\n",
    "shp_AG_0,101.71558,3.127923,200\n",
    "shp_AG_0,101.715617,3.128109,300\n",
    "shp_AG_1,101.715617,3.128109,100\n",
    "shp_AG_1,101.71558,3.127923,200\n",
    "shp_AG_1,101.760359,3.150787,300\n",
  );
  let frequencies = concat!("trip_id,start_time,end_time,headway_secs\n", "AGL_MonFri_0,06:00:00,09:00:00,180\n", "AGL_MonFri_1,06:00:00,09:00:00,180\n",);

  let raw_zip = zip_bytes(&[
    ("routes.txt", routes.as_bytes()),
    ("trips.txt", trips.as_bytes()),
    ("stops.txt", stops.as_bytes()),
    ("stop_times.txt", stop_times.as_bytes()),
    ("shapes.txt", shapes.as_bytes()),
    ("frequencies.txt", frequencies.as_bytes()),
  ])?;

  let mut out = Cursor::new(Vec::new());
  let changed = normalize_provider_zip("rapid-rail-kl", Cursor::new(&raw_zip), &mut out, 16 * 1024 * 1024, 64)?;
  assert!(!changed, "already-truncated AG feed must be a safe no-op");
  assert!(out.into_inner().is_empty());
  Ok(())
}

#[test]
fn non_rapid_rail_kl_provider_is_never_normalized() -> Result<(), Box<dyn std::error::Error>> {
  let entries = fixture_rapid_rail_kl_entries(false);
  let entry_refs: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (*name, bytes.as_slice())).collect();
  let raw_zip = zip_bytes(&entry_refs)?;

  for provider in ["ktmb", "rapid-bus-kl", "rapid-bus-penang", "mybas-johor"] {
    let mut out = Cursor::new(Vec::new());
    let changed = normalize_provider_zip(provider, Cursor::new(&raw_zip), &mut out, 16 * 1024 * 1024, 64)?;
    assert!(!changed, "{provider} must not be normalized");
    assert!(out.into_inner().is_empty());
  }
  Ok(())
}

#[test]
fn short_final_segment_ending_at_ag11_is_safe_noop() -> Result<(), Box<dyn std::error::Error>> {
  let trips = "route_id,service_id,trip_id,trip_headsign,direction_id,shape_id\nAG,MonFri,AGL_MonFri_0,Chan Sow Lin,0,shp_AG_0\n";
  let stops = "stop_id,stop_name,stop_lat,stop_lon\nAG11,CHAN SOW LIN,3.128105,101.715637\n";
  // Final two vertices are ~5 cm apart (< PROJECTION_VERTEX_SNAP_DEG) ending directly at AG11.
  let shapes = concat!("shape_id,shape_pt_lon,shape_pt_lat,shape_pt_sequence\n", "shp_AG_0,101.760359,3.150787,1\n", "shp_AG_0,101.715637,3.1281046,2\n", "shp_AG_0,101.715637,3.128105,3\n",);
  let raw_zip = zip_bytes(&[("trips.txt", trips.as_bytes()), ("stops.txt", stops.as_bytes()), ("shapes.txt", shapes.as_bytes())])?;

  let mut out = Cursor::new(Vec::new());
  let changed = normalize_provider_zip("rapid-rail-kl", Cursor::new(&raw_zip), &mut out, 16 * 1024 * 1024, 64)?;
  assert!(!changed, "short final segment ending at AG11 must not drop its end vertex");
  assert!(out.into_inner().is_empty());
  Ok(())
}

#[test]
fn dataset_etag_versioning_forces_one_resync_and_preserves_304_afterward() {
  let rrkl_tagged = versioned_dataset_etag("rapid-rail-kl", "\"raw\"");
  assert!(rrkl_tagged.starts_with("\"raw\"+norm-v1-s"), "{rrkl_tagged}");
  assert_eq!(conditional_etag("rapid-rail-kl", ""), None);
  assert_eq!(conditional_etag("rapid-rail-kl", "\"raw\""), None);
  assert_eq!(conditional_etag("rapid-rail-kl", "\"raw\"+norm-v0"), None);
  assert_eq!(conditional_etag("rapid-rail-kl", "+norm-v1"), None);
  assert_eq!(conditional_etag("rapid-rail-kl", &rrkl_tagged), Some("\"raw\""));
  assert_eq!(versioned_dataset_etag("rapid-rail-kl", ""), "");

  let ktmb_tagged = versioned_dataset_etag("ktmb", "\"raw\"");
  assert!(ktmb_tagged.starts_with("\"raw\"+s"), "{ktmb_tagged}");
  assert_eq!(conditional_etag("ktmb", "\"raw\""), None);
  assert_eq!(conditional_etag("ktmb", &ktmb_tagged), Some("\"raw\""));
}
