use super::*;
use crate::ridership::rapid_rail_kl::{PAID_INTERCHANGE_PAIRS, map_rapid_rail_stop_ids};

fn edge(route_id: &str, direction_id: i64, seq: i64, from: &str, to: &str, times: (&str, &str, Option<&str>)) -> TopologyEdgeRow {
  TopologyEdgeRow {
    route_id: route_id.to_owned(),
    direction_id,
    stop_sequence: seq,
    from_stop_id: from.to_owned(),
    to_stop_id: to.to_owned(),
    direction_headsign: format!("{route_id} dir {direction_id}"),
    sample_departure_time: Some(times.0.to_owned()),
    sample_arrival_time: Some(times.1.to_owned()),
    sample_next_departure_time: times.2.map(str::to_owned),
  }
}

#[test]
fn single_line_shortest_path_accumulates_directional_prefix_sum_exact() -> Result<(), Box<dyn std::error::Error>> {
  let topology = vec![
    edge("KJ", 0, 1, "KJ15", "KJ14", ("06:00:00", "06:02:00", Some("06:02:20"))),
    edge("KJ", 0, 2, "KJ14", "KJ13", ("06:02:20", "06:04:20", Some("06:04:40"))),
    edge("KJ", 1, 1, "KJ13", "KJ14", ("06:00:00", "06:02:00", Some("06:02:20"))),
    edge("KJ", 1, 2, "KJ14", "KJ15", ("06:02:20", "06:04:20", Some("06:04:40"))),
  ];
  let graph = RailGraph::from_topology(&topology, &RouteSupply::default(), PAID_INTERCHANGE_PAIRS);

  let ac = graph.assign_od(&map_rapid_rail_stop_ids("KJ15"), &map_rapid_rail_stop_ids("KJ13")).ok_or("missing KJ15->KJ13")?;
  let ab = graph.assign_od(&map_rapid_rail_stop_ids("KJ15"), &map_rapid_rail_stop_ids("KJ14")).ok_or("missing KJ15->KJ14")?;
  let bc = graph.assign_od(&map_rapid_rail_stop_ids("KJ14"), &map_rapid_rail_stop_ids("KJ13")).ok_or("missing KJ14->KJ13")?;

  let mut loads = vec![0.0_f64; graph.segments().len()];
  for &(s, w) in &ac.segments {
    loads[s] += 100.0 * w;
  }
  for &(s, w) in &ab.segments {
    loads[s] += 50.0 * w;
  }
  for &(s, w) in &bc.segments {
    loads[s] += 30.0 * w;
  }

  assert!((loads[0] - 150.0).abs() < 1e-6);
  assert!((loads[1] - 130.0).abs() < 1e-6);
  assert_eq!(loads[2], 0.0);
  assert_eq!(loads[3], 0.0);
  Ok(())
}

