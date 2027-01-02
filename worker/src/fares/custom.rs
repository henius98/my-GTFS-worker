use std::collections::{BTreeMap, BTreeSet, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::json;
use worker::wasm_bindgen::JsValue;
use worker::{D1PreparedStatement, D1Type, Env, Request, Response, Result, Url};

use crate::auth::{self, AnonymousAccess, AuthErrorFormat};
use crate::database::{self, ProviderDb};

use super::{FareItem, FareMedia, FareRiderCategory, FaresParams, round_currency};

const DEFAULT_CURRENCY: &str = "MYR";
const DEFAULT_RIDER_CATEGORY: &str = "adult";
const DEFAULT_FARE_MEDIA: &str = "cash";
const BATCH_CHUNK_ROWS: usize = 1_000;

const EXISTING_ROUTES_SQL: &str = "SELECT route_id FROM routes WHERE route_id IN (SELECT value FROM json_each(?1))";
const EXISTING_STOPS_SQL: &str = "SELECT stop_id FROM stops WHERE stop_id IN (SELECT value FROM json_each(?1))";
const CONNECTING_ROUTES_SQL: &str = "SELECT DISTINCT t.route_id, st1.stop_id AS from_stop_id, st2.stop_id AS to_stop_id \
  FROM trips t \
  JOIN stop_times st1 ON st1.trip_id = t.trip_id \
  JOIN stop_times st2 ON st2.trip_id = t.trip_id \
  WHERE st1.stop_id IN (SELECT value FROM json_each(?1)) \
    AND st2.stop_id IN (SELECT value FROM json_each(?2)) \
    AND st1.stop_sequence < st2.stop_sequence";

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct CustomFareRow {
  pub(crate) from_stop_id: String,
  pub(crate) to_stop_id: String,
  pub(crate) route_id: String,
  pub(crate) rider_category_id: String,
  pub(crate) rider_category_name: Option<String>,
  pub(crate) is_default_fare_category: Option<i64>,
  pub(crate) fare_media_id: String,
  pub(crate) fare_media_name: Option<String>,
  pub(crate) fare_media_type: Option<i64>,
  pub(crate) amount: f64,
  pub(crate) currency: String,
}

#[derive(Deserialize)]
struct RouteIdRow {
  route_id: String,
}

#[derive(Deserialize)]
struct StopIdRow {
  stop_id: String,
}

#[derive(Deserialize)]
struct ConnectingRouteRow {
  route_id: String,
  from_stop_id: String,
  to_stop_id: String,
}

type ResolvedOdKey = (Option<String>, String, String, String, String);
type BestOdMap<'a> = BTreeMap<ResolvedOdKey, (RuleSpecificity, &'a CustomFareRow)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RuleSpecificity {
  NetworkFlat = 1,
  RouteFlat = 2,
  NetworkOd = 3,
  RouteOd = 4,
}

fn rule_specificity(row: &CustomFareRow) -> RuleSpecificity {
  let has_route = !row.route_id.is_empty();
  let has_od = !row.from_stop_id.is_empty() && !row.to_stop_id.is_empty();
  match (has_route, has_od) {
    (true, true) => RuleSpecificity::RouteOd,
    (false, true) => RuleSpecificity::NetworkOd,
    (true, false) => RuleSpecificity::RouteFlat,
    (false, false) => RuleSpecificity::NetworkFlat,
  }
}

fn row_to_fare_item(row: &CustomFareRow, route_id: Option<String>, from_stop_id: Option<String>, to_stop_id: Option<String>) -> FareItem {
  let currency = if row.currency.trim().is_empty() { DEFAULT_CURRENCY.to_owned() } else { row.currency.trim().to_owned() };
  FareItem {
    operator_id: None,
    route_id,
    from_stop_id,
    to_stop_id,
    amount: round_currency(row.amount),
    currency,
    rider_category: Some(FareRiderCategory { id: row.rider_category_id.clone(), name: row.rider_category_name.clone(), is_default: row.is_default_fare_category.is_some_and(|v| v != 0) }),
    fare_media: Some(FareMedia { id: row.fare_media_id.clone(), name: row.fare_media_name.clone(), media_type: row.fare_media_type }),
    bus_type: None,
  }
}

