use super::{clean_headers, header_index, partition_target_rows, reassemble_rows, record_to_vec, sort_rows_by_sequence, write_csv};
use crate::error::ProcessorError;
use crate::format::{format_gtfs_time, format_gtfs_time_secs, parse_gtfs_time_secs};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

pub(super) const TARGET_FILES: &[&str] = &["routes.txt", "trips.txt", "stops.txt", "stop_times.txt", "shapes.txt", "frequencies.txt"];

const AMPANG_ROUTE_ID: &str = "AG";
const AMPANG_TERMINUS_STOP_ID: &str = "AG11";
const AMPANG_ROUTE_DESC: &str = "Ampang ~ Chan Sow Lin";
const PROJECTION_T_EPS: f64 = 1e-9;
const PROJECTION_VERTEX_SNAP_DEG: f64 = 1e-6;

#[derive(Clone, Copy, Debug)]
struct GeoPoint {
  lat: f64,
  lon: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ShapeClipMode {
  ClipEndAtPoint,
  ClipStartAtPoint,
}

#[derive(Default)]
struct RapidRailContext {
  ag11_point: Option<GeoPoint>,
  ag_trips: HashSet<String>,
  ag_shapes: HashMap<String, ShapeClipMode>,
  ag_freq_start_secs: HashMap<String, u32>,
}

fn is_removed_ag_stop(stop_id: &str) -> bool {
  matches!(stop_id.trim(), "AG1" | "AG2" | "AG3" | "AG4" | "AG5" | "AG6" | "AG7" | "AG8" | "AG9" | "AG10")
}

fn contains_sentul_timur_ascii_case_insensitive(value: &str) -> bool {
  value.to_ascii_lowercase().contains("sentul timur")
}

fn replace_sentul_timur(value: &str) -> Cow<'_, str> {
  if value.contains("Sentul Timur") {
    Cow::Owned(value.replace("Sentul Timur", "Chan Sow Lin"))
  } else if value.contains("SENTUL TIMUR") {
    Cow::Owned(value.replace("SENTUL TIMUR", "CHAN SOW LIN"))
  } else {
    Cow::Borrowed(value)
  }
}

fn first_row_time_secs(fields: &[String], arrival_idx: Option<usize>, departure_idx: Option<usize>) -> Option<u32> {
  arrival_idx.and_then(|idx| fields.get(idx)).and_then(|value| parse_gtfs_time_secs(value)).or_else(|| departure_idx.and_then(|idx| fields.get(idx)).and_then(|value| parse_gtfs_time_secs(value)))
}

fn extract_ag11_point(stops_bytes: &[u8]) -> Result<Option<GeoPoint>, ProcessorError> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(stops_bytes);
  let headers = reader.headers()?.clone();
  let (Some(stop_id_idx), Some(lat_idx), Some(lon_idx)) = (header_index(&headers, "stop_id"), header_index(&headers, "stop_lat"), header_index(&headers, "stop_lon")) else {
    return Ok(None);
  };
  for record in reader.records() {
    let record = record?;
    if record.get(stop_id_idx).is_some_and(|value| value.trim() == AMPANG_TERMINUS_STOP_ID)
      && let (Some(lat), Some(lon)) = (
        record.get(lat_idx).and_then(|value| value.trim().parse::<f64>().ok()).filter(|v| v.is_finite()),
        record.get(lon_idx).and_then(|value| value.trim().parse::<f64>().ok()).filter(|v| v.is_finite()),
      )
    {
      return Ok(Some(GeoPoint { lat, lon }));
    }
  }
  Ok(None)
}

fn infer_shape_clip_mode(direction_id: Option<&str>, shape_id: &str) -> Option<ShapeClipMode> {
  match direction_id.map(str::trim) {
    Some("0") => Some(ShapeClipMode::ClipEndAtPoint),
    Some("1") => Some(ShapeClipMode::ClipStartAtPoint),
    _ => match shape_id {
      "shp_AG_0" => Some(ShapeClipMode::ClipEndAtPoint),
      "shp_AG_1" => Some(ShapeClipMode::ClipStartAtPoint),
      _ => None,
    },
  }
}