#[test]
fn routing_uses_paid_area_interchanges_including_usj7_brt_and_plaza_rakyat_merdeka() -> Result<(), Box<dyn std::error::Error>> {
  // KJ15 <-> MR1 is unpaid, so KJ15 -> MR1 routes via Masjid Jamek (KJ13<->SP7) + Hang Tuah (SP9<->MR4).
  // BRT5 -> KJ30 routes via paid-area USJ 7 (BRT7<->KJ31).
  // SP8 -> KG18A routes directly via paid-area Plaza Rakyat <-> Merdeka walkway (SP8<->KG17).
  let topology = vec![
    edge("KJ", 0, 1, "KJ15", "KJ14", ("06:00:00", "06:02:00", None)),
    edge("KJ", 0, 2, "KJ14", "KJ13", ("06:02:00", "06:04:00", None)),
    edge("PH", 1, 1, "SP7", "SP8", ("06:00:00", "06:02:00", None)),
    edge("PH", 1, 2, "SP8", "SP9", ("06:02:00", "06:04:00", None)),
    edge("MR", 1, 1, "MR4", "MR1", ("06:00:00", "06:05:00", None)),
    edge("BRT", 0, 1, "BRT5", "BRT7", ("06:00:00", "06:04:00", None)),
    edge("KJ", 0, 3, "KJ31", "KJ30", ("06:00:00", "06:02:00", None)),
    edge("KGL", 0, 1, "KG17", "KG18A", ("06:00:00", "06:02:00", None)),
  ];
  let graph = RailGraph::from_topology(&topology, &RouteSupply::default(), PAID_INTERCHANGE_PAIRS);

  let kj_to_mr = graph.assign_od(&map_rapid_rail_stop_ids("KJ15"), &map_rapid_rail_stop_ids("MR01")).ok_or("expected paid-area path KJ15->MR1")?;
  let traversed: Vec<(&str, &str)> = kj_to_mr.segments.iter().map(|&(idx, _)| (graph.segments()[idx].from_stop_id.as_str(), graph.segments()[idx].to_stop_id.as_str())).collect();
  assert_eq!(traversed, vec![("KJ15", "KJ14"), ("KJ14", "KJ13"), ("SP7", "SP8"), ("SP8", "SP9"), ("MR4", "MR1")]);
  assert_eq!(kj_to_mr.transfer_pairs.len(), 2);

  let brt_to_kj = graph.assign_od(&map_rapid_rail_stop_ids("BRT05"), &map_rapid_rail_stop_ids("KJ30")).ok_or("expected paid-area path BRT5->KJ30 via USJ 7")?;
  let brt_segs: Vec<(&str, &str)> = brt_to_kj.segments.iter().map(|&(idx, _)| (graph.segments()[idx].from_stop_id.as_str(), graph.segments()[idx].to_stop_id.as_str())).collect();
  assert_eq!(brt_segs, vec![("BRT5", "BRT7"), ("KJ31", "KJ30")]);
  assert_eq!(brt_to_kj.transfer_pairs, vec![("BRT7".to_owned(), "KJ31".to_owned(), 1.0)]);

  let sp_to_kgl = graph.assign_od(&map_rapid_rail_stop_ids("AG08"), &map_rapid_rail_stop_ids("KG18")).ok_or("expected paid-area path SP8->KG18A via Merdeka")?;
  assert_eq!(sp_to_kgl.segments.len(), 1);
  assert_eq!(graph.segments()[sp_to_kgl.segments[0].0].from_stop_id, "KG17");
  assert_eq!(graph.segments()[sp_to_kgl.segments[0].0].to_stop_id, "KG18A");
  assert_eq!(sp_to_kgl.transfer_pairs, vec![("SP8".to_owned(), "KG17".to_owned(), 1.0)]);
  Ok(())
}

#[test]
fn shared_faregate_origin_boards_either_line_with_zero_transfer_penalty() -> Result<(), Box<dyn std::error::Error>> {
  let topology = vec![edge("KGL", 0, 1, "KG20", "KG21", ("06:00:00", "06:02:00", None)), edge("PYL", 0, 1, "PY23", "PY24", ("06:00:00", "06:03:00", None))];
  let graph = RailGraph::from_topology(&topology, &RouteSupply::default(), PAID_INTERCHANGE_PAIRS);
  let assignment = graph.assign_od(&map_rapid_rail_stop_ids("KG20"), &map_rapid_rail_stop_ids("PYL24")).ok_or("expected path TRX->PY24")?;
  assert_eq!(assignment.segments.len(), 1);
  assert_eq!(graph.segments()[assignment.segments[0].0].route_id, "PYL");
  assert_eq!(graph.segments()[assignment.segments[0].0].from_stop_id, "PY23");
  assert_eq!(graph.segments()[assignment.segments[0].0].to_stop_id, "PY24");
  assert!(assignment.transfer_pairs.is_empty());
  Ok(())
}