pub(crate) fn resolve_custom_fares(
  rows: &[CustomFareRow],
  params: &FaresParams,
  valid_from_stops: &BTreeSet<String>,
  valid_to_stops: &BTreeSet<String>,
  valid_routes: &BTreeSet<String>,
  connecting_routes: &BTreeMap<(String, String), BTreeSet<String>>,
  max_rows: usize,
) -> Vec<FareItem> {
  let has_from = !params.from_stop_ids.is_empty();
  let has_to = !params.to_stop_ids.is_empty();
  let has_routes = !params.route_ids.is_empty();

  if (has_from && valid_from_stops.is_empty()) || (has_to && valid_to_stops.is_empty()) || (has_routes && valid_routes.is_empty()) {
    return Vec::new();
  }

  let mut items = Vec::new();

  if has_from && has_to {
    let mut best: BestOdMap<'_> = BTreeMap::new();
    for from_id in valid_from_stops {
      for to_id in valid_to_stops {
        let pair_key = (from_id.clone(), to_id.clone());
        let serving_routes = connecting_routes.get(&pair_key);

        let target_routes: Vec<Option<String>> = if has_routes {
          valid_routes.iter().cloned().map(Some).collect()
        } else {
          let mut routes_for_pair: Vec<Option<String>> = Vec::new();
          let mut has_route_specific_rule = false;
          for row in rows {
            if !row.route_id.is_empty()
              && ((row.from_stop_id == *from_id && row.to_stop_id == *to_id)
                || (row.from_stop_id.is_empty() && row.to_stop_id.is_empty() && serving_routes.is_some_and(|set| set.contains(&row.route_id))))
            {
              has_route_specific_rule = true;
              if !routes_for_pair.contains(&Some(row.route_id.clone())) {
                routes_for_pair.push(Some(row.route_id.clone()));
              }
            }
          }
          if has_route_specific_rule {
            routes_for_pair.sort();
            routes_for_pair
          } else {
            vec![None]
          }
        };

        for target_route in &target_routes {
          for row in rows {
            let spec = rule_specificity(row);
            let matches = match spec {
              RuleSpecificity::RouteOd => row.from_stop_id == *from_id && row.to_stop_id == *to_id && target_route.as_deref() == Some(row.route_id.as_str()),
              RuleSpecificity::NetworkOd => row.from_stop_id == *from_id && row.to_stop_id == *to_id,
              RuleSpecificity::RouteFlat => target_route.as_deref() == Some(row.route_id.as_str()) && serving_routes.is_some_and(|set| set.contains(&row.route_id)),
              RuleSpecificity::NetworkFlat => true,
            };
            if !matches {
              continue;
            }
            let key = (target_route.clone(), from_id.clone(), to_id.clone(), row.rider_category_id.clone(), row.fare_media_id.clone());
            match best.get(&key) {
              Some(&(existing_spec, _)) if existing_spec >= spec => {}
              _ => {
                best.insert(key, (spec, row));
              }
            }
          }
        }
      }
    }
    for ((route_id, from_id, to_id, _, _), (_, row)) in best {
      items.push(row_to_fare_item(row, route_id, Some(from_id), Some(to_id)));
    }
  } else if has_routes && !has_from && !has_to {
    let mut best_flat: BTreeMap<(String, String, String), (RuleSpecificity, &CustomFareRow)> = BTreeMap::new();
    for route_id in valid_routes {
      for row in rows {
        let spec = rule_specificity(row);
        if spec == RuleSpecificity::RouteOd && row.route_id == *route_id {
          items.push(row_to_fare_item(row, Some(route_id.clone()), Some(row.from_stop_id.clone()), Some(row.to_stop_id.clone())));
        } else if (spec == RuleSpecificity::RouteFlat && row.route_id == *route_id) || spec == RuleSpecificity::NetworkFlat {
          let key = (route_id.clone(), row.rider_category_id.clone(), row.fare_media_id.clone());
          match best_flat.get(&key) {
            Some(&(existing_spec, _)) if existing_spec >= spec => {}
            _ => {
              best_flat.insert(key, (spec, row));
            }
          }
        }
      }
    }
    for ((route_id, _, _), (_, row)) in best_flat {
      items.push(row_to_fare_item(row, Some(route_id), None, None));
    }
  } else if has_from || has_to {
    let mut best_od: BestOdMap<'_> = BTreeMap::new();
    let mut best_flat: BTreeMap<(Option<String>, String, String), (RuleSpecificity, &CustomFareRow)> = BTreeMap::new();
    for row in rows {
      let spec = rule_specificity(row);
      if spec >= RuleSpecificity::NetworkOd {
        if has_from && !valid_from_stops.contains(&row.from_stop_id) {
          continue;
        }
        if has_to && !valid_to_stops.contains(&row.to_stop_id) {
          continue;
        }
        if has_routes && !row.route_id.is_empty() && !valid_routes.contains(&row.route_id) {
          continue;
        }
        let target_routes: Vec<Option<String>> = if !row.route_id.is_empty() {
          vec![Some(row.route_id.clone())]
        } else if has_routes {
          valid_routes.iter().cloned().map(Some).collect()
        } else {
          vec![None]
        };
        for target_route in target_routes {
          let key = (target_route, row.from_stop_id.clone(), row.to_stop_id.clone(), row.rider_category_id.clone(), row.fare_media_id.clone());
          match best_od.get(&key) {
            Some(&(existing_spec, _)) if existing_spec >= spec => {}
            _ => {
              best_od.insert(key, (spec, row));
            }
          }
        }
      } else {
        if has_routes && !row.route_id.is_empty() && !valid_routes.contains(&row.route_id) {
          continue;
        }
        let target_routes: Vec<Option<String>> = if !row.route_id.is_empty() {
          vec![Some(row.route_id.clone())]
        } else if has_routes {
          valid_routes.iter().cloned().map(Some).collect()
        } else {
          vec![None]
        };
        for target_route in target_routes {
          let key = (target_route, row.rider_category_id.clone(), row.fare_media_id.clone());
          match best_flat.get(&key) {
            Some(&(existing_spec, _)) if existing_spec >= spec => {}
            _ => {
              best_flat.insert(key, (spec, row));
            }
          }
        }
      }
    }
    for ((route_id, from_id, to_id, _, _), (_, row)) in best_od {
      items.push(row_to_fare_item(row, route_id, Some(from_id), Some(to_id)));
    }
    if items.is_empty() {
      for ((route_id, _, _), (_, row)) in best_flat {
        let from_id = (has_from && valid_from_stops.len() == 1).then(|| valid_from_stops.iter().next().cloned()).flatten();
        let to_id = (has_to && valid_to_stops.len() == 1).then(|| valid_to_stops.iter().next().cloned()).flatten();
        items.push(row_to_fare_item(row, route_id, from_id, to_id));
      }
    }
  } else {
    for row in rows {
      let route_id = (!row.route_id.is_empty()).then(|| row.route_id.clone());
      let from_id = (!row.from_stop_id.is_empty()).then(|| row.from_stop_id.clone());
      let to_id = (!row.to_stop_id.is_empty()).then(|| row.to_stop_id.clone());
      items.push(row_to_fare_item(row, route_id, from_id, to_id));
    }
  }

  items.sort_by(|a, b| {
    a.route_id
      .cmp(&b.route_id)
      .then_with(|| a.from_stop_id.cmp(&b.from_stop_id))
      .then_with(|| a.to_stop_id.cmp(&b.to_stop_id))
      .then_with(|| a.rider_category.as_ref().map(|c| c.id.as_str()).cmp(&b.rider_category.as_ref().map(|c| c.id.as_str())))
      .then_with(|| a.fare_media.as_ref().map(|m| m.id.as_str()).cmp(&b.fare_media.as_ref().map(|m| m.id.as_str())))
  });
  items.truncate(max_rows);
  items
}