fn extract_trips_context(trips_bytes: &[u8], context: &mut RapidRailContext) -> Result<(), ProcessorError> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(trips_bytes);
  let headers = reader.headers()?.clone();
  let (Some(route_id_idx), Some(trip_id_idx)) = (header_index(&headers, "route_id"), header_index(&headers, "trip_id")) else {
    return Ok(());
  };
  let direction_idx = header_index(&headers, "direction_id");
  let shape_idx = header_index(&headers, "shape_id");

  let mut non_ag_shapes: HashSet<String> = HashSet::new();
  let mut ambiguous_ag_shapes: HashSet<String> = HashSet::new();

  for record in reader.records() {
    let record = record?;
    let route_id = record.get(route_id_idx).map(str::trim).unwrap_or("");
    let shape_id = shape_idx.and_then(|idx| record.get(idx)).map(str::trim).filter(|value| !value.is_empty());

    if route_id == AMPANG_ROUTE_ID {
      if let Some(trip_id) = record.get(trip_id_idx).map(str::trim).filter(|value| !value.is_empty()) {
        context.ag_trips.insert(trip_id.to_owned());
      }
      if let Some(shape_id) = shape_id {
        let direction_id = direction_idx.and_then(|idx| record.get(idx));
        if let Some(mode) = infer_shape_clip_mode(direction_id, shape_id) {
          match context.ag_shapes.get(shape_id) {
            Some(&existing) if existing != mode => {
              ambiguous_ag_shapes.insert(shape_id.to_owned());
            }
            None => {
              context.ag_shapes.insert(shape_id.to_owned(), mode);
            }
            Some(_) => {}
          }
        }
      }
    } else if let Some(shape_id) = shape_id {
      non_ag_shapes.insert(shape_id.to_owned());
    }
  }

  context.ag_shapes.retain(|shape_id, _| !non_ag_shapes.contains(shape_id) && !ambiguous_ag_shapes.contains(shape_id));
  Ok(())
}

fn extract_frequencies_context(frequencies_bytes: &[u8], context: &mut RapidRailContext) -> Result<(), ProcessorError> {
  if context.ag_trips.is_empty() {
    return Ok(());
  }
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(frequencies_bytes);
  let headers = reader.headers()?.clone();
  let (Some(trip_id_idx), Some(start_time_idx)) = (header_index(&headers, "trip_id"), header_index(&headers, "start_time")) else {
    return Ok(());
  };

  for record in reader.records() {
    let record = record?;
    let Some(trip_id) = record.get(trip_id_idx).map(str::trim) else {
      continue;
    };
    if !context.ag_trips.contains(trip_id) {
      continue;
    }
    if let Some(start_secs) = record.get(start_time_idx).and_then(parse_gtfs_time_secs) {
      context.ag_freq_start_secs.entry(trip_id.to_owned()).and_modify(|current| *current = (*current).min(start_secs)).or_insert(start_secs);
    }
  }
  Ok(())
}

fn normalize_routes(bytes: &[u8]) -> Result<Option<Vec<u8>>, ProcessorError> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(bytes);
  let headers = reader.headers()?.clone();
  let (Some(route_id_idx), Some(route_desc_idx)) = (header_index(&headers, "route_id"), header_index(&headers, "route_desc")) else {
    return Ok(None);
  };

  let mut rows = Vec::new();
  let mut changed = false;
  for record in reader.records() {
    let record = record?;
    let mut fields = record_to_vec(&record);
    if fields.get(route_id_idx).is_some_and(|value| value.trim() == AMPANG_ROUTE_ID)
      && let Some(desc) = fields.get_mut(route_desc_idx)
      && contains_sentul_timur_ascii_case_insensitive(desc)
    {
      *desc = AMPANG_ROUTE_DESC.to_owned();
      changed = true;
    }
    rows.push(fields);
  }

  if !changed {
    return Ok(None);
  }
  Ok(Some(write_csv(&clean_headers(&headers), &rows)?))
}