#[test]
fn logit_assignment_splits_parallel_corridors_and_respects_dwell_and_headways() -> Result<(), Box<dyn std::error::Error>> {
  // Parallel paths from PY17/SP3 (Titiwangsa) to PY24/SP11 (Chan Sow Lin):
  // Path A (PYL): PY17 -> PY24 takes 600s (0s separate dwell).
  // Path B (PH):  SP3 -> SP7 -> SP11 takes 590s including 30s dwell at SP7 (vs 560s without dwell).
  let topology = vec![
    edge("PYL", 0, 1, "PY17", "PY24", ("06:00:00", "06:10:00", Some("06:10:00"))),
    edge("PH", 1, 1, "SP3", "SP7", ("06:00:00", "06:05:00", Some("06:05:30"))),
    edge("PH", 1, 2, "SP7", "SP11", ("06:05:30", "06:09:50", Some("06:09:50"))),
  ];
  let freqs = vec![
    FrequencyWindowRow { route_id: "PYL".to_owned(), direction_id: 0, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 360 },
    FrequencyWindowRow { route_id: "PH".to_owned(), direction_id: 1, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 360 },
  ];
  let supply = RouteSupply::from_frequencies(&freqs);
  let graph = RailGraph::from_topology(&topology, &supply, PAID_INTERCHANGE_PAIRS);

  // Origin Titiwangsa (PY17) -> Dest Chan Sow Lin (SP11/AG11):
  // Path 1: PY17 -> PY24 -> exit walk SP11 (600 + 240 = 840s; no train wait on exit)
  // Path 2: PY17 -> transfer SP3 -> SP7 -> SP11 (270 + 180 + 330 + 260 = 1040s <= 840 * 1.25)
  let assignment = graph.assign_od(&map_rapid_rail_stop_ids("PYL17"), &map_rapid_rail_stop_ids("AG11")).ok_or("expected parallel paths")?;
  let pyl_weight = assignment.segments.iter().find(|&&(idx, _)| graph.segments()[idx].route_id == "PYL").map(|&(_, w)| w).unwrap_or(0.0);
  let ph_weight = assignment.segments.iter().find(|&&(idx, _)| graph.segments()[idx].route_id == "PH").map(|&(_, w)| w).unwrap_or(0.0);

  assert!(pyl_weight > 0.5 && pyl_weight < 1.0, "expected faster PYL path to carry majority share, got {pyl_weight}");
  assert!(ph_weight > 0.0 && ph_weight < 0.5, "expected competing PH path to carry minority share, got {ph_weight}");
  assert!((pyl_weight + ph_weight - 1.0).abs() < 1e-6, "logit probabilities must sum to 1.0");
  Ok(())
}

#[test]
fn exit_walkway_does_not_add_destination_headway_wait() -> Result<(), Box<dyn std::error::Error>> {
  // With a 1200s PH headway (600s half-headway), a phantom exit wait at SP11 would make
  // PYL (600 + 240 + 600 = 1440s) appear slower than PH (270 + 600 + 200 = 1070s).
  // Without phantom exit wait, PYL is 840s and strictly beats PH (1070s).
  let topology = vec![edge("PYL", 0, 1, "PY17", "PY24", ("06:00:00", "06:10:00", Some("06:10:00"))), edge("PH", 1, 1, "SP3", "SP11", ("06:00:00", "06:03:20", Some("06:03:20")))];
  let freqs = vec![
    FrequencyWindowRow { route_id: "PYL".to_owned(), direction_id: 0, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 360 },
    FrequencyWindowRow { route_id: "PH".to_owned(), direction_id: 1, days_mask: 0b111_1111, start_time: "06:00:00".to_owned(), end_time: "22:00:00".to_owned(), headway_secs: 1200 },
  ];
  let supply = RouteSupply::from_frequencies(&freqs);
  let graph = RailGraph::from_topology(&topology, &supply, PAID_INTERCHANGE_PAIRS);

  let assignment = graph.assign_od(&map_rapid_rail_stop_ids("PYL17"), &map_rapid_rail_stop_ids("AG11")).ok_or("expected path")?;
  let pyl_weight = assignment.segments.iter().find(|&&(idx, _)| graph.segments()[idx].route_id == "PYL").map(|&(_, w)| w).unwrap_or(0.0);
  assert!(pyl_weight > 0.9, "expected direct PYL ride with exit walk to beat slow-headway PH transfer, got {pyl_weight}");
  Ok(())
}
