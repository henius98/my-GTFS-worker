use crate::error::ProcessorError;
use crate::ridership::graph::{FrequencyWindowRow, RailGraph, RouteAssignment, RouteSupply, SegmentInfo, TopologyEdgeRow};
use crate::ridership::rapid_rail_kl::{DEFAULT_VEHICLE_CAPACITY, PAID_INTERCHANGE_PAIRS, map_rapid_rail_stop_ids, route_vehicle_capacity};
use chrono::{Datelike, Duration, NaiveDate, Weekday};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use parquet::record::{Field, Row};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::path::Path;

const ALL_STATIONS_LABEL: &str = "A0: All Stations";
const WINDOW_30D_DAYS: i64 = 29;
const WINDOW_90D_DAYS: i64 = 89;
const DEFAULT_FALLBACK_DAILY_TRIPS: f64 = 150.0;
const MIN_WEEKDAYS_FOR_HOLIDAY_CHECK: usize = 5;
const HOLIDAY_MEDIAN_RATIO_THRESHOLD: f64 = 0.75;
const HOLIDAY_MAD_SIGMA: f64 = 2.5;
const TIE_EPS: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum DayScope {
  All,
  Weekday,
  Weekend,
  Mon,
  Tue,
  Wed,
  Thu,
  Fri,
  Sat,
  Sun,
}

impl DayScope {
  pub(crate) const ALL: [Self; 10] = [Self::All, Self::Weekday, Self::Weekend, Self::Mon, Self::Tue, Self::Wed, Self::Thu, Self::Fri, Self::Sat, Self::Sun];

