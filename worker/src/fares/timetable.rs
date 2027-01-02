use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use worker::Result;
use worker::wasm_bindgen::JsValue;

use crate::database::ProviderDb;
use crate::map::timetable::render_filter_clause;

use super::{FareItem, FaresParams, round_currency};

const DEFAULT_CURRENCY: &str = "MYR";

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TimetableRouteRow {
  pub(crate) operator_id: String,
  pub(crate) route_id: String,
  pub(crate) origin_stop_id: Option<String>,
  pub(crate) destination_stop_id: Option<String>,
  pub(crate) fare: Option<f64>,
  pub(crate) currency: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TimetableRouteStopRow {
  pub(crate) operator_id: String,
  pub(crate) route_id: String,
  pub(crate) stop_sequence: i64,
  pub(crate) stop_id: String,
  pub(crate) fare_from_origin: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct TimetableDepartureRow {
  pub(crate) operator_id: String,
  pub(crate) route_id: String,
  pub(crate) fare: Option<f64>,
  pub(crate) currency: Option<String>,
  pub(crate) bus_type: Option<String>,
}

pub(crate) fn compute_timetable_fares(
  routes: &[TimetableRouteRow],
  route_stops: &[TimetableRouteStopRow],
  departures: &[TimetableDepartureRow],
  params: &FaresParams,
  max_rows: usize,
) -> Vec<FareItem> {
  if !params.rider_categories.is_empty() || !params.fare_media.is_empty() {
    return Vec::new();
  }

  let from_filter: BTreeSet<&str> = params.from_stop_ids.iter().map(String::as_str).collect();
  let to_filter: BTreeSet<&str> = params.to_stop_ids.iter().map(String::as_str).collect();
  let matches_from = |stop_id: Option<&str>| from_filter.is_empty() || stop_id.is_some_and(|s| from_filter.contains(s));
  let matches_to = |stop_id: Option<&str>| to_filter.is_empty() || stop_id.is_some_and(|s| to_filter.contains(s));

  let mut stops_by_route: BTreeMap<(&str, &str), Vec<&TimetableRouteStopRow>> = BTreeMap::new();
  for stop in route_stops {
    stops_by_route.entry((stop.operator_id.as_str(), stop.route_id.as_str())).or_default().push(stop);
  }
  for list in stops_by_route.values_mut() {
    list.sort_by_key(|s| s.stop_sequence);
  }

  let mut deps_by_route: BTreeMap<(&str, &str), Vec<&TimetableDepartureRow>> = BTreeMap::new();
  for dep in departures {
    deps_by_route.entry((dep.operator_id.as_str(), dep.route_id.as_str())).or_default().push(dep);
  }

  let mut results = Vec::new();
  #[derive(PartialEq, Eq, PartialOrd, Ord)]
  struct SeenFareKey {
    operator_id: String,
    route_id: String,
    from_stop: Option<String>,
    to_stop: Option<String>,
    bus_type: Option<String>,
    cents: i64,
    currency: String,
  }
  let mut seen: BTreeSet<SeenFareKey> = BTreeSet::new();

  let mut push_item = |operator_id: &str, route_id: &str, from_stop: Option<&str>, to_stop: Option<&str>, amount: f64, currency: &str, bus_type: Option<&str>| {
    if !amount.is_finite() || amount < 0.0 {
      return;
    }
    let rounded = round_currency(amount);
    let cents = (rounded * 100.0).round() as i64;
    let key = SeenFareKey {
      operator_id: operator_id.to_owned(),
      route_id: route_id.to_owned(),
      from_stop: from_stop.map(str::to_owned),
      to_stop: to_stop.map(str::to_owned),
      bus_type: bus_type.map(str::to_owned),
      cents,
      currency: currency.to_owned(),
    };
    if seen.insert(key) {
      results.push(FareItem {
        operator_id: Some(operator_id.to_owned()),
        route_id: Some(route_id.to_owned()),
        from_stop_id: from_stop.map(str::to_owned),
        to_stop_id: to_stop.map(str::to_owned),
        amount: rounded,
        currency: currency.to_owned(),
        rider_category: None,
        fare_media: None,
        bus_type: bus_type.map(str::to_owned),
      });
    }
  };

  for route in routes {
    let route_key = (route.operator_id.as_str(), route.route_id.as_str());
    let route_deps = deps_by_route.get(&route_key).map(Vec::as_slice).unwrap_or(&[]);
    if params.date.is_some() && route_deps.is_empty() {
      continue;
    }
    let route_currency = route.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_CURRENCY);

    let stops = stops_by_route.get(&route_key).map(Vec::as_slice).unwrap_or(&[]);
    if stops.len() >= 2 {
      let origin_stop = route.origin_stop_id.as_deref().unwrap_or(stops[0].stop_id.as_str());
      let dest_stop = route.destination_stop_id.as_deref().unwrap_or(stops[stops.len() - 1].stop_id.as_str());

      for i in 0..stops.len() {
        let from = stops[i];
        if !matches_from(Some(from.stop_id.as_str())) {
          continue;
        }
        for &to in &stops[(i + 1)..] {
          if !matches_to(Some(to.stop_id.as_str())) {
            continue;
          }

          let is_full_route = from.stop_id == origin_stop && to.stop_id == dest_stop;
          if is_full_route {
            let mut emitted_from_deps = false;
            for dep in route_deps {
              if let Some(fare) = dep.fare.or(route.fare) {
                let currency = dep.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(route_currency);
                push_item(&route.operator_id, &route.route_id, Some(&from.stop_id), Some(&to.stop_id), fare, currency, dep.bus_type.as_deref());
                emitted_from_deps = true;
              }
            }
            if !emitted_from_deps {
              if let Some(fare) = route.fare {
                push_item(&route.operator_id, &route.route_id, Some(&from.stop_id), Some(&to.stop_id), fare, route_currency, None);
              } else if let (Some(f0), Some(f1)) = (from.fare_from_origin.or(Some(0.0)), to.fare_from_origin)
                && f1 >= f0
              {
                push_item(&route.operator_id, &route.route_id, Some(&from.stop_id), Some(&to.stop_id), f1 - f0, route_currency, None);
              }
            }
          } else {
            let from_offset = from.fare_from_origin.or_else(|| (i == 0).then_some(0.0));
            if let (Some(f0), Some(f1)) = (from_offset, to.fare_from_origin)
              && f1 >= f0
            {
              push_item(&route.operator_id, &route.route_id, Some(&from.stop_id), Some(&to.stop_id), f1 - f0, route_currency, None);
            }
          }
        }
      }
    } else if matches_from(route.origin_stop_id.as_deref()) && matches_to(route.destination_stop_id.as_deref()) {
      let mut emitted_from_deps = false;
      for dep in route_deps {
        if let Some(fare) = dep.fare.or(route.fare) {
          let currency = dep.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(route_currency);
          push_item(&route.operator_id, &route.route_id, route.origin_stop_id.as_deref(), route.destination_stop_id.as_deref(), fare, currency, dep.bus_type.as_deref());
          emitted_from_deps = true;
        }
      }
      if !emitted_from_deps && let Some(fare) = route.fare {
        push_item(&route.operator_id, &route.route_id, route.origin_stop_id.as_deref(), route.destination_stop_id.as_deref(), fare, route_currency, None);
      }
    }
  }

  results.sort_by(|a, b| {
    a.operator_id
      .cmp(&b.operator_id)
      .then_with(|| a.route_id.cmp(&b.route_id))
      .then_with(|| a.from_stop_id.cmp(&b.from_stop_id))
      .then_with(|| a.to_stop_id.cmp(&b.to_stop_id))
      .then_with(|| a.bus_type.cmp(&b.bus_type))
      .then_with(|| a.amount.total_cmp(&b.amount))
  });
  results.truncate(max_rows);
  results
}

pub(super) async fn query(db: &ProviderDb, params: &FaresParams, max_rows: usize) -> Result<Option<Vec<FareItem>>> {
  if !params.rider_categories.is_empty() || !params.fare_media.is_empty() {
    return Ok(Some(Vec::new()));
  }

  let has_operator = params.operator_id.is_some();
  let has_routes = !params.route_ids.is_empty();
  let mut bind_values = Vec::with_capacity(2);
  if let Some(op) = params.operator_id.as_deref() {
    bind_values.push(JsValue::from_str(op));
  }
  if has_routes {
    bind_values.push(JsValue::from_str(&serde_json::to_string(&params.route_ids)?));
  }

  let routes_sql = format!(
    "SELECT operator_id, route_id, origin_stop_id, destination_stop_id, fare, currency\nFROM routes\n{}\nORDER BY operator_id ASC, route_id ASC",
    render_filter_clause("routes", has_operator, has_routes, false)
  );
  let stops_sql = format!(
    "SELECT operator_id, route_id, stop_sequence, stop_id, fare_from_origin\nFROM route_stops\n{}\nORDER BY operator_id ASC, route_id ASC, stop_sequence ASC",
    render_filter_clause("route_stops", has_operator, has_routes, false)
  );
  let departures_sql = match params.date {
    Some(date) => format!(
      "SELECT DISTINCT operator_id, route_id, fare, currency, bus_type\nFROM departures\nWHERE {} = 1\n  AND start_date <= {}\n  AND end_date >= {}\n{}\nORDER BY operator_id ASC, route_id ASC, bus_type ASC, fare ASC",
      date.weekday,
      date.yyyymmdd,
      date.yyyymmdd,
      render_filter_clause("departures", has_operator, has_routes, true)
    ),
    None => format!(
      "SELECT DISTINCT operator_id, route_id, fare, currency, bus_type\nFROM departures\n{}\nORDER BY operator_id ASC, route_id ASC, bus_type ASC, fare ASC",
      render_filter_clause("departures", has_operator, has_routes, false)
    ),
  };

  let prepare = |sql: &str| -> Result<_> {
    let stmt = db.prepare(sql);
    if bind_values.is_empty() { Ok(stmt) } else { stmt.bind(&bind_values) }
  };

  let mut batch =
    db.batch(vec![("timetable_fare_routes", prepare(&routes_sql)?), ("timetable_fare_stops", prepare(&stops_sql)?), ("timetable_fare_departures", prepare(&departures_sql)?)]).await?.into_iter();
  let routes_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing timetable_fare_routes result".into()))?;
  let stops_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing timetable_fare_stops result".into()))?;
  let deps_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing timetable_fare_departures result".into()))?;
  if !routes_res.success() || !stops_res.success() || !deps_res.success() {
    return Ok(None);
  }

  let routes = routes_res.results::<TimetableRouteRow>()?;
  let stops = stops_res.results::<TimetableRouteStopRow>()?;
  let deps = deps_res.results::<TimetableDepartureRow>()?;

  Ok(Some(compute_timetable_fares(&routes, &stops, &deps, params, max_rows)))
}