fn normalize_trips(bytes: &[u8]) -> Result<Option<Vec<u8>>, ProcessorError> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(bytes);
  let headers = reader.headers()?.clone();
  let (Some(route_id_idx), Some(headsign_idx)) = (header_index(&headers, "route_id"), header_index(&headers, "trip_headsign")) else {
    return Ok(None);
  };

  let mut rows = Vec::new();
  let mut changed = false;
  for record in reader.records() {
    let record = record?;
    let mut fields = record_to_vec(&record);
    if fields.get(route_id_idx).is_some_and(|value| value.trim() == AMPANG_ROUTE_ID)
      && let Some(headsign) = fields.get_mut(headsign_idx)
    {
      let updated = replace_sentul_timur(headsign);
      if updated.as_ref() != headsign.as_str() {
        *headsign = updated.into_owned();
        changed = true;
      }
    }
    rows.push(fields);
  }

  if !changed {
    return Ok(None);
  }
  Ok(Some(write_csv(&clean_headers(&headers), &rows)?))
}

fn normalize_stops(bytes: &[u8]) -> Result<Option<Vec<u8>>, ProcessorError> {
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(bytes);
  let headers = reader.headers()?.clone();
  let Some(stop_id_idx) = header_index(&headers, "stop_id") else {
    return Ok(None);
  };

  let mut rows = Vec::new();
  let mut changed = false;
  for record in reader.records() {
    let record = record?;
    if record.get(stop_id_idx).is_some_and(is_removed_ag_stop) {
      changed = true;
      continue;
    }
    rows.push(record_to_vec(&record));
  }

  if !changed {
    return Ok(None);
  }
  Ok(Some(write_csv(&clean_headers(&headers), &rows)?))
}

fn normalize_stop_times(bytes: &[u8], context: &RapidRailContext) -> Result<Option<Vec<u8>>, ProcessorError> {
  if context.ag_trips.is_empty() {
    return Ok(None);
  }
  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(bytes);
  let headers = reader.headers()?.clone();
  let (Some(trip_id_idx), Some(stop_id_idx)) = (header_index(&headers, "trip_id"), header_index(&headers, "stop_id")) else {
    return Ok(None);
  };
  let arrival_idx = header_index(&headers, "arrival_time");
  let departure_idx = header_index(&headers, "departure_time");
  let sequence_idx = header_index(&headers, "stop_sequence");

  let (slots, ag_rows_by_trip) = partition_target_rows(&mut reader, trip_id_idx, |trip_id| context.ag_trips.contains(trip_id))?;
  if ag_rows_by_trip.is_empty() {
    return Ok(None);
  }

  let mut normalized_by_trip: HashMap<String, Vec<Vec<String>>> = HashMap::with_capacity(ag_rows_by_trip.len());
  let mut changed = false;

  for (trip_id, mut indexed_rows) in ag_rows_by_trip {
    if let Some(seq_idx) = sequence_idx {
      sort_rows_by_sequence(&mut indexed_rows, seq_idx);
    }

    let original_len = indexed_rows.len();
    let original_first_stop_removed = indexed_rows.first().and_then(|(_, fields)| fields.get(stop_id_idx)).is_some_and(|stop_id| is_removed_ag_stop(stop_id));
    let original_first_arrival_secs = indexed_rows.first().and_then(|(_, fields)| first_row_time_secs(fields, arrival_idx, departure_idx));

    let mut kept: Vec<Vec<String>> = indexed_rows.into_iter().map(|(_, fields)| fields).filter(|fields| !fields.get(stop_id_idx).is_some_and(|stop_id| is_removed_ag_stop(stop_id))).collect();

    if kept.len() == original_len {
      normalized_by_trip.insert(trip_id, kept);
      continue;
    }

    changed = true;

    let shift_secs = if original_first_stop_removed {
      let target_start = context.ag_freq_start_secs.get(&trip_id).copied().or(original_first_arrival_secs);
      let new_first = kept.first().and_then(|fields| first_row_time_secs(fields, arrival_idx, departure_idx));
      match (target_start, new_first) {
        (Some(target), Some(first)) if first > target => first - target,
        _ => 0,
      }
    } else {
      0
    };

    for (position, fields) in kept.iter_mut().enumerate() {
      for time_idx in [arrival_idx, departure_idx].into_iter().flatten() {
        if let Some(cell) = fields.get_mut(time_idx) {
          if shift_secs > 0 {
            if let Some(secs) = parse_gtfs_time_secs(cell) {
              *cell = format_gtfs_time_secs(secs.saturating_sub(shift_secs));
            }
          } else {
            let formatted = format_gtfs_time(cell);
            if formatted.as_ref() != cell.as_str() {
              *cell = formatted.into_owned();
            }
          }
        }
      }
      if let Some(seq_idx) = sequence_idx
        && let Some(cell) = fields.get_mut(seq_idx)
      {
        *cell = (position + 1).to_string();
      }
    }

    normalized_by_trip.insert(trip_id, kept);
  }

  if !changed {
    return Ok(None);
  }

  let output_rows = reassemble_rows(slots, normalized_by_trip);
  Ok(Some(write_csv(&clean_headers(&headers), &output_rows)?))
}