const CANDIDATE_SELECT_FROM: &str = "SELECT\n\
       cf.from_stop_id,\n\
       cf.to_stop_id,\n\
       cf.route_id,\n\
       cf.rider_category_id,\n\
       rc.rider_category_name,\n\
       rc.is_default_fare_category,\n\
       cf.fare_media_id,\n\
       fm.fare_media_name,\n\
       fm.fare_media_type,\n\
       cf.amount,\n\
       cf.currency\n\
     FROM custom_fares cf\n\
     LEFT JOIN custom_rider_categories rc ON rc.rider_category_id = cf.rider_category_id\n\
     LEFT JOIN custom_fare_media fm ON fm.fare_media_id = cf.fare_media_id\n";

const CANDIDATE_ORDER_BY: &str =
  "ORDER BY (cf.route_id <> '') DESC, (cf.from_stop_id <> '') DESC, cf.route_id ASC, cf.from_stop_id ASC, cf.to_stop_id ASC, cf.rider_category_id ASC, cf.fare_media_id ASC";

fn build_candidate_fares_sql(params: &FaresParams, max_rows: usize) -> std::result::Result<(String, Vec<String>), serde_json::Error> {
  let mut binds = Vec::new();
  let mut shared_clauses = Vec::new();
  let mut push_json = |items: &[String]| -> std::result::Result<usize, serde_json::Error> {
    binds.push(serde_json::to_string(items)?);
    Ok(binds.len())
  };

  let has_from = !params.from_stop_ids.is_empty();
  let has_to = !params.to_stop_ids.is_empty();
  let has_routes = !params.route_ids.is_empty();

  if has_routes {
    let r_idx = push_json(&params.route_ids)?;
    shared_clauses.push(format!("(cf.route_id IN (SELECT value FROM json_each(?{r_idx})) OR cf.route_id = '')"));
  }
  if !params.rider_categories.is_empty() {
    let c_idx = push_json(&params.rider_categories)?;
    shared_clauses.push(format!("LOWER(cf.rider_category_id) IN (SELECT value FROM json_each(?{c_idx}))"));
  }
  if !params.fare_media.is_empty() {
    let m_idx = push_json(&params.fare_media)?;
    shared_clauses.push(format!("LOWER(cf.fare_media_id) IN (SELECT value FROM json_each(?{m_idx}))"));
  }

  if !has_from && !has_to && !has_routes {
    let mut sql = String::from(CANDIDATE_SELECT_FROM);
    if !shared_clauses.is_empty() {
      sql.push_str("WHERE ");
      sql.push_str(&shared_clauses.join("\n  AND "));
      sql.push('\n');
    }
    sql.push_str(CANDIDATE_ORDER_BY);
    sql.push_str(&format!("\nLIMIT {max_rows}"));
    return Ok((sql, binds));
  }

  let mut od_clauses = shared_clauses.clone();
  if has_from && has_to {
    let f_idx = push_json(&params.from_stop_ids)?;
    let t_idx = push_json(&params.to_stop_ids)?;
    od_clauses.push(format!("cf.from_stop_id IN (SELECT value FROM json_each(?{f_idx})) AND cf.to_stop_id IN (SELECT value FROM json_each(?{t_idx}))"));
  } else if has_from {
    let f_idx = push_json(&params.from_stop_ids)?;
    od_clauses.push(format!("cf.from_stop_id IN (SELECT value FROM json_each(?{f_idx}))"));
  } else if has_to {
    let t_idx = push_json(&params.to_stop_ids)?;
    od_clauses.push(format!("cf.from_stop_id IN (SELECT stop_id FROM stops) AND cf.to_stop_id IN (SELECT value FROM json_each(?{t_idx}))"));
  } else {
    od_clauses.push("cf.from_stop_id <> '' AND cf.to_stop_id <> ''".to_owned());
  }

  let mut flat_clauses = shared_clauses;
  flat_clauses.push("cf.from_stop_id = '' AND cf.to_stop_id = ''".to_owned());

  let od_limit = max_rows.saturating_mul(4).max(max_rows);
  let sql = format!(
    "SELECT * FROM (\n{CANDIDATE_SELECT_FROM}WHERE {}\n{CANDIDATE_ORDER_BY}\nLIMIT {od_limit}\n)\n\
     UNION ALL\n\
     SELECT * FROM (\n{CANDIDATE_SELECT_FROM}WHERE {}\n{CANDIDATE_ORDER_BY}\nLIMIT {max_rows}\n)",
    od_clauses.join("\n  AND "),
    flat_clauses.join("\n  AND "),
  );
  Ok((sql, binds))
}