  pub(crate) const fn as_str(self) -> &'static str {
    match self {
      Self::All => "all",
      Self::Weekday => "weekday",
      Self::Weekend => "weekend",
      Self::Mon => "mon",
      Self::Tue => "tue",
      Self::Wed => "wed",
      Self::Thu => "thu",
      Self::Fri => "fri",
      Self::Sat => "sat",
      Self::Sun => "sun",
    }
  }

  const fn from_weekday(weekday: Weekday) -> Self {
    match weekday {
      Weekday::Mon => Self::Mon,
      Weekday::Tue => Self::Tue,
      Weekday::Wed => Self::Wed,
      Weekday::Thu => Self::Thu,
      Weekday::Fri => Self::Fri,
      Weekday::Sat => Self::Sat,
      Weekday::Sun => Self::Sun,
    }
  }

  const fn expected_days_30d(self) -> f64 {
    match self {
      Self::All => 30.0,
      Self::Weekday => 21.0,
      Self::Weekend => 9.0,
      Self::Mon | Self::Tue | Self::Wed | Self::Thu | Self::Fri | Self::Sat | Self::Sun => 4.0,
    }
  }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StationBusynessRow {
  pub day_scope: &'static str,
  pub stop_id: String,
  pub route_id: Option<String>,
  pub source_station_code: String,
  pub avg_daily_entries_30d: f64,
  pub avg_daily_exits_30d: f64,
  pub avg_daily_total_30d: f64,
  pub avg_daily_transfers_30d: f64,
  pub avg_daily_entries_90d: f64,
  pub avg_daily_exits_90d: f64,
  pub avg_daily_total_90d: f64,
  pub avg_daily_transfers_90d: f64,
  pub sample_days_30d: u64,
  pub sample_days_90d: u64,
  pub busy_score: u64,
  pub busy_level: &'static str,
  pub data_as_of: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SegmentBusynessRow {
  pub day_scope: &'static str,
  pub route_id: String,
  pub direction_id: i64,
  pub stop_sequence: i64,
  pub from_stop_id: String,
  pub to_stop_id: String,
  pub direction_headsign: String,
  pub avg_daily_onboard_30d: f64,
  pub avg_daily_onboard_90d: f64,
  pub avg_train_load_30d: f64,
  pub avg_train_load_90d: f64,
  pub utilization_pct: f64,
  pub sample_days_30d: u64,
  pub sample_days_90d: u64,
  pub busy_score: u64,
  pub route_busy_score: u64,
  pub busy_level: &'static str,
  pub data_as_of: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AggregatedRidership {
  pub(crate) stations: Vec<StationBusynessRow>,
  pub(crate) segments: Vec<SegmentBusynessRow>,
}

fn round_one_decimal(value: f64) -> f64 {
  (value * 10.0).round() / 10.0
}

fn classify_busy_level(score: u64) -> &'static str {
  match score {
    0..=24 => "low",
    25..=59 => "moderate",
    60..=84 => "high",
    _ => "very_high",
  }
}

fn blended_load(avg_30d: f64, sample_days_30d: u64, avg_90d: f64, scope: DayScope) -> f64 {
  if sample_days_30d == 0 {
    return avg_90d;
  }
  if avg_90d <= 0.0 {
    return avg_30d;
  }
  let w_30 = 0.6 * (sample_days_30d as f64 / scope.expected_days_30d()).clamp(0.0, 1.0);
  w_30 * avg_30d + (1.0 - w_30) * avg_90d
}

fn median_f64(values: &mut [f64]) -> f64 {
  if values.is_empty() {
    return 0.0;
  }
  values.sort_by(f64::total_cmp);
  let mid = values.len() / 2;
  if values.len() % 2 == 1 { values[mid] } else { (values[mid - 1] + values[mid]) * 0.5 }
}

/// Identifies anomalous low-volume weekdays (public holidays) using rolling median and MAD.
pub(crate) fn detect_holiday_weekdays(daily_network_totals: &HashMap<NaiveDate, f64>) -> HashSet<NaiveDate> {
  let weekday_entries: Vec<(NaiveDate, f64)> =
    daily_network_totals.iter().filter(|(date, total)| !matches!(date.weekday(), Weekday::Sat | Weekday::Sun) && **total > 0.0).map(|(&date, &total)| (date, total)).collect();

  if weekday_entries.len() < MIN_WEEKDAYS_FOR_HOLIDAY_CHECK {
    return HashSet::new();
  }

  let mut totals: Vec<f64> = weekday_entries.iter().map(|&(_, total)| total).collect();
  let median = median_f64(&mut totals);
  if median <= 0.0 {
    return HashSet::new();
  }

  let mut deviations: Vec<f64> = weekday_entries.iter().map(|&(_, total)| (total - median).abs()).collect();
  let mad = median_f64(&mut deviations);
  let ratio_cutoff = median * HOLIDAY_MEDIAN_RATIO_THRESHOLD;
  let mad_cutoff = median - HOLIDAY_MAD_SIGMA * mad;

  weekday_entries.into_iter().filter(|&(_, total)| total < ratio_cutoff && (mad == 0.0 || total < mad_cutoff)).map(|(date, _)| date).collect()
}

struct ReferenceScale {
  sorted: Vec<f64>,
  log_min: f64,
  log_p99: f64,
}

impl ReferenceScale {
  fn from_values(values: &[f64]) -> Self {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite() && *v > 0.0).collect();
    sorted.sort_by(f64::total_cmp);
    if sorted.is_empty() {
      return Self { sorted, log_min: 0.0, log_p99: 0.0 };
    }
    let log_min = sorted[0].ln_1p();
    let p99_pos = 0.99 * (sorted.len() - 1) as f64;
    let lo = p99_pos.floor() as usize;
    let hi = p99_pos.ceil() as usize;
    let frac = p99_pos - lo as f64;
    let p99 = sorted[lo] + frac * (sorted[hi] - sorted[lo]);
    Self { sorted, log_min, log_p99: p99.ln_1p() }
  }

  fn is_empty(&self) -> bool {
    self.sorted.is_empty()
  }

  /// Scores `value` against the reference distribution using a 50/50 blend of
  /// mid-rank empirical CDF and min-to-p99 log intensity.
  fn score(&self, value: f64) -> u64 {
    if !value.is_finite() || value <= 0.0 || self.sorted.is_empty() {
      return 0;
    }
    let n = self.sorted.len();
    if n == 1 {
      return ((value / self.sorted[0]).clamp(0.0, 1.0) * 100.0).round() as u64;
    }

    let mut less = 0_usize;
    let mut equal = 0_usize;
    for &ref_val in &self.sorted {
      if ref_val < value - TIE_EPS {
        less += 1;
      } else if (ref_val - value).abs() <= TIE_EPS {
        equal += 1;
      } else {
        break;
      }
    }

    let denom = (n - 1) as f64;
    let cdf = if equal > 0 {
      (less as f64 + (equal - 1) as f64 * 0.5) / denom
    } else if less == 0 {
      0.0
    } else if less >= n {
      1.0
    } else {
      let lo_val = self.sorted[less - 1];
      let hi_val = self.sorted[less];
      let frac = if hi_val > lo_val { (value - lo_val) / (hi_val - lo_val) } else { 0.0 };
      ((less - 1) as f64 + frac) / denom
    };

    let log_span = self.log_p99 - self.log_min;
    let log_norm = if log_span > TIE_EPS {
      ((value.ln_1p() - self.log_min) / log_span).clamp(0.0, 1.0)
    } else if value >= self.sorted[0] - TIE_EPS {
      1.0
    } else {
      (value / self.sorted[0]).clamp(0.0, 1.0)
    };

    ((0.5 * cdf + 0.5 * log_norm) * 100.0).round().clamp(0.0, 100.0) as u64
  }
}

fn scopes_for_date(date: NaiveDate, is_holiday_weekday: bool) -> Vec<DayScope> {
  if is_holiday_weekday {
    return vec![DayScope::All];
  }
  let weekday = date.weekday();
  let group = if matches!(weekday, Weekday::Sat | Weekday::Sun) { DayScope::Weekend } else { DayScope::Weekday };
  vec![DayScope::All, group, DayScope::from_weekday(weekday)]
}

fn bucket_scope_dates(dataset_dates: &BTreeSet<NaiveDate>, holiday_weekdays: &HashSet<NaiveDate>) -> HashMap<DayScope, Vec<NaiveDate>> {
  let mut scope_dates: HashMap<DayScope, Vec<NaiveDate>> = DayScope::ALL.iter().map(|&scope| (scope, Vec::new())).collect();
  for &date in dataset_dates {
    let is_holiday = holiday_weekdays.contains(&date);
    for scope in scopes_for_date(date, is_holiday) {
      if let Some(list) = scope_dates.get_mut(&scope) {
        list.push(date);
      }
    }
  }
  scope_dates
}

