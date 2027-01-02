use serde::Deserialize;
use worker::Result;
use worker::wasm_bindgen::JsValue;

use crate::database::ProviderDb;

use super::{FareItem, FareMedia, FareRiderCategory, FaresParams, round_currency};

const DEFAULT_CURRENCY: &str = "MYR";
const GTFS_V2_SELECT_COLUMNS: &str = "SELECT\n\
         sa_from.stop_id AS from_stop_id,\n\
         sa_to.stop_id AS to_stop_id,\n\
         r.route_id AS route_id,\n\
         fp.amount,\n\
         fp.currency,\n\
         fp.rider_category_id,\n\
         rc.rider_category_name,\n\
         rc.is_default_fare_category,\n\
         fp.fare_media_id,\n\
         fm.fare_media_name,\n\
         fm.fare_media_type\n";
const ROUTE_ID_PREFIX_JOIN_COND: &str = "r.route_id = CASE WHEN instr(fp.fare_product_id, '_') > 1 THEN substr(fp.fare_product_id, 1, instr(fp.fare_product_id, '_') - 1) ELSE NULL END";
const GTFS_V2_TAXONOMY_JOINS: &str = "       LEFT JOIN rider_categories rc ON rc.rider_category_id = fp.rider_category_id\n\
       LEFT JOIN fare_media fm ON fm.fare_media_id = fp.fare_media_id\n";

#[derive(Deserialize)]
struct GtfsV2FareRow {
  from_stop_id: String,
  to_stop_id: String,
  route_id: Option<String>,
  amount: Option<f64>,
  currency: Option<String>,
  rider_category_id: Option<String>,
  rider_category_name: Option<String>,
  is_default_fare_category: Option<i64>,
  fare_media_id: Option<String>,
  fare_media_name: Option<String>,
  fare_media_type: Option<i64>,
}

