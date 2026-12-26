use super::*;

#[test]
fn canonical_cache_key_strips_query_and_lowercases_provider() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let url = Url::parse("https://example.com/RAPID-RAIL-KL/route-adjustments?ignored=1")?;
  assert_eq!(canonical_cache_key(&url, "RAPID-RAIL-KL"), "https://example.com/rapid-rail-kl/route-adjustments");
  Ok(())
}

#[test]
fn normalize_updates_validates_bounds_keys_and_duplicates() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let valid: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{" KJ ":60,"AG":-30,"MR":0,"PYL":3600,"KGL":-3600}}"#)?;
  assert_eq!(normalize_updates(valid), Ok(BTreeMap::from([("AG".to_owned(), -30), ("KGL".to_owned(), -3600), ("KJ".to_owned(), 60), ("MR".to_owned(), 0), ("PYL".to_owned(), 3600)])));

  let empty: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{}}"#)?;
  assert!(normalize_updates(empty).is_err());

  let blank_key: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{"   ":10}}"#)?;
  assert!(normalize_updates(blank_key).is_err());

  let long_key = "x".repeat(crate::MAX_IDENTIFIER_BYTES + 1);
  let oversized_key = UpdateAdjustmentsPayload { adjustments: BTreeMap::from([(long_key, 10)]) };
  assert!(normalize_updates(oversized_key).is_err());

  let duplicate_trimmed: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{"KJ":10," KJ ":20}}"#)?;
  assert_eq!(normalize_updates(duplicate_trimmed), Err("Duplicate route_id 'KJ'".to_owned()));

  let too_high: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{"KJ":3601}}"#)?;
  assert!(normalize_updates(too_high).is_err());

  let too_low: UpdateAdjustmentsPayload = serde_json::from_str(r#"{"adjustments":{"KJ":-3601}}"#)?;
  assert!(normalize_updates(too_low).is_err());

  assert!(serde_json::from_str::<UpdateAdjustmentsPayload>(r#"{"adjustments":{"KJ":10},"extra":true}"#).is_err());
  assert!(serde_json::from_str::<UpdateAdjustmentsPayload>(r#"{"adjustments":{"KJ":10.5}}"#).is_err());
  Ok(())
}