fn count_active_days(dates_in_scope: &[NaiveDate], first_active: Option<NaiveDate>, start_30d: NaiveDate) -> (u64, u64) {
  match first_active {
    Some(first) => {
      let d90 = dates_in_scope.iter().filter(|&&d| d >= first).count() as u64;
      let d30 = dates_in_scope.iter().filter(|&&d| d >= first && d >= start_30d).count() as u64;
      (d30, d90)
    }
    None => (0, 0),
  }
}

fn weekday_or_all_scale<T>(metrics_by_scope: &HashMap<DayScope, Vec<T>>, extract: impl Fn(&T) -> f64) -> ReferenceScale {
  let weekday_vals: Vec<f64> = metrics_by_scope.get(&DayScope::Weekday).into_iter().flatten().map(&extract).collect();
  let scale = ReferenceScale::from_values(&weekday_vals);
  if !scale.is_empty() {
    return scale;
  }
  let all_vals: Vec<f64> = metrics_by_scope.get(&DayScope::All).into_iter().flatten().map(extract).collect();
  ReferenceScale::from_values(&all_vals)
}

fn parse_station_code(label: &str) -> Option<&str> {
  let code = label.split(':').next()?.trim();
  if code.is_empty() || code == "A0" { None } else { Some(code) }
}

fn unix_epoch_date() -> Option<NaiveDate> {
  NaiveDate::from_ymd_opt(1970, 1, 1)
}

fn date_from_days(days: i32) -> Option<NaiveDate> {
  unix_epoch_date()?.checked_add_signed(Duration::days(i64::from(days)))
}

fn extract_str_field<'a>(row: &'a Row, col_idx: usize) -> Option<std::borrow::Cow<'a, str>> {
  let (_, field) = row.get_column_iter().nth(col_idx)?;
  match field {
    Field::Str(value) => Some(std::borrow::Cow::Borrowed(value.as_str())),
    Field::Bytes(bytes) => std::str::from_utf8(bytes.data()).ok().map(std::borrow::Cow::Borrowed),
    _ => None,
  }
}

fn extract_date_field(row: &Row, col_idx: usize) -> Option<NaiveDate> {
  let (_, field) = row.get_column_iter().nth(col_idx)?;
  match field {
    Field::Date(days) => date_from_days(*days),
    Field::TimestampMillis(ms) => chrono::DateTime::from_timestamp_millis(*ms).map(|dt| dt.date_naive()),
    Field::TimestampMicros(us) => chrono::DateTime::from_timestamp_micros(*us).map(|dt| dt.date_naive()),
    Field::Int(days) => date_from_days(*days),
    Field::Str(value) => {
      let trimmed = value.trim();
      let date_part = trimmed.split_whitespace().next().unwrap_or(trimmed);
      NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()
    }
    _ => None,
  }
}

fn extract_passengers_field(row: &Row, col_idx: usize) -> Option<u64> {
  let (_, field) = row.get_column_iter().nth(col_idx)?;
  match field {
    Field::Byte(v) => u64::try_from(*v).ok(),
    Field::Short(v) => u64::try_from(*v).ok(),
    Field::Int(v) => u64::try_from(*v).ok(),
    Field::Long(v) => u64::try_from(*v).ok(),
    Field::UByte(v) => Some(u64::from(*v)),
    Field::UShort(v) => Some(u64::from(*v)),
    Field::UInt(v) => Some(u64::from(*v)),
    Field::ULong(v) => Some(*v),
    Field::Float(v) if v.is_finite() && *v >= 0.0 => Some(v.round() as u64),
    Field::Double(v) if v.is_finite() && *v >= 0.0 => Some(v.round() as u64),
    _ => None,
  }
}

fn date_stats_max(stats: Option<&Statistics>) -> Option<NaiveDate> {
  match stats? {
    Statistics::Int32(int_stats) => int_stats.max_opt().copied().and_then(date_from_days),
    _ => None,
  }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum InternedLabel {
  AllStations,
  Station(usize),
  Invalid,
}

struct StationEntry {
  code: String,
  stop_ids: Vec<String>,
}

struct LabelInterner {
  label_map: HashMap<String, InternedLabel>,
  code_map: HashMap<String, usize>,
  stop_id_to_station: HashMap<String, usize>,
  stations: Vec<StationEntry>,
}

impl LabelInterner {
  fn new() -> Self {
    Self { label_map: HashMap::new(), code_map: HashMap::new(), stop_id_to_station: HashMap::new(), stations: Vec::new() }
  }

  fn intern(&mut self, raw_label: &str) -> InternedLabel {
    let trimmed = raw_label.trim();
    if let Some(&entry) = self.label_map.get(trimmed) {
      return entry;
    }
    let entry = if trimmed == ALL_STATIONS_LABEL {
      InternedLabel::AllStations
    } else if let Some(code) = parse_station_code(trimmed) {
      let id = if let Some(&existing_id) = self.code_map.get(code) {
        existing_id
      } else {
        let new_id = self.stations.len();
        let stop_ids = map_rapid_rail_stop_ids(code);
        for stop_id in &stop_ids {
          self.stop_id_to_station.entry(stop_id.clone()).or_insert(new_id);
        }
        self.code_map.insert(code.to_owned(), new_id);
        self.stations.push(StationEntry { code: code.to_owned(), stop_ids });
        new_id
      };
      InternedLabel::Station(id)
    } else {
      InternedLabel::Invalid
    };
    self.label_map.insert(trimmed.to_owned(), entry);
    entry
  }

  fn code(&self, id: usize) -> &str {
    &self.stations[id].code
  }

  fn station_id_for_stop(&self, stop_id: &str) -> Option<usize> {
    self.stop_id_to_station.get(stop_id).copied()
  }

  fn assign_od<'a>(&self, graph: &RailGraph, cache: &'a mut HashMap<(usize, usize), Option<RouteAssignment>>, origin_id: usize, dest_id: usize) -> Option<&'a RouteAssignment> {
    cache.entry((origin_id, dest_id)).or_insert_with(|| graph.assign_od(&self.stations[origin_id].stop_ids, &self.stations[dest_id].stop_ids)).as_ref()
  }
}

