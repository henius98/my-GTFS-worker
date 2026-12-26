use crate::format::parse_gtfs_time_secs;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};

const DEFAULT_SEGMENT_TRAVEL_SECS: u32 = 120;
const DEFAULT_HEADWAY_SECS: u32 = 300;
const MAX_K_PATHS: usize = 3;
const MAX_DETOUR_RATIO: f64 = 1.25;
const MAX_DETOUR_EXTRA_SECS: u32 = 480;
const LOGIT_SCALE_SECS: f64 = 180.0;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TopologyEdgeRow {
  pub route_id: String,
  pub direction_id: i64,
  pub stop_sequence: i64,
  pub from_stop_id: String,
  pub to_stop_id: String,
  pub direction_headsign: String,
  pub sample_departure_time: Option<String>,
  pub sample_arrival_time: Option<String>,
  pub sample_next_departure_time: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrequencyWindowRow {
  pub route_id: String,
  pub direction_id: i64,
  pub days_mask: u8,
  pub start_time: String,
  pub end_time: String,
  pub headway_secs: u32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct RouteSupply {
  /// `(route_id, direction_id, day_scope) -> scheduled daily trips`.
  daily_trips: HashMap<(String, i64, &'static str), f64>,
  /// `route_id -> mean headway in seconds across the week`.
  route_headway_secs: HashMap<String, u32>,
}

impl RouteSupply {
  pub(crate) fn from_frequencies(rows: &[FrequencyWindowRow]) -> Self {
    const WEEKDAY_SCOPES: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

    let mut per_dir_day: HashMap<(String, i64), ([f64; 7], [f64; 7])> = HashMap::new();
    for row in rows {
      let (Some(start), Some(end)) = (parse_gtfs_time_secs(&row.start_time), parse_gtfs_time_secs(&row.end_time)) else {
        continue;
      };
      if end <= start || row.headway_secs == 0 {
        continue;
      }
      let duration = f64::from(end - start);
      let trips = duration / f64::from(row.headway_secs);
      let entry = per_dir_day.entry((row.route_id.clone(), row.direction_id)).or_insert(([0.0; 7], [0.0; 7]));
      for day_idx in 0..7 {
        if (row.days_mask & (1_u8 << day_idx)) != 0 {
          entry.0[day_idx] += trips;
          entry.1[day_idx] += duration;
        }
      }
    }

    let mut daily_trips = HashMap::new();
    let mut route_totals: HashMap<String, (f64, f64)> = HashMap::new();

    for ((route_id, direction_id), (trips_by_day, duration_by_day)) in per_dir_day {
      for (day_idx, scope) in WEEKDAY_SCOPES.iter().enumerate() {
        if trips_by_day[day_idx] > 0.0 {
          daily_trips.insert((route_id.clone(), direction_id, *scope), trips_by_day[day_idx]);
        }
      }

      let weekday_active: Vec<f64> = trips_by_day[0..5].iter().copied().filter(|&v| v > 0.0).collect();
      if !weekday_active.is_empty() {
        let avg = weekday_active.iter().sum::<f64>() / weekday_active.len() as f64;
        daily_trips.insert((route_id.clone(), direction_id, "weekday"), avg);
      }

      let weekend_active: Vec<f64> = trips_by_day[5..7].iter().copied().filter(|&v| v > 0.0).collect();
      if !weekend_active.is_empty() {
        let avg = weekend_active.iter().sum::<f64>() / weekend_active.len() as f64;
        daily_trips.insert((route_id.clone(), direction_id, "weekend"), avg);
      }

      let all_active: Vec<f64> = trips_by_day.iter().copied().filter(|&v| v > 0.0).collect();
      if !all_active.is_empty() {
        let avg = all_active.iter().sum::<f64>() / all_active.len() as f64;
        daily_trips.insert((route_id.clone(), direction_id, "all"), avg);
      }

      let total_trips: f64 = trips_by_day.iter().sum();
      let total_duration: f64 = duration_by_day.iter().sum();
      if total_trips > 0.0 && total_duration > 0.0 {
        let agg = route_totals.entry(route_id).or_insert((0.0, 0.0));
        agg.0 += total_trips;
        agg.1 += total_duration;
      }
    }

    let route_headway_secs = route_totals
      .into_iter()
      .filter_map(|(route_id, (trips, duration))| {
        if trips > 0.0 {
          let mean = (duration / trips).round().clamp(60.0, 3600.0) as u32;
          Some((route_id, mean))
        } else {
          None
        }
      })
      .collect();

    Self { daily_trips, route_headway_secs }
  }

  pub(crate) fn daily_trips(&self, route_id: &str, direction_id: i64, day_scope: &'static str) -> Option<f64> {
    self.daily_trips.get(&(route_id.to_owned(), direction_id, day_scope)).or_else(|| self.daily_trips.get(&(route_id.to_owned(), direction_id, "all"))).copied()
  }

  pub(crate) fn route_mean_headway_secs(&self, route_id: &str) -> u32 {
    self.route_headway_secs.get(route_id).copied().unwrap_or(DEFAULT_HEADWAY_SECS)
  }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SegmentInfo {
  pub(crate) route_id: String,
  pub(crate) direction_id: i64,
  pub(crate) stop_sequence: i64,
  pub(crate) from_stop_id: String,
  pub(crate) to_stop_id: String,
  pub(crate) direction_headsign: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RouteAssignment {
  pub(crate) segments: Vec<(usize, f64)>,
  pub(crate) transfer_pairs: Vec<(String, String, f64)>,
}

#[derive(Clone, Copy, Debug)]
struct GraphEdge {
  to: usize,
  weight_secs: u32,
  segment_idx: Option<usize>,
}

#[derive(Clone, Debug)]
struct ResolvedPath {
  nodes: Vec<usize>,
  segments: Vec<Option<usize>>,
  cost: u32,
}

struct GraphNode {
  stop_id: String,
  route_id: Option<String>,
  headway_secs: u32,
  edges: Vec<GraphEdge>,
}

pub(crate) struct RailGraph {
  segments: Vec<SegmentInfo>,
  nodes: Vec<GraphNode>,
  stop_to_node: HashMap<String, usize>,
}

fn edge_travel_secs(departure: Option<&str>, next_departure: Option<&str>, next_arrival: Option<&str>) -> u32 {
  let Some(dep) = departure.and_then(parse_gtfs_time_secs) else {
    return DEFAULT_SEGMENT_TRAVEL_SECS;
  };
  if let Some(next_dep) = next_departure.and_then(parse_gtfs_time_secs)
    && next_dep > dep
  {
    return next_dep - dep;
  }
  if let Some(next_arr) = next_arrival.and_then(parse_gtfs_time_secs)
    && next_arr > dep
  {
    return next_arr - dep;
  }
  DEFAULT_SEGMENT_TRAVEL_SECS
}

impl RailGraph {
  pub(crate) fn from_topology(edges: &[TopologyEdgeRow], supply: &RouteSupply, interchanges: &[(&str, &str, u32)]) -> Self {
    let mut stop_to_node: HashMap<String, usize> = HashMap::new();
    let mut nodes: Vec<GraphNode> = Vec::new();
    let mut segments: Vec<SegmentInfo> = Vec::with_capacity(edges.len());

    let intern = |stop_id: &str, route_id: &str, stop_to_node: &mut HashMap<String, usize>, nodes: &mut Vec<GraphNode>| -> usize {
      if let Some(&idx) = stop_to_node.get(stop_id) {
        match &mut nodes[idx].route_id {
          Some(existing) if route_id < existing.as_str() => *existing = route_id.to_owned(),
          None => nodes[idx].route_id = Some(route_id.to_owned()),
          _ => {}
        }
        return idx;
      }
      let idx = nodes.len();
      stop_to_node.insert(stop_id.to_owned(), idx);
      nodes.push(GraphNode { stop_id: stop_id.to_owned(), route_id: Some(route_id.to_owned()), headway_secs: DEFAULT_HEADWAY_SECS, edges: Vec::new() });
      idx
    };

    for row in edges {
      let from_node = intern(&row.from_stop_id, &row.route_id, &mut stop_to_node, &mut nodes);
      let to_node = intern(&row.to_stop_id, &row.route_id, &mut stop_to_node, &mut nodes);
      let segment_idx = segments.len();
      let weight_secs = edge_travel_secs(row.sample_departure_time.as_deref(), row.sample_next_departure_time.as_deref(), row.sample_arrival_time.as_deref());
      segments.push(SegmentInfo {
        route_id: row.route_id.clone(),
        direction_id: row.direction_id,
        stop_sequence: row.stop_sequence,
        from_stop_id: row.from_stop_id.clone(),
        to_stop_id: row.to_stop_id.clone(),
        direction_headsign: row.direction_headsign.clone(),
      });
      nodes[from_node].edges.push(GraphEdge { to: to_node, weight_secs, segment_idx: Some(segment_idx) });
    }

    for node in &mut nodes {
      node.headway_secs = node.route_id.as_deref().map_or(DEFAULT_HEADWAY_SECS, |r| supply.route_mean_headway_secs(r));
    }

    for &(stop_a, stop_b, walk_secs) in interchanges {
      if let (Some(&node_a), Some(&node_b)) = (stop_to_node.get(stop_a), stop_to_node.get(stop_b)) {
        let weight_a_to_b = walk_secs.saturating_add(nodes[node_b].headway_secs / 2);
        let weight_b_to_a = walk_secs.saturating_add(nodes[node_a].headway_secs / 2);
        nodes[node_a].edges.push(GraphEdge { to: node_b, weight_secs: weight_a_to_b, segment_idx: None });
        nodes[node_b].edges.push(GraphEdge { to: node_a, weight_secs: weight_b_to_a, segment_idx: None });
      }
    }

    Self { segments, nodes, stop_to_node }
  }

  pub(crate) fn segments(&self) -> &[SegmentInfo] {
    &self.segments
  }

  pub(crate) fn route_id_for_stop(&self, stop_id: &str) -> Option<&str> {
    let &node = self.stop_to_node.get(stop_id)?;
    self.nodes[node].route_id.as_deref()
  }

  fn shortest_path_constrained(
    &self,
    starts: &[(usize, u32)],
    dest_nodes: &HashSet<usize>,
    banned_nodes: &HashSet<usize>,
    banned_edges: &HashSet<(usize, usize)>,
    max_cost: u32,
  ) -> Option<ResolvedPath> {
    let n = self.nodes.len();
    let mut dist = vec![u32::MAX; n];
    let mut prev_node = vec![None; n];
    let mut prev_segment = vec![None; n];
    let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();

    for &(node, init_cost) in starts {
      if banned_nodes.contains(&node) || init_cost > max_cost {
        continue;
      }
      if init_cost < dist[node] {
        dist[node] = init_cost;
        heap.push(Reverse((init_cost, node)));
      }
    }

    let mut best_dest: Option<(u32, &str, usize)> = None;
    while let Some(Reverse((cost, node))) = heap.pop() {
      if cost > dist[node] || cost > max_cost {
        continue;
      }
      if let Some((best_cost, _, _)) = best_dest
        && cost > best_cost
      {
        break;
      }
      if dest_nodes.contains(&node) {
        let candidate = (cost, self.nodes[node].stop_id.as_str(), node);
        if best_dest.is_none_or(|current| (candidate.0, candidate.1) < (current.0, current.1)) {
          best_dest = Some(candidate);
        }
        continue;
      }
      for edge in &self.nodes[node].edges {
        if banned_nodes.contains(&edge.to) || banned_edges.contains(&(node, edge.to)) {
          continue;
        }
        let edge_weight = if edge.segment_idx.is_none() && dest_nodes.contains(&edge.to) { edge.weight_secs.saturating_sub(self.nodes[edge.to].headway_secs / 2) } else { edge.weight_secs };
        let next_cost = cost.saturating_add(edge_weight);
        if next_cost <= max_cost && next_cost < dist[edge.to] {
          dist[edge.to] = next_cost;
          prev_node[edge.to] = Some(node);
          prev_segment[edge.to] = edge.segment_idx;
          heap.push(Reverse((next_cost, edge.to)));
        }
      }
    }

    let (cost, _, mut current) = best_dest?;
    let mut nodes = vec![current];
    let mut segments = Vec::new();
    while let Some(parent) = prev_node[current] {
      segments.push(prev_segment[current]);
      nodes.push(parent);
      current = parent;
    }
    nodes.reverse();
    segments.reverse();
    Some(ResolvedPath { nodes, segments, cost })
  }

  fn edge_cost(&self, from: usize, to: usize, seg_idx: Option<usize>) -> u32 {
    self.nodes[from].edges.iter().filter(|edge| edge.to == to && edge.segment_idx == seg_idx).map(|edge| edge.weight_secs).min().unwrap_or(0)
  }

  /// Finds up to `MAX_K_PATHS` loopless paths within `min(1.25 * best, best + 480s)`
  /// and assigns fractional flows via Multinomial Logit (`exp(-delta / 180s)`).
  pub(crate) fn assign_od(&self, origin_stop_ids: &[String], dest_stop_ids: &[String]) -> Option<RouteAssignment> {
    let mut origin_nodes: Vec<usize> = Vec::new();
    for stop_id in origin_stop_ids {
      if let Some(&node) = self.stop_to_node.get(stop_id)
        && !origin_nodes.contains(&node)
      {
        origin_nodes.push(node);
      }
    }
    let mut dest_nodes: HashSet<usize> = HashSet::new();
    for stop_id in dest_stop_ids {
      if let Some(&node) = self.stop_to_node.get(stop_id) {
        dest_nodes.insert(node);
      }
    }
    if origin_nodes.is_empty() || dest_nodes.is_empty() {
      return None;
    }

    let starts: Vec<(usize, u32)> = if origin_nodes.len() > 1 {
      let min_wait = origin_nodes.iter().map(|&n| self.nodes[n].headway_secs / 2).min().unwrap_or(0);
      origin_nodes.iter().map(|&n| (n, (self.nodes[n].headway_secs / 2).saturating_sub(min_wait))).collect()
    } else {
      vec![(origin_nodes[0], 0)]
    };

    let empty_nodes = HashSet::new();
    let empty_edges = HashSet::new();
    let first = self.shortest_path_constrained(&starts, &dest_nodes, &empty_nodes, &empty_edges, u32::MAX)?;
    let ratio_cap = (f64::from(first.cost) * MAX_DETOUR_RATIO).round() as u32;
    let max_cost = ratio_cap.min(first.cost.saturating_add(MAX_DETOUR_EXTRA_SECS));

    let mut accepted: Vec<ResolvedPath> = vec![first];
    let mut candidates: Vec<ResolvedPath> = Vec::new();
    let mut seen_paths: HashSet<Vec<usize>> = HashSet::from([accepted[0].nodes.clone()]);

    for k in 1..MAX_K_PATHS {
      let prev = accepted[k - 1].clone();

      // Spur from virtual super-source when an origin has multiple shared-faregate stops.
      if starts.len() > 1 {
        let mut banned_starts: HashSet<usize> = HashSet::new();
        for path in &accepted {
          if let Some(&first_node) = path.nodes.first() {
            banned_starts.insert(first_node);
          }
        }
        if let Some(alt) = self.shortest_path_constrained(&starts, &dest_nodes, &banned_starts, &empty_edges, max_cost)
          && seen_paths.insert(alt.nodes.clone())
        {
          candidates.push(alt);
        }
      }

      let mut root_cost = starts.iter().find(|&&(n, _)| n == prev.nodes[0]).map_or(0, |&(_, c)| c);
      for spur_idx in 0..prev.nodes.len().saturating_sub(1) {
        let spur_node = prev.nodes[spur_idx];
        let root_nodes = &prev.nodes[..=spur_idx];
        let root_segments = &prev.segments[..spur_idx];

        let mut banned_edges: HashSet<(usize, usize)> = HashSet::new();
        for path in &accepted {
          if path.nodes.len() > spur_idx + 1 && path.nodes[..=spur_idx] == *root_nodes {
            banned_edges.insert((path.nodes[spur_idx], path.nodes[spur_idx + 1]));
          }
        }
        let mut banned_nodes: HashSet<usize> = HashSet::with_capacity(spur_idx);
        for &node in &prev.nodes[..spur_idx] {
          banned_nodes.insert(node);
        }

        if let Some(spur_path) = self.shortest_path_constrained(&[(spur_node, root_cost)], &dest_nodes, &banned_nodes, &banned_edges, max_cost) {
          let mut combined_nodes = Vec::with_capacity(root_nodes.len() + spur_path.nodes.len().saturating_sub(1));
          combined_nodes.extend_from_slice(root_nodes);
          combined_nodes.extend_from_slice(&spur_path.nodes[1..]);

          if seen_paths.insert(combined_nodes.clone()) {
            let mut combined_segments = Vec::with_capacity(root_segments.len() + spur_path.segments.len());
            combined_segments.extend_from_slice(root_segments);
            combined_segments.extend_from_slice(&spur_path.segments);
            candidates.push(ResolvedPath { nodes: combined_nodes, segments: combined_segments, cost: spur_path.cost });
          }
        }

        root_cost = root_cost.saturating_add(self.edge_cost(prev.nodes[spur_idx], prev.nodes[spur_idx + 1], prev.segments[spur_idx]));
        if root_cost > max_cost {
          break;
        }
      }

      if candidates.is_empty() {
        break;
      }
      candidates.sort_by(|a, b| a.cost.cmp(&b.cost).then_with(|| a.nodes.cmp(&b.nodes)));
      let next_best = candidates.remove(0);
      if next_best.cost > max_cost {
        break;
      }
      accepted.push(next_best);
    }

    let min_cost = f64::from(accepted[0].cost);
    let raw_weights: Vec<f64> = accepted.iter().map(|path| (-(f64::from(path.cost) - min_cost) / LOGIT_SCALE_SECS).exp()).collect();
    let total_weight: f64 = raw_weights.iter().sum();

    let mut seg_weights: BTreeMap<usize, f64> = BTreeMap::new();
    let mut transfer_weights: BTreeMap<(String, String), f64> = BTreeMap::new();

    for (path, raw_w) in accepted.iter().zip(raw_weights.iter()) {
      let prob = if total_weight > 0.0 { raw_w / total_weight } else { 1.0 / accepted.len() as f64 };
      for (idx, &seg_opt) in path.segments.iter().enumerate() {
        if let Some(seg_idx) = seg_opt {
          *seg_weights.entry(seg_idx).or_insert(0.0) += prob;
        } else {
          let from_stop = self.nodes[path.nodes[idx]].stop_id.clone();
          let to_stop = self.nodes[path.nodes[idx + 1]].stop_id.clone();
          *transfer_weights.entry((from_stop, to_stop)).or_insert(0.0) += prob;
        }
      }
    }

    Some(RouteAssignment { segments: seg_weights.into_iter().collect(), transfer_pairs: transfer_weights.into_iter().map(|((from, to), w)| (from, to, w)).collect() })
  }
}

#[cfg(test)]
#[path = "../../../test/unit/importer/ridership_graph.rs"]
mod tests;