struct ShapeVertex {
  point: GeoPoint,
  dist_traveled: Option<f64>,
  fields: Vec<String>,
}

struct ClosestSegment {
  dist_sq: f64,
  segment_idx: usize,
  t: f64,
  cx: f64,
  cy: f64,
}

struct SegmentProjection {
  segment_idx: usize,
  t: f64,
  point: GeoPoint,
  dist_traveled: Option<f64>,
}

fn project_onto_polyline(vertices: &[ShapeVertex], target: GeoPoint) -> Option<SegmentProjection> {
  if vertices.len() < 2 {
    return None;
  }
  let cos_lat = target.lat.to_radians().cos();
  let px = target.lon * cos_lat;
  let py = target.lat;

  let mut best: Option<ClosestSegment> = None;
  for idx in 0..vertices.len() - 1 {
    let a = vertices[idx].point;
    let b = vertices[idx + 1].point;
    let ax = a.lon * cos_lat;
    let ay = a.lat;
    let bx = b.lon * cos_lat;
    let by = b.lat;
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq == 0.0 { 0.0 } else { (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0) };
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let dist_sq = (px - cx) * (px - cx) + (py - cy) * (py - cy);
    if best.as_ref().is_none_or(|current| dist_sq < current.dist_sq) {
      best = Some(ClosestSegment { dist_sq, segment_idx: idx, t, cx, cy });
    }
  }

  let closest = best?;
  let a = &vertices[closest.segment_idx];
  let b = &vertices[closest.segment_idx + 1];
  let dist_to_a = ((closest.cx - a.point.lon * cos_lat).powi(2) + (closest.cy - a.point.lat).powi(2)).sqrt();
  let dist_to_b = ((closest.cx - b.point.lon * cos_lat).powi(2) + (closest.cy - b.point.lat).powi(2)).sqrt();

  let t = if closest.t <= PROJECTION_T_EPS {
    0.0
  } else if closest.t >= 1.0 - PROJECTION_T_EPS {
    1.0
  } else if dist_to_a <= PROJECTION_VERTEX_SNAP_DEG && dist_to_a <= dist_to_b {
    0.0
  } else if dist_to_b <= PROJECTION_VERTEX_SNAP_DEG {
    1.0
  } else {
    closest.t
  };

  let point = GeoPoint { lat: a.point.lat + t * (b.point.lat - a.point.lat), lon: a.point.lon + t * (b.point.lon - a.point.lon) };
  let dist_traveled = match (a.dist_traveled, b.dist_traveled) {
    (Some(d0), Some(d1)) => Some(d0 + t * (d1 - d0)),
    _ => None,
  };

  Some(SegmentProjection { segment_idx: closest.segment_idx, t, point, dist_traveled })
}

fn format_dist_traveled(value: f64) -> String {
  let clamped = if value.abs() < 1e-9 { 0.0 } else { value.max(0.0) };
  clamped.to_string()
}

#[derive(Clone, Copy)]
struct ShapeColumns {
  lat_idx: usize,
  lon_idx: usize,
  seq_idx: usize,
  dist_idx: Option<usize>,
}

fn build_projected_vertex(template: &[String], projection: &SegmentProjection, columns: ShapeColumns) -> ShapeVertex {
  let mut fields = template.to_vec();
  if let Some(cell) = fields.get_mut(columns.lat_idx) {
    *cell = projection.point.lat.to_string();
  }
  if let Some(cell) = fields.get_mut(columns.lon_idx) {
    *cell = projection.point.lon.to_string();
  }
  if let (Some(idx), Some(dist)) = (columns.dist_idx, projection.dist_traveled)
    && let Some(cell) = fields.get_mut(idx)
  {
    *cell = format_dist_traveled(dist);
  }
  ShapeVertex { point: projection.point, dist_traveled: projection.dist_traveled, fields }
}