#[derive(Default)]
struct DailyStationCounts {
  entries: u64,
  exits: u64,
}

#[derive(Default)]
struct ScopeAccumulator {
  entries_30d: f64,
  exits_30d: f64,
  transfers_30d: f64,
  entries_90d: f64,
  exits_90d: f64,
  transfers_90d: f64,
}

struct StationScopeMetrics {
  source_code: String,
  avg_entries_30d: f64,
  avg_exits_30d: f64,
  avg_total_30d: f64,
  avg_transfers_30d: f64,
  avg_entries_90d: f64,
  avg_exits_90d: f64,
  avg_total_90d: f64,
  avg_transfers_90d: f64,
  sample_days_30d: u64,
  sample_days_90d: u64,
  effective_footfall: f64,
}

/// Aggregates raw `(source_station_code, date) -> (entries, exits)` and optional
/// paid-area transfers into scored `StationBusynessRow` records across all 10 day scopes.
pub(crate) fn build_station_busyness_rows(
  daily_counts: &HashMap<(String, NaiveDate), (u64, u64)>,
  daily_transfers: &HashMap<(String, NaiveDate), f64>,
  stop_routes: &HashMap<String, String>,
  holiday_weekdays: &HashSet<NaiveDate>,
  max_date: NaiveDate,
  provider_name: &str,
) -> Vec<StationBusynessRow> {
  let start_30d = max_date - Duration::days(WINDOW_30D_DAYS);
  let start_90d = max_date - Duration::days(WINDOW_90D_DAYS);
  let data_as_of = max_date.format("%Y-%m-%d").to_string();

  let mut dataset_dates: BTreeSet<NaiveDate> = BTreeSet::new();
  let mut station_first_active: HashMap<String, NaiveDate> = HashMap::new();
  let mut all_stations: HashSet<String> = HashSet::new();

  for ((source_code, date), &(entries, exits)) in daily_counts {
    if *date < start_90d || *date > max_date {
      continue;
    }
    dataset_dates.insert(*date);
    all_stations.insert(source_code.clone());
    if entries + exits > 0 {
      station_first_active.entry(source_code.clone()).and_modify(|first| *first = (*first).min(*date)).or_insert(*date);
    }
  }
  for ((source_code, date), &transfers) in daily_transfers {
    if *date < start_90d || *date > max_date || transfers <= 0.0 {
      continue;
    }
    dataset_dates.insert(*date);
    all_stations.insert(source_code.clone());
    station_first_active.entry(source_code.clone()).and_modify(|first| *first = (*first).min(*date)).or_insert(*date);
  }

  let mut accumulators: HashMap<(DayScope, String), ScopeAccumulator> = HashMap::new();

  for ((source_code, date), &(entries, exits)) in daily_counts {
    if *date < start_90d || *date > max_date {
      continue;
    }
    let in_30d = *date >= start_30d;
    let is_holiday = holiday_weekdays.contains(date);
    for scope in scopes_for_date(*date, is_holiday) {
      let acc = accumulators.entry((scope, source_code.clone())).or_default();
      acc.entries_90d += entries as f64;
      acc.exits_90d += exits as f64;
      if in_30d {
        acc.entries_30d += entries as f64;
        acc.exits_30d += exits as f64;
      }
    }
  }
  for ((source_code, date), &transfers) in daily_transfers {
    if *date < start_90d || *date > max_date || transfers <= 0.0 {
      continue;
    }
    let in_30d = *date >= start_30d;
    let is_holiday = holiday_weekdays.contains(date);
    for scope in scopes_for_date(*date, is_holiday) {
      let acc = accumulators.entry((scope, source_code.clone())).or_default();
      acc.transfers_90d += transfers;
      if in_30d {
        acc.transfers_30d += transfers;
      }
    }
  }

  let scope_dates = bucket_scope_dates(&dataset_dates, holiday_weekdays);

  let mut sorted_stations: Vec<String> = all_stations.into_iter().collect();
  sorted_stations.sort();

  let mut metrics_by_scope: HashMap<DayScope, Vec<StationScopeMetrics>> = HashMap::with_capacity(DayScope::ALL.len());
  for scope in DayScope::ALL {
    let dates_in_scope = scope_dates.get(&scope).map(Vec::as_slice).unwrap_or(&[]);
    let mut metrics = Vec::with_capacity(sorted_stations.len());
    for source_code in &sorted_stations {
      let (sample_days_30d, sample_days_90d) = count_active_days(dates_in_scope, station_first_active.get(source_code).copied(), start_30d);

      let acc = accumulators.get(&(scope, source_code.clone()));
      let (avg_entries_30d, avg_exits_30d, avg_transfers_30d) = match acc {
        Some(a) if sample_days_30d > 0 => (a.entries_30d / sample_days_30d as f64, a.exits_30d / sample_days_30d as f64, a.transfers_30d / sample_days_30d as f64),
        _ => (0.0, 0.0, 0.0),
      };
      let (avg_entries_90d, avg_exits_90d, avg_transfers_90d) = match acc {
        Some(a) if sample_days_90d > 0 => (a.entries_90d / sample_days_90d as f64, a.exits_90d / sample_days_90d as f64, a.transfers_90d / sample_days_90d as f64),
        _ => (0.0, 0.0, 0.0),
      };

      let footfall_30d = avg_entries_30d + avg_exits_30d + avg_transfers_30d;
      let footfall_90d = avg_entries_90d + avg_exits_90d + avg_transfers_90d;
      let effective_footfall = blended_load(footfall_30d, sample_days_30d, footfall_90d, scope);

      metrics.push(StationScopeMetrics {
        source_code: source_code.clone(),
        avg_entries_30d: round_one_decimal(avg_entries_30d),
        avg_exits_30d: round_one_decimal(avg_exits_30d),
        avg_total_30d: round_one_decimal(avg_entries_30d + avg_exits_30d),
        avg_transfers_30d: round_one_decimal(avg_transfers_30d),
        avg_entries_90d: round_one_decimal(avg_entries_90d),
        avg_exits_90d: round_one_decimal(avg_exits_90d),
        avg_total_90d: round_one_decimal(avg_entries_90d + avg_exits_90d),
        avg_transfers_90d: round_one_decimal(avg_transfers_90d),
        sample_days_30d,
        sample_days_90d,
        effective_footfall,
      });
    }
    metrics_by_scope.insert(scope, metrics);
  }

  // Calibrate all scopes against the weekday reference distribution (fallback to "all" when weekday is empty).
  let ref_scale = weekday_or_all_scale(&metrics_by_scope, |m| m.effective_footfall);

  let mut rows_by_key: BTreeMap<(&'static str, String), StationBusynessRow> = BTreeMap::new();

  for scope in DayScope::ALL {
    let Some(metrics) = metrics_by_scope.remove(&scope) else {
      continue;
    };
    let scope_str = scope.as_str();
    for metric in metrics {
      let busy_score = ref_scale.score(metric.effective_footfall);
      let busy_level = classify_busy_level(busy_score);

      let mapped_ids = map_rapid_rail_stop_ids(&metric.source_code);
      if mapped_ids.is_empty() {
        println!("[{provider_name}] Warning: skipping unmapped ridership station code {:?}", metric.source_code);
        continue;
      }

      for stop_id in mapped_ids {
        let route_id = stop_routes.get(&stop_id).cloned();
        rows_by_key.insert(
          (scope_str, stop_id.clone()),
          StationBusynessRow {
            day_scope: scope_str,
            stop_id,
            route_id,
            source_station_code: metric.source_code.clone(),
            avg_daily_entries_30d: metric.avg_entries_30d,
            avg_daily_exits_30d: metric.avg_exits_30d,
            avg_daily_total_30d: metric.avg_total_30d,
            avg_daily_transfers_30d: metric.avg_transfers_30d,
            avg_daily_entries_90d: metric.avg_entries_90d,
            avg_daily_exits_90d: metric.avg_exits_90d,
            avg_daily_total_90d: metric.avg_total_90d,
            avg_daily_transfers_90d: metric.avg_transfers_90d,
            sample_days_30d: metric.sample_days_30d,
            sample_days_90d: metric.sample_days_90d,
            busy_score,
            busy_level,
            data_as_of: data_as_of.clone(),
          },
        );
      }
    }
  }

  rows_by_key.into_values().collect()
}

struct SegmentScopeMetric {
  seg_idx: usize,
  avg_30d: f64,
  avg_90d: f64,
  avg_train_load_30d: f64,
  avg_train_load_90d: f64,
  blended_train_load: f64,
  utilization_pct: f64,
  sample_days_30d: u64,
  sample_days_90d: u64,
}

pub(crate) fn build_segment_busyness_rows(
  segments: &[SegmentInfo],
  per_date_loads: &HashMap<NaiveDate, Vec<f64>>,
  supply: &RouteSupply,
  holiday_weekdays: &HashSet<NaiveDate>,
  max_date: NaiveDate,
) -> Vec<SegmentBusynessRow> {
  if segments.is_empty() || per_date_loads.is_empty() {
    return Vec::new();
  }

  let start_30d = max_date - Duration::days(WINDOW_30D_DAYS);
  let start_90d = max_date - Duration::days(WINDOW_90D_DAYS);
  let data_as_of = max_date.format("%Y-%m-%d").to_string();
  let num_segments = segments.len();

  let mut dataset_dates: BTreeSet<NaiveDate> = BTreeSet::new();
  let mut route_first_active: HashMap<&str, NaiveDate> = HashMap::new();
  let mut seg_totals_30d: HashMap<DayScope, Vec<f64>> = DayScope::ALL.iter().map(|&scope| (scope, vec![0.0; num_segments])).collect();
  let mut seg_totals_90d: HashMap<DayScope, Vec<f64>> = DayScope::ALL.iter().map(|&scope| (scope, vec![0.0; num_segments])).collect();

  for (&date, loads) in per_date_loads {
    if date < start_90d || date > max_date {
      continue;
    }
    dataset_dates.insert(date);
    let in_30d = date >= start_30d;
    let is_holiday = holiday_weekdays.contains(&date);
    let scopes = scopes_for_date(date, is_holiday);

    for (seg_idx, &passengers) in loads.iter().enumerate() {
      if passengers <= 0.0 {
        continue;
      }
      let route_id = segments[seg_idx].route_id.as_str();
      route_first_active.entry(route_id).and_modify(|first| *first = (*first).min(date)).or_insert(date);
      for &scope in &scopes {
        if let Some(totals) = seg_totals_90d.get_mut(&scope) {
          totals[seg_idx] += passengers;
        }
        if in_30d && let Some(totals) = seg_totals_30d.get_mut(&scope) {
          totals[seg_idx] += passengers;
        }
      }
    }
  }

  let scope_dates = bucket_scope_dates(&dataset_dates, holiday_weekdays);

  let mut metrics_by_scope: HashMap<DayScope, Vec<SegmentScopeMetric>> = HashMap::with_capacity(DayScope::ALL.len());
  for scope in DayScope::ALL {
    let totals_30d = &seg_totals_30d[&scope];
    let totals_90d = &seg_totals_90d[&scope];
    let dates_in_scope = scope_dates.get(&scope).map(Vec::as_slice).unwrap_or(&[]);

    let metrics: Vec<SegmentScopeMetric> = (0..num_segments)
      .map(|seg_idx| {
        let info = &segments[seg_idx];
        let route_id = info.route_id.as_str();
        let (days_30d, days_90d) = count_active_days(dates_in_scope, route_first_active.get(route_id).copied(), start_30d);

        let raw_30d = if days_30d > 0 { totals_30d[seg_idx] / days_30d as f64 } else { 0.0 };
        let raw_90d = if days_90d > 0 { totals_90d[seg_idx] / days_90d as f64 } else { 0.0 };
        let trips = supply.daily_trips(route_id, info.direction_id, scope.as_str()).filter(|&t| t > 0.0).unwrap_or(DEFAULT_FALLBACK_DAILY_TRIPS);
        let vehicle_cap = route_vehicle_capacity(route_id).unwrap_or(DEFAULT_VEHICLE_CAPACITY);

        let train_30d = raw_30d / trips;
        let train_90d = raw_90d / trips;
        let blended_train_load = blended_load(train_30d, days_30d, train_90d, scope);
        let utilization_pct = (blended_train_load / vehicle_cap) * 100.0;

        SegmentScopeMetric {
          seg_idx,
          avg_30d: round_one_decimal(raw_30d),
          avg_90d: round_one_decimal(raw_90d),
          avg_train_load_30d: round_one_decimal(train_30d),
          avg_train_load_90d: round_one_decimal(train_90d),
          blended_train_load,
          utilization_pct,
          sample_days_30d: days_30d,
          sample_days_90d: days_90d,
        }
      })
      .collect();

    metrics_by_scope.insert(scope, metrics);
  }

  // Network-wide weekday reference scale on capacity utilization percentage.
  let network_scale = weekday_or_all_scale(&metrics_by_scope, |m| m.utilization_pct);

  // Per-route weekday reference scale on blended per-train load.
  let build_route_scales = |scope: DayScope| -> HashMap<&str, ReferenceScale> {
    let mut grouped: HashMap<&str, Vec<f64>> = HashMap::new();
    for metric in metrics_by_scope.get(&scope).into_iter().flatten() {
      grouped.entry(segments[metric.seg_idx].route_id.as_str()).or_default().push(metric.blended_train_load);
    }
    grouped.into_iter().map(|(route_id, vals)| (route_id, ReferenceScale::from_values(&vals))).collect()
  };
  let mut route_scales = build_route_scales(DayScope::Weekday);
  let fallback_route_scales = build_route_scales(DayScope::All);
  for (route_id, fallback) in fallback_route_scales {
    if route_scales.get(route_id).is_none_or(ReferenceScale::is_empty) {
      route_scales.insert(route_id, fallback);
    }
  }

  let mut rows = Vec::with_capacity(DayScope::ALL.len() * num_segments);

  for scope in DayScope::ALL {
    let Some(mut metrics) = metrics_by_scope.remove(&scope) else {
      continue;
    };
    let scope_str = scope.as_str();
    // Emit in deterministic PK order: (day_scope, route_id, direction_id, from_stop_id, to_stop_id).
    metrics.sort_by(|left, right| {
      let li = &segments[left.seg_idx];
      let ri = &segments[right.seg_idx];
      (li.route_id.as_str(), li.direction_id, li.from_stop_id.as_str(), li.to_stop_id.as_str()).cmp(&(ri.route_id.as_str(), ri.direction_id, ri.from_stop_id.as_str(), ri.to_stop_id.as_str()))
    });

    for metric in metrics {
      let info = &segments[metric.seg_idx];
      let busy_score = network_scale.score(metric.utilization_pct);
      let route_busy_score = route_scales.get(info.route_id.as_str()).map_or(0, |scale| scale.score(metric.blended_train_load));
      rows.push(SegmentBusynessRow {
        day_scope: scope_str,
        route_id: info.route_id.clone(),
        direction_id: info.direction_id,
        stop_sequence: info.stop_sequence,
        from_stop_id: info.from_stop_id.clone(),
        to_stop_id: info.to_stop_id.clone(),
        direction_headsign: info.direction_headsign.clone(),
        avg_daily_onboard_30d: metric.avg_30d,
        avg_daily_onboard_90d: metric.avg_90d,
        avg_train_load_30d: metric.avg_train_load_30d,
        avg_train_load_90d: metric.avg_train_load_90d,
        utilization_pct: round_one_decimal(metric.utilization_pct),
        sample_days_30d: metric.sample_days_30d,
        sample_days_90d: metric.sample_days_90d,
        busy_score,
        route_busy_score,
        busy_level: classify_busy_level(busy_score),
        data_as_of: data_as_of.clone(),
      });
    }
  }

  rows
}

pub(crate) fn aggregate_parquet_file(path: &Path, topology: &[TopologyEdgeRow], frequencies: &[FrequencyWindowRow], provider_name: &str) -> Result<AggregatedRidership, ProcessorError> {
  let file = File::open(path)?;
  let reader = SerializedFileReader::new(file)?;
  let metadata = reader.metadata();
  let schema = metadata.file_metadata().schema_descr();

  let find_col = |target: &str| -> Result<usize, ProcessorError> {
    schema.columns().iter().position(|col| col.name().eq_ignore_ascii_case(target)).ok_or_else(|| ProcessorError::Invariant(format!("ridership Parquet is missing required column {target:?}")))
  };

  let origin_idx = find_col("origin")?;
  let dest_idx = find_col("destination")?;
  let date_idx = find_col("date")?;
  let passengers_idx = find_col("passengers").or_else(|_| find_col("ridership"))?;

  // If every row group has INT32 date stats, compute the 90-day cutoff before reading any row pages.
  let mut all_have_date_stats = metadata.num_row_groups() > 0;
  let mut stats_max_date: Option<NaiveDate> = None;
  for rg_idx in 0..metadata.num_row_groups() {
    let rg_meta = metadata.row_group(rg_idx);
    match date_stats_max(rg_meta.column(date_idx).statistics()) {
      Some(rg_max) => stats_max_date = Some(stats_max_date.map_or(rg_max, |current| current.max(rg_max))),
      None => {
        all_have_date_stats = false;
        break;
      }
    }
  }
  let prune_before_date = if all_have_date_stats { stats_max_date.map(|max_d| max_d - Duration::days(WINDOW_90D_DAYS)) } else { None };

  let supply = RouteSupply::from_frequencies(frequencies);
  let graph = RailGraph::from_topology(topology, &supply, PAID_INTERCHANGE_PAIRS);
  let num_segments = graph.segments().len();
  let mut interner = LabelInterner::new();
  let mut od_route_cache: HashMap<(usize, usize), Option<RouteAssignment>> = HashMap::new();

  let mut daily_stations: HashMap<(usize, NaiveDate), DailyStationCounts> = HashMap::new();
  let mut raw_transfer_pairs: HashMap<(String, String, NaiveDate), f64> = HashMap::new();
  let mut per_date_segment_loads: HashMap<NaiveDate, Vec<f64>> = HashMap::new();
  let mut observed_max_date: Option<NaiveDate> = None;
  let mut scanned_row_groups = 0_usize;
  let mut routed_od_passengers = 0_u64;
  let mut unrouted_od_passengers = 0_u64;
  let mut unrouted_od_pairs: HashSet<(usize, usize)> = HashSet::new();

  for rg_idx in 0..metadata.num_row_groups() {
    let rg_meta = metadata.row_group(rg_idx);
    if let Some(min_keep_date) = prune_before_date
      && let Some(rg_max_date) = date_stats_max(rg_meta.column(date_idx).statistics())
      && rg_max_date < min_keep_date
    {
      continue;
    }

    scanned_row_groups += 1;
    let rg_reader = reader.get_row_group(rg_idx)?;
    for row_result in rg_reader.get_row_iter(None)? {
      let row = row_result?;
      let Some(date) = extract_date_field(&row, date_idx) else {
        continue;
      };
      if let Some(min_keep_date) = prune_before_date
        && date < min_keep_date
      {
        continue;
      }
      let Some(passengers) = extract_passengers_field(&row, passengers_idx) else {
        continue;
      };
      let Some(origin_raw) = extract_str_field(&row, origin_idx) else {
        continue;
      };
      let Some(dest_raw) = extract_str_field(&row, dest_idx) else {
        continue;
      };

      let origin_label = interner.intern(&origin_raw);
      let dest_label = interner.intern(&dest_raw);

      match (origin_label, dest_label) {
        (InternedLabel::AllStations, InternedLabel::Station(dest_id)) => {
          observed_max_date = Some(observed_max_date.map_or(date, |current| current.max(date)));
          let entry = daily_stations.entry((dest_id, date)).or_default();
          entry.exits = entry.exits.saturating_add(passengers);
        }
        (InternedLabel::Station(origin_id), InternedLabel::AllStations) => {
          observed_max_date = Some(observed_max_date.map_or(date, |current| current.max(date)));
          let entry = daily_stations.entry((origin_id, date)).or_default();
          entry.entries = entry.entries.saturating_add(passengers);
        }
        (InternedLabel::Station(origin_id), InternedLabel::Station(dest_id)) if origin_id != dest_id && num_segments > 0 => {
          observed_max_date = Some(observed_max_date.map_or(date, |current| current.max(date)));
          if passengers == 0 {
            continue;
          }
          if let Some(assignment) = interner.assign_od(&graph, &mut od_route_cache, origin_id, dest_id) {
            routed_od_passengers = routed_od_passengers.saturating_add(passengers);
            let pax = passengers as f64;
            let loads = per_date_segment_loads.entry(date).or_insert_with(|| vec![0.0; num_segments]);
            for &(seg_idx, weight) in &assignment.segments {
              loads[seg_idx] += pax * weight;
            }
            for (from_stop, to_stop, weight) in &assignment.transfer_pairs {
              *raw_transfer_pairs.entry((from_stop.clone(), to_stop.clone(), date)).or_insert(0.0) += pax * *weight;
            }
          } else {
            unrouted_od_passengers = unrouted_od_passengers.saturating_add(passengers);
            unrouted_od_pairs.insert((origin_id, dest_id));
          }
        }
        _ => {}
      }
    }
  }

  println!(
    "[{provider_name}] Scanned {scanned_row_groups}/{} Parquet row group(s); {} station-day totals, {} routed OD passengers ({} unrouted across {} OD pair(s))",
    metadata.num_row_groups(),
    daily_stations.len(),
    routed_od_passengers,
    unrouted_od_passengers,
    unrouted_od_pairs.len(),
  );

  let Some(max_date) = observed_max_date else {
    return Ok(AggregatedRidership { stations: Vec::new(), segments: Vec::new() });
  };

  let mut stop_routes: HashMap<String, String> = HashMap::new();
  for seg in graph.segments() {
    for stop_id in [&seg.from_stop_id, &seg.to_stop_id] {
      if let Some(route_id) = graph.route_id_for_stop(stop_id) {
        stop_routes.insert(stop_id.clone(), route_id.to_owned());
      }
    }
  }

  let mut daily_transfers: HashMap<(String, NaiveDate), f64> = HashMap::new();
  for ((from_stop, to_stop, date), transfer_pax) in raw_transfer_pairs {
    let from_code = interner.station_id_for_stop(&from_stop).map(|id| interner.code(id));
    let to_code = interner.station_id_for_stop(&to_stop).map(|id| interner.code(id));
    match (from_code, to_code) {
      (Some(fc), Some(tc)) if fc == tc => {
        *daily_transfers.entry((fc.to_owned(), date)).or_insert(0.0) += transfer_pax;
      }
      (Some(fc), Some(tc)) => {
        *daily_transfers.entry((fc.to_owned(), date)).or_insert(0.0) += transfer_pax;
        *daily_transfers.entry((tc.to_owned(), date)).or_insert(0.0) += transfer_pax;
      }
      (Some(code), None) | (None, Some(code)) => {
        *daily_transfers.entry((code.to_owned(), date)).or_insert(0.0) += transfer_pax;
      }
      (None, None) => {}
    }
  }

  let daily_pairs: HashMap<(String, NaiveDate), (u64, u64)> = daily_stations.into_iter().map(|((id, date), counts)| ((interner.code(id).to_owned(), date), (counts.entries, counts.exits))).collect();

  let start_90d = max_date - Duration::days(WINDOW_90D_DAYS);
  let mut daily_network_totals: HashMap<NaiveDate, f64> = HashMap::new();
  for ((_, date), &(entries, exits)) in &daily_pairs {
    if *date >= start_90d && *date <= max_date {
      *daily_network_totals.entry(*date).or_insert(0.0) += (entries + exits) as f64;
    }
  }
  let holiday_weekdays = detect_holiday_weekdays(&daily_network_totals);

  let stations = build_station_busyness_rows(&daily_pairs, &daily_transfers, &stop_routes, &holiday_weekdays, max_date, provider_name);
  let segments = build_segment_busyness_rows(graph.segments(), &per_date_segment_loads, &supply, &holiday_weekdays, max_date);

  Ok(AggregatedRidership { stations, segments })
}