pub(super) async fn query(db: &ProviderDb, params: &FaresParams, max_rows: usize) -> Result<Option<Vec<FareItem>>> {
  let mut stop_ids_to_check = BTreeSet::new();
  for id in &params.from_stop_ids {
    stop_ids_to_check.insert(id.clone());
  }
  for id in &params.to_stop_ids {
    stop_ids_to_check.insert(id.clone());
  }

  let (fares_sql, fare_binds) = build_candidate_fares_sql(params, max_rows)?;
  let fare_js_binds: Vec<JsValue> = fare_binds.iter().map(|s| JsValue::from_str(s)).collect();
  let fares_stmt = if fare_js_binds.is_empty() { db.prepare(&fares_sql) } else { db.prepare(&fares_sql).bind(&fare_js_binds)? };

  let mut statements: Vec<(&'static str, D1PreparedStatement)> = vec![("custom_fares_query", fares_stmt)];
  let check_stops = !stop_ids_to_check.is_empty();
  let check_routes = !params.route_ids.is_empty();
  let check_connections = !params.from_stop_ids.is_empty() && !params.to_stop_ids.is_empty();

  if check_stops {
    let json_stops = serde_json::to_string(&stop_ids_to_check.iter().collect::<Vec<_>>())?;
    statements.push(("existing_stops", db.prepare(EXISTING_STOPS_SQL).bind_refs(&D1Type::Text(&json_stops))?));
  }
  if check_routes {
    let json_routes = serde_json::to_string(&params.route_ids)?;
    statements.push(("existing_routes", db.prepare(EXISTING_ROUTES_SQL).bind_refs(&D1Type::Text(&json_routes))?));
  }
  if check_connections {
    let from_json = serde_json::to_string(&params.from_stop_ids)?;
    let to_json = serde_json::to_string(&params.to_stop_ids)?;
    statements.push(("connecting_routes", db.prepare(CONNECTING_ROUTES_SQL).bind(&[JsValue::from_str(&from_json), JsValue::from_str(&to_json)])?));
  }

  let mut batch = db.batch(statements).await?.into_iter();
  let fares_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing custom_fares_query result".into()))?;
  if !fares_res.success() {
    return Ok(None);
  }
  let rows = fares_res.results::<CustomFareRow>()?;

  let mut valid_stops = BTreeSet::new();
  if check_stops {
    let stops_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing existing_stops result".into()))?;
    if !stops_res.success() {
      return Ok(None);
    }
    for row in stops_res.results::<StopIdRow>()? {
      valid_stops.insert(row.stop_id);
    }
  }
  let valid_from: BTreeSet<String> = params.from_stop_ids.iter().filter(|id| valid_stops.contains(*id)).cloned().collect();
  let valid_to: BTreeSet<String> = params.to_stop_ids.iter().filter(|id| valid_stops.contains(*id)).cloned().collect();

  let mut valid_routes = BTreeSet::new();
  if check_routes {
    let routes_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing existing_routes result".into()))?;
    if !routes_res.success() {
      return Ok(None);
    }
    for row in routes_res.results::<RouteIdRow>()? {
      valid_routes.insert(row.route_id);
    }
  }

  let mut connecting_routes: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
  if check_connections {
    let conn_res = batch.next().ok_or_else(|| worker::Error::RustError("Missing connecting_routes result".into()))?;
    if !conn_res.success() {
      return Ok(None);
    }
    for row in conn_res.results::<ConnectingRouteRow>()? {
      connecting_routes.entry((row.from_stop_id, row.to_stop_id)).or_default().insert(row.route_id);
    }
  }

  Ok(Some(resolve_custom_fares(&rows, params, &valid_from, &valid_to, &valid_routes, &connecting_routes, max_rows)))
}

// ── Admin PUT /<provider>/fares ─────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UploadMode {
  #[default]
  Upsert,
  Replace,
}