fn clip_shape_vertices(vertices: Vec<ShapeVertex>, mode: ShapeClipMode, target: GeoPoint, columns: ShapeColumns) -> (Vec<Vec<String>>, bool) {
  let original_len = vertices.len();
  let Some(projection) = project_onto_polyline(&vertices, target) else {
    return (vertices.into_iter().map(|vertex| vertex.fields).collect(), false);
  };

  let last_segment = original_len - 2;
  let (mut kept, clipped_start, geometry_changed): (Vec<ShapeVertex>, bool, bool) = match mode {
    ShapeClipMode::ClipEndAtPoint => {
      if projection.t == 1.0 && projection.segment_idx == last_segment {
        (vertices, false, false)
      } else if projection.t == 0.0 {
        if projection.segment_idx + 1 < 2 {
          return (vertices.into_iter().map(|vertex| vertex.fields).collect(), false);
        }
        (vertices.into_iter().take(projection.segment_idx + 1).collect(), false, true)
      } else if projection.t == 1.0 {
        (vertices.into_iter().take(projection.segment_idx + 2).collect(), false, true)
      } else {
        let vertex = build_projected_vertex(&vertices[projection.segment_idx].fields, &projection, columns);
        let mut sliced: Vec<ShapeVertex> = vertices.into_iter().take(projection.segment_idx + 1).collect();
        sliced.push(vertex);
        (sliced, false, true)
      }
    }
    ShapeClipMode::ClipStartAtPoint => {
      if projection.t == 0.0 && projection.segment_idx == 0 {
        (vertices, false, false)
      } else if projection.t == 0.0 {
        if original_len - projection.segment_idx < 2 {
          return (vertices.into_iter().map(|vertex| vertex.fields).collect(), false);
        }
        (vertices.into_iter().skip(projection.segment_idx).collect(), true, true)
      } else if projection.t == 1.0 {
        if original_len - (projection.segment_idx + 1) < 2 {
          return (vertices.into_iter().map(|vertex| vertex.fields).collect(), false);
        }
        (vertices.into_iter().skip(projection.segment_idx + 1).collect(), true, true)
      } else {
        let vertex = build_projected_vertex(&vertices[projection.segment_idx + 1].fields, &projection, columns);
        let mut sliced = Vec::with_capacity(original_len - projection.segment_idx);
        sliced.push(vertex);
        sliced.extend(vertices.into_iter().skip(projection.segment_idx + 1));
        (sliced, true, true)
      }
    }
  };

  if !geometry_changed {
    return (kept.into_iter().map(|vertex| vertex.fields).collect(), false);
  }

  if clipped_start
    && let Some(dist_col) = columns.dist_idx
    && let Some(origin_dist) = kept.first().and_then(|vertex| vertex.dist_traveled)
    && origin_dist > 0.0
  {
    for vertex in &mut kept {
      if let Some(dist) = vertex.dist_traveled
        && let Some(cell) = vertex.fields.get_mut(dist_col)
      {
        *cell = format_dist_traveled(dist - origin_dist);
      }
    }
  }

  for (position, vertex) in kept.iter_mut().enumerate() {
    if let Some(cell) = vertex.fields.get_mut(columns.seq_idx) {
      *cell = (position + 1).to_string();
    }
  }

  (kept.into_iter().map(|vertex| vertex.fields).collect(), true)
}