pub(crate) fn build_query(params: &FaresParams, max_rows: usize) -> std::result::Result<(String, Vec<String>), serde_json::Error> {
  let has_from = !params.from_stop_ids.is_empty();
  let has_to = !params.to_stop_ids.is_empty();
  let has_routes = !params.route_ids.is_empty();
  let mut binds: Vec<String> = Vec::new();
  let mut where_clauses: Vec<String> = Vec::new();

  let mut push_json = |items: &[String]| -> std::result::Result<usize, serde_json::Error> {
    binds.push(serde_json::to_string(items)?);
    Ok(binds.len())
  };

  let mut sql = String::new();
  if has_from && has_to {
    let from_idx = push_json(&params.from_stop_ids)?;
    let to_idx = push_json(&params.to_stop_ids)?;
    sql.push_str(&format!(
      "{GTFS_V2_SELECT_COLUMNS}\
       FROM stop_areas sa_from\n\
       CROSS JOIN stop_areas sa_to\n\
       CROSS JOIN fare_leg_rules flr\n\
         ON flr.from_area_id = sa_from.area_id\n\
        AND flr.to_area_id = sa_to.area_id\n\
       JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id\n\
       LEFT JOIN routes r ON {ROUTE_ID_PREFIX_JOIN_COND}\n\
       {GTFS_V2_TAXONOMY_JOINS}"
    ));
    where_clauses.push(format!("sa_from.stop_id IN (SELECT value FROM json_each(?{from_idx}))"));
    where_clauses.push(format!("sa_to.stop_id IN (SELECT value FROM json_each(?{to_idx}))"));
  } else if has_from {
    let from_idx = push_json(&params.from_stop_ids)?;
    sql.push_str(&format!(
      "{GTFS_V2_SELECT_COLUMNS}\
       FROM stop_areas sa_from\n\
       CROSS JOIN fare_leg_rules flr ON flr.from_area_id = sa_from.area_id\n\
       JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id\n\
       JOIN stop_areas sa_to ON sa_to.area_id = flr.to_area_id\n\
       LEFT JOIN routes r ON {ROUTE_ID_PREFIX_JOIN_COND}\n\
       {GTFS_V2_TAXONOMY_JOINS}"
    ));
    where_clauses.push(format!("sa_from.stop_id IN (SELECT value FROM json_each(?{from_idx}))"));
  } else if has_to {
    let to_idx = push_json(&params.to_stop_ids)?;
    sql.push_str(&format!(
      "{GTFS_V2_SELECT_COLUMNS}\
       FROM stop_areas sa_to\n\
       CROSS JOIN stop_areas sa_from\n\
       CROSS JOIN fare_leg_rules flr\n\
         ON flr.from_area_id = sa_from.area_id\n\
        AND flr.to_area_id = sa_to.area_id\n\
       JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id\n\
       LEFT JOIN routes r ON {ROUTE_ID_PREFIX_JOIN_COND}\n\
       {GTFS_V2_TAXONOMY_JOINS}"
    ));
    where_clauses.push(format!("sa_to.stop_id IN (SELECT value FROM json_each(?{to_idx}))"));
  } else {
    let route_idx = push_json(&params.route_ids)?;
    sql.push_str(&format!(
      "WITH route_areas AS (\n\
         SELECT DISTINCT sa.area_id, sa.stop_id\n\
         FROM trips t\n\
         JOIN stop_times st ON st.trip_id = t.trip_id\n\
         JOIN stop_areas sa ON sa.stop_id = st.stop_id\n\
         WHERE t.route_id IN (SELECT value FROM json_each(?{route_idx}))\n\
       )\n\
       {GTFS_V2_SELECT_COLUMNS}\
       FROM route_areas sa_from\n\
       CROSS JOIN fare_leg_rules flr ON flr.from_area_id = sa_from.area_id\n\
       JOIN fare_products fp ON fp.fare_product_id = flr.fare_product_id\n\
       JOIN stop_areas sa_to ON sa_to.area_id = flr.to_area_id\n\
       JOIN routes r ON {ROUTE_ID_PREFIX_JOIN_COND}\n\
       {GTFS_V2_TAXONOMY_JOINS}"
    ));
    where_clauses.push(format!("r.route_id IN (SELECT value FROM json_each(?{route_idx}))"));
  }

  if has_routes && (has_from || has_to) {
    let route_idx = push_json(&params.route_ids)?;
    where_clauses.push(format!("r.route_id IN (SELECT value FROM json_each(?{route_idx}))"));
  }
  if !params.rider_categories.is_empty() {
    let cat_idx = push_json(&params.rider_categories)?;
    where_clauses.push(format!("LOWER(fp.rider_category_id) IN (SELECT value FROM json_each(?{cat_idx}))"));
  }
  if !params.fare_media.is_empty() {
    let media_idx = push_json(&params.fare_media)?;
    where_clauses.push(format!("LOWER(fp.fare_media_id) IN (SELECT value FROM json_each(?{media_idx}))"));
  }

  if !where_clauses.is_empty() {
    sql.push_str("WHERE ");
    sql.push_str(&where_clauses.join("\n  AND "));
    sql.push('\n');
  }
  sql.push_str(&format!("ORDER BY r.route_id ASC, sa_from.stop_id ASC, sa_to.stop_id ASC, fp.rider_category_id ASC, fp.fare_media_id ASC, fp.fare_product_id ASC\nLIMIT {max_rows}"));

  Ok((sql, binds))
}

pub(super) async fn query(db: &ProviderDb, params: &FaresParams, max_rows: usize) -> Result<Option<Vec<FareItem>>> {
  let (sql, bind_strings) = build_query(params, max_rows)?;
  let binds: Vec<JsValue> = bind_strings.iter().map(|s| JsValue::from_str(s)).collect();
  let stmt = db.prepare(&sql).bind(&binds)?;
  let result = db.all("gtfs_v2_fares", &stmt).await?;
  if !result.success() {
    return Ok(None);
  }
  let rows = result.results::<GtfsV2FareRow>()?;
  let mut items = Vec::with_capacity(rows.len());
  for row in rows {
    let Some(amount) = row.amount.filter(|v| v.is_finite() && *v >= 0.0) else {
      continue;
    };
    let currency = row.currency.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_CURRENCY).to_owned();
    let rider_category = row.rider_category_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|id| FareRiderCategory {
      id: id.to_owned(),
      name: row.rider_category_name.clone(),
      is_default: row.is_default_fare_category.is_some_and(|v| v != 0),
    });
    let fare_media =
      row.fare_media_id.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(|id| FareMedia { id: id.to_owned(), name: row.fare_media_name.clone(), media_type: row.fare_media_type });
    items.push(FareItem {
      operator_id: None,
      route_id: row.route_id,
      from_stop_id: Some(row.from_stop_id),
      to_stop_id: Some(row.to_stop_id),
      amount: round_currency(amount),
      currency,
      rider_category,
      fare_media,
      bus_type: None,
    });
  }
  Ok(Some(items))
}