impl UploadMode {
  fn as_str(self) -> &'static str {
    match self {
      Self::Upsert => "upsert",
      Self::Replace => "replace",
    }
  }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomFaresUploadPayload {
  #[serde(default)]
  pub(crate) mode: UploadMode,
  #[serde(default)]
  pub(crate) currency: Option<String>,
  #[serde(default)]
  pub(crate) clear_route_ids: Vec<String>,
  #[serde(default)]
  pub(crate) rider_categories: Vec<RiderCategoryInput>,
  #[serde(default)]
  pub(crate) fare_media: Vec<FareMediaInput>,
  #[serde(default)]
  pub(crate) fares: Vec<FareRuleInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RiderCategoryInput {
  pub(crate) id: String,
  #[serde(default)]
  pub(crate) name: Option<String>,
  #[serde(default)]
  pub(crate) is_default: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FareMediaInput {
  pub(crate) id: String,
  #[serde(default)]
  pub(crate) name: Option<String>,
  #[serde(default, rename = "type")]
  pub(crate) media_type: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FareRuleInput {
  #[serde(default)]
  pub(crate) route_id: Option<String>,
  #[serde(default)]
  pub(crate) from_stop_id: Option<String>,
  #[serde(default)]
  pub(crate) to_stop_id: Option<String>,
  #[serde(default)]
  pub(crate) rider_category: Option<String>,
  #[serde(default)]
  pub(crate) fare_media: Option<String>,
  pub(crate) amount: Option<f64>,
  #[serde(default)]
  pub(crate) currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct FareRuleKey {
  pub(crate) from_stop_id: String,
  pub(crate) to_stop_id: String,
  pub(crate) route_id: String,
  pub(crate) rider_category_id: String,
  pub(crate) fare_media_id: String,
}

#[derive(Debug, PartialEq)]
pub(crate) struct NormalizedFareUpsert {
  pub(crate) key: FareRuleKey,
  pub(crate) amount: f64,
  pub(crate) currency: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NormalizedRiderCategory {
  pub(crate) id: String,
  pub(crate) name: Option<String>,
  pub(crate) is_default: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NormalizedFareMedia {
  pub(crate) id: String,
  pub(crate) name: Option<String>,
  pub(crate) media_type: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct NormalizedUpload {
  pub(crate) mode: UploadMode,
  pub(crate) clear_route_ids: Vec<String>,
  pub(crate) rider_categories: Vec<NormalizedRiderCategory>,
  pub(crate) fare_media: Vec<NormalizedFareMedia>,
  pub(crate) upserts: Vec<NormalizedFareUpsert>,
  pub(crate) deletes: Vec<FareRuleKey>,
  pub(crate) referenced_route_ids: BTreeSet<String>,
  pub(crate) referenced_stop_ids: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum UploadError {
  BadRequest(String),
  PayloadTooLarge(String),
}

#[derive(Serialize)]
struct UploadCounts {
  rider_categories_upserted: usize,
  fare_media_upserted: usize,
  fares_upserted: usize,
  fares_deleted: usize,
  routes_cleared: usize,
}

#[derive(Serialize)]
struct CustomFaresUploadResponse {
  provider: String,
  mode: &'static str,
  counts: UploadCounts,
}

fn validate_non_empty_id(raw: &str, field: &str) -> std::result::Result<String, UploadError> {
  let trimmed = raw.trim();
  if trimmed.is_empty() || trimmed.len() > crate::MAX_IDENTIFIER_BYTES {
    return Err(UploadError::BadRequest(format!("Invalid {field}; must be 1 to {} bytes", crate::MAX_IDENTIFIER_BYTES)));
  }
  Ok(trimmed.to_owned())
}

fn validate_optional_id(raw: Option<&str>, field: &str) -> std::result::Result<String, UploadError> {
  match raw.map(str::trim).filter(|s| !s.is_empty()) {
    Some(value) if value.len() <= crate::MAX_IDENTIFIER_BYTES => Ok(value.to_owned()),
    Some(_) => Err(UploadError::BadRequest(format!("Invalid {field}; must be at most {} bytes", crate::MAX_IDENTIFIER_BYTES))),
    None => Ok(String::new()),
  }
}

pub(crate) fn normalize_upload(payload: CustomFaresUploadPayload, max_rows: usize) -> std::result::Result<NormalizedUpload, UploadError> {
  let total_rows = payload.rider_categories.len().saturating_add(payload.fare_media.len()).saturating_add(payload.fares.len());
  if total_rows > max_rows {
    return Err(UploadError::PayloadTooLarge(format!("Upload contains {total_rows} rows, exceeding maximum of {max_rows}")));
  }
  if payload.mode == UploadMode::Upsert && payload.clear_route_ids.is_empty() && payload.rider_categories.is_empty() && payload.fare_media.is_empty() && payload.fares.is_empty() {
    return Err(UploadError::BadRequest("Upsert payload must include at least one fare, rider_category, fare_media, or clear_route_ids entry".to_owned()));
  }

  let default_currency = payload.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_CURRENCY).to_owned();

  let mut clear_route_ids = Vec::new();
  let mut seen_clear = HashSet::new();
  for raw in payload.clear_route_ids {
    let trimmed = raw.trim();
    if trimmed.len() > crate::MAX_IDENTIFIER_BYTES {
      return Err(UploadError::BadRequest(format!("Invalid clear_route_ids entry; must be at most {} bytes", crate::MAX_IDENTIFIER_BYTES)));
    }
    if seen_clear.insert(trimmed.to_owned()) {
      clear_route_ids.push(trimmed.to_owned());
    }
  }

  let mut rider_categories = Vec::with_capacity(payload.rider_categories.len());
  let mut seen_cats = HashSet::new();
  for cat in payload.rider_categories {
    let id = validate_non_empty_id(&cat.id, "rider_categories[].id")?;
    if !seen_cats.insert(id.clone()) {
      return Err(UploadError::BadRequest(format!("Duplicate rider_categories[].id '{id}'")));
    }
    let name = cat.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    rider_categories.push(NormalizedRiderCategory { id, name, is_default: i64::from(cat.is_default) });
  }

  let mut fare_media = Vec::with_capacity(payload.fare_media.len());
  let mut seen_media = HashSet::new();
  for media in payload.fare_media {
    let id = validate_non_empty_id(&media.id, "fare_media[].id")?;
    if !seen_media.insert(id.clone()) {
      return Err(UploadError::BadRequest(format!("Duplicate fare_media[].id '{id}'")));
    }
    if let Some(t) = media.media_type
      && !(0..=4).contains(&t)
    {
      return Err(UploadError::BadRequest(format!("Invalid fare_media[].type {t} for '{id}'; expected integer 0..=4")));
    }
    let name = media.name.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    fare_media.push(NormalizedFareMedia { id, name, media_type: media.media_type });
  }

  let mut upserts = Vec::new();
  let mut deletes = Vec::new();
  let mut seen_keys = HashSet::with_capacity(payload.fares.len());
  let mut referenced_route_ids = BTreeSet::new();
  let mut referenced_stop_ids = BTreeSet::new();

  for rule in payload.fares {
    let route_id = validate_optional_id(rule.route_id.as_deref(), "fares[].route_id")?;
    let from_stop_id = validate_optional_id(rule.from_stop_id.as_deref(), "fares[].from_stop_id")?;
    let to_stop_id = validate_optional_id(rule.to_stop_id.as_deref(), "fares[].to_stop_id")?;
    if from_stop_id.is_empty() != to_stop_id.is_empty() {
      return Err(UploadError::BadRequest("fares[] must specify both from_stop_id and to_stop_id for OD rules, or neither for flat rules".to_owned()));
    }
    let rider_category_id = match rule.rider_category.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
      Some(v) => validate_non_empty_id(v, "fares[].rider_category")?,
      None => DEFAULT_RIDER_CATEGORY.to_owned(),
    };
    let fare_media_id = match rule.fare_media.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
      Some(v) => validate_non_empty_id(v, "fares[].fare_media")?,
      None => DEFAULT_FARE_MEDIA.to_owned(),
    };

    let key = FareRuleKey { from_stop_id, to_stop_id, route_id, rider_category_id, fare_media_id };
    if !seen_keys.insert(key.clone()) {
      return Err(UploadError::BadRequest(format!(
        "Duplicate fare rule for (from_stop_id='{}', to_stop_id='{}', route_id='{}', rider_category='{}', fare_media='{}')",
        key.from_stop_id, key.to_stop_id, key.route_id, key.rider_category_id, key.fare_media_id
      )));
    }

    match rule.amount {
      Some(amount) => {
        if !amount.is_finite() || amount < 0.0 {
          return Err(UploadError::BadRequest("Invalid fares[].amount; must be a non-negative finite number".to_owned()));
        }
        if !key.route_id.is_empty() {
          referenced_route_ids.insert(key.route_id.clone());
        }
        if !key.from_stop_id.is_empty() {
          referenced_stop_ids.insert(key.from_stop_id.clone());
          referenced_stop_ids.insert(key.to_stop_id.clone());
        }
        let currency = rule.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(|| default_currency.clone());
        upserts.push(NormalizedFareUpsert { key, amount: round_currency(amount), currency });
      }
      None => {
        if payload.mode == UploadMode::Replace {
          return Err(UploadError::BadRequest("fares[].amount cannot be null in replace mode".to_owned()));
        }
        deletes.push(key);
      }
    }
  }

  Ok(NormalizedUpload { mode: payload.mode, clear_route_ids, rider_categories, fare_media, upserts, deletes, referenced_route_ids, referenced_stop_ids })
}

pub(super) async fn handle_put(req: &mut Request, env: &Env, url: &Url, provider: &str) -> Result<Response> {
  if let Some(auth_response) = auth::require_admin(req, env, AnonymousAccess::Deny, AuthErrorFormat::Json)? {
    return Ok(auth_response);
  }

  let db = match database::for_provider(env, provider, "fares") {
    Ok(db) => db,
    Err(_) => return crate::json_error(404, &format!("Provider '{provider}' not found or DB not bound")),
  };

  if !crate::data::schema::has_custom_fares(provider) {
    return crate::json_error(403, "Custom fare upload is not supported for this provider");
  }

  let max_bytes = crate::fares_max_bytes(env)?;
  let max_rows = crate::fares_max_rows(env)?;

  let (payload, _) = match crate::read_json_body::<CustomFaresUploadPayload>(req, max_bytes).await? {
    Ok(parsed) => parsed,
    Err(response) => return Ok(response),
  };

  let upload = match normalize_upload(payload, max_rows) {
    Ok(upload) => upload,
    Err(UploadError::BadRequest(msg)) => return crate::json_error(400, &msg),
    Err(UploadError::PayloadTooLarge(msg)) => return crate::json_error(413, &msg),
  };

  // Validate referenced routes and stops against live GTFS tables.
  if !upload.referenced_route_ids.is_empty() {
    let ids: Vec<&str> = upload.referenced_route_ids.iter().map(String::as_str).collect();
    let json_ids = serde_json::to_string(&ids)?;
    let stmt = db.prepare(EXISTING_ROUTES_SQL).bind_refs(&D1Type::Text(&json_ids))?;
    let res = db.all("existing_fare_routes", &stmt).await?;
    if !res.success() {
      return crate::json_error(503, "Route lookup is unavailable");
    }
    let existing: HashSet<String> = res.results::<RouteIdRow>()?.into_iter().map(|r| r.route_id).collect();
    let unknown: Vec<&str> = ids.into_iter().filter(|id| !existing.contains(*id)).collect();
    if !unknown.is_empty() {
      return crate::json_error(400, &format!("Unknown route_id: {}", unknown.join(", ")));
    }
  }
  if !upload.referenced_stop_ids.is_empty() {
    let ids: Vec<&str> = upload.referenced_stop_ids.iter().map(String::as_str).collect();
    let json_ids = serde_json::to_string(&ids)?;
    let stmt = db.prepare(EXISTING_STOPS_SQL).bind_refs(&D1Type::Text(&json_ids))?;
    let res = db.all("existing_fare_stops", &stmt).await?;
    if !res.success() {
      return crate::json_error(503, "Stop lookup is unavailable");
    }
    let existing: HashSet<String> = res.results::<StopIdRow>()?.into_iter().map(|r| r.stop_id).collect();
    let unknown: Vec<&str> = ids.into_iter().filter(|id| !existing.contains(*id)).collect();
    if !unknown.is_empty() {
      return crate::json_error(400, &format!("Unknown stop_id: {}", unknown.join(", ")));
    }
  }

  let mut statements: Vec<(&'static str, D1PreparedStatement)> = Vec::new();

  if upload.mode == UploadMode::Replace {
    statements.push(("clear_custom_fares", db.prepare("DELETE FROM custom_fares")));
    if !upload.rider_categories.is_empty() {
      statements.push(("clear_custom_rider_categories", db.prepare("DELETE FROM custom_rider_categories")));
    }
    if !upload.fare_media.is_empty() {
      statements.push(("clear_custom_fare_media", db.prepare("DELETE FROM custom_fare_media")));
    }
  } else if !upload.clear_route_ids.is_empty() {
    let clear_json = serde_json::to_string(&upload.clear_route_ids)?;
    statements.push(("clear_custom_fares_by_route", db.prepare("DELETE FROM custom_fares WHERE route_id IN (SELECT value FROM json_each(?1))").bind(&[JsValue::from_str(&clear_json)])?));
  }

  if !upload.rider_categories.is_empty() {
    let rows: Vec<_> = upload.rider_categories.iter().map(|cat| json!([&cat.id, &cat.name, cat.is_default])).collect();
    let payload_json = serde_json::to_string(&rows)?;
    statements.push((
      "upsert_custom_rider_categories",
      db.prepare(
        "INSERT OR REPLACE INTO custom_rider_categories (rider_category_id, rider_category_name, is_default_fare_category) \
         SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]'), json_extract(value, '$[2]') FROM json_each(?1)",
      )
      .bind(&[JsValue::from_str(&payload_json)])?,
    ));
  }

  if !upload.fare_media.is_empty() {
    let rows: Vec<_> = upload.fare_media.iter().map(|media| json!([&media.id, &media.name, media.media_type])).collect();
    let payload_json = serde_json::to_string(&rows)?;
    statements.push((
      "upsert_custom_fare_media",
      db.prepare(
        "INSERT OR REPLACE INTO custom_fare_media (fare_media_id, fare_media_name, fare_media_type) \
         SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]'), json_extract(value, '$[2]') FROM json_each(?1)",
      )
      .bind(&[JsValue::from_str(&payload_json)])?,
    ));
  }

  for chunk in upload.deletes.chunks(BATCH_CHUNK_ROWS) {
    let rows: Vec<_> = chunk.iter().map(|key| json!([&key.from_stop_id, &key.to_stop_id, &key.route_id, &key.rider_category_id, &key.fare_media_id])).collect();
    let payload_json = serde_json::to_string(&rows)?;
    statements.push((
      "delete_custom_fares",
      db.prepare(
        "DELETE FROM custom_fares WHERE (from_stop_id, to_stop_id, route_id, rider_category_id, fare_media_id) IN \
         (SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]'), json_extract(value, '$[2]'), json_extract(value, '$[3]'), json_extract(value, '$[4]') FROM json_each(?1))",
      )
      .bind(&[JsValue::from_str(&payload_json)])?,
    ));
  }

  for chunk in upload.upserts.chunks(BATCH_CHUNK_ROWS) {
    let rows: Vec<_> =
      chunk.iter().map(|row| json!([&row.key.from_stop_id, &row.key.to_stop_id, &row.key.route_id, &row.key.rider_category_id, &row.key.fare_media_id, row.amount, &row.currency])).collect();
    let payload_json = serde_json::to_string(&rows)?;
    statements.push((
      "upsert_custom_fares",
      db.prepare(
        "INSERT OR REPLACE INTO custom_fares (from_stop_id, to_stop_id, route_id, rider_category_id, fare_media_id, amount, currency, updated_at) \
         SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]'), json_extract(value, '$[2]'), json_extract(value, '$[3]'), json_extract(value, '$[4]'), json_extract(value, '$[5]'), json_extract(value, '$[6]'), CURRENT_TIMESTAMP \
         FROM json_each(?1)",
      )
      .bind(&[JsValue::from_str(&payload_json)])?,
    ));
  }

  if !statements.is_empty() {
    let results = db.batch(statements).await?;
    if results.iter().any(|result| !result.success()) {
      return crate::json_error(500, "Failed to save custom fares");
    }
  }

  let cache_control = crate::api_cache_control(env)?;
  super::bump_cache_epoch(url, provider, &cache_control).await;

  let mut response = Response::from_json(&CustomFaresUploadResponse {
    provider: provider.to_ascii_lowercase(),
    mode: upload.mode.as_str(),
    counts: UploadCounts {
      rider_categories_upserted: upload.rider_categories.len(),
      fare_media_upserted: upload.fare_media.len(),
      fares_upserted: upload.upserts.len(),
      fares_deleted: upload.deletes.len(),
      routes_cleared: upload.clear_route_ids.len(),
    },
  })?;
  response.headers_mut().set("Cache-Control", "no-store")?;
  Ok(response)
}