fn normalize_shapes(bytes: &[u8], context: &RapidRailContext) -> Result<Option<Vec<u8>>, ProcessorError> {
  let Some(ag11_point) = context.ag11_point else {
    return Ok(None);
  };
  if context.ag_shapes.is_empty() {
    return Ok(None);
  }

  let mut reader = csv::ReaderBuilder::new().has_headers(true).flexible(true).from_reader(bytes);
  let headers = reader.headers()?.clone();
  let (Some(shape_id_idx), Some(lat_idx), Some(lon_idx), Some(seq_idx)) =
    (header_index(&headers, "shape_id"), header_index(&headers, "shape_pt_lat"), header_index(&headers, "shape_pt_lon"), header_index(&headers, "shape_pt_sequence"))
  else {
    return Ok(None);
  };
  let dist_idx = header_index(&headers, "shape_dist_traveled");

  let (slots, ag_rows_by_shape) = partition_target_rows(&mut reader, shape_id_idx, |shape_id| context.ag_shapes.contains_key(shape_id))?;
  if ag_rows_by_shape.is_empty() {
    return Ok(None);
  }

  let mut normalized_by_shape: HashMap<String, Vec<Vec<String>>> = HashMap::with_capacity(ag_rows_by_shape.len());
  let mut changed = false;

  for (shape_id, mut indexed_rows) in ag_rows_by_shape {
    sort_rows_by_sequence(&mut indexed_rows, seq_idx);

    let Some(&mode) = context.ag_shapes.get(&shape_id) else {
      normalized_by_shape.insert(shape_id, indexed_rows.into_iter().map(|(_, fields)| fields).collect());
      continue;
    };

    let mut vertices = Vec::with_capacity(indexed_rows.len());
    let mut valid = true;
    for (_, fields) in &indexed_rows {
      let Some(lat) = fields.get(lat_idx).and_then(|value| value.trim().parse::<f64>().ok()).filter(|v| v.is_finite()) else {
        valid = false;
        break;
      };
      let Some(lon) = fields.get(lon_idx).and_then(|value| value.trim().parse::<f64>().ok()).filter(|v| v.is_finite()) else {
        valid = false;
        break;
      };
      let dist_traveled = dist_idx.and_then(|idx| fields.get(idx)).and_then(|value| value.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
      vertices.push(ShapeVertex { point: GeoPoint { lat, lon }, dist_traveled, fields: fields.clone() });
    }

    if !valid {
      normalized_by_shape.insert(shape_id, indexed_rows.into_iter().map(|(_, fields)| fields).collect());
      continue;
    }

    let columns = ShapeColumns { lat_idx, lon_idx, seq_idx, dist_idx };
    let (clipped_rows, shape_changed) = clip_shape_vertices(vertices, mode, ag11_point, columns);
    changed |= shape_changed;
    normalized_by_shape.insert(shape_id, clipped_rows);
  }

  if !changed {
    return Ok(None);
  }

  let output_rows = reassemble_rows(slots, normalized_by_shape);
  Ok(Some(write_csv(&clean_headers(&headers), &output_rows)?))
}

pub(super) fn normalize_entries(loaded: &HashMap<&'static str, (String, Vec<u8>)>) -> Result<HashMap<String, Vec<u8>>, ProcessorError> {
  let mut context = RapidRailContext::default();
  if let Some((_, stops_bytes)) = loaded.get("stops.txt") {
    context.ag11_point = extract_ag11_point(stops_bytes)?;
  }
  if let Some((_, trips_bytes)) = loaded.get("trips.txt") {
    extract_trips_context(trips_bytes, &mut context)?;
  }
  if let Some((_, frequencies_bytes)) = loaded.get("frequencies.txt") {
    extract_frequencies_context(frequencies_bytes, &mut context)?;
  }

  let mut replacements: HashMap<String, Vec<u8>> = HashMap::new();
  if let Some((entry_name, bytes)) = loaded.get("routes.txt")
    && let Some(updated) = normalize_routes(bytes)?
  {
    replacements.insert(entry_name.clone(), updated);
  }
  if let Some((entry_name, bytes)) = loaded.get("trips.txt")
    && let Some(updated) = normalize_trips(bytes)?
  {
    replacements.insert(entry_name.clone(), updated);
  }
  if let Some((entry_name, bytes)) = loaded.get("stops.txt")
    && let Some(updated) = normalize_stops(bytes)?
  {
    replacements.insert(entry_name.clone(), updated);
  }
  if let Some((entry_name, bytes)) = loaded.get("stop_times.txt")
    && let Some(updated) = normalize_stop_times(bytes, &context)?
  {
    replacements.insert(entry_name.clone(), updated);
  }
  if let Some((entry_name, bytes)) = loaded.get("shapes.txt")
    && let Some(updated) = normalize_shapes(bytes, &context)?
  {
    replacements.insert(entry_name.clone(), updated);
  }
  Ok(replacements)
}
