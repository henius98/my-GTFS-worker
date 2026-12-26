use super::*;

#[test]
fn parse_params_handles_defaults_kind_day_date_and_filters() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let default_params = parse_params(&Url::parse("https://example.com/rapid-rail-kl/busyness")?, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(
    default_params,
    BusynessParams { kind: BusynessKind::Stations, day_scope: DayScope::All, stop_ids: Vec::new(), route_ids: Vec::new(), direction_id: None, level: None, sort: SegmentSort::BusyScore }
  );

  let date_params = parse_params(&Url::parse("https://example.com/rapid-rail-kl/busyness?date=2026-12-07&stop_id=KJ15,KG18A,KJ15&route_id=KGL,KJ&level=VERY_HIGH")?, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(
    date_params,
    BusynessParams {
      kind: BusynessKind::Stations,
      day_scope: DayScope::Mon,
      stop_ids: vec!["KG18A".to_owned(), "KJ15".to_owned()],
      route_ids: vec!["KGL".to_owned(), "KJ".to_owned()],
      direction_id: None,
      level: Some(BusyLevel::VeryHigh),
      sort: SegmentSort::BusyScore,
    }
  );

  let seg_params = parse_params(&Url::parse("https://example.com/rapid-rail-kl/busyness?kind=SEGMENTS&day=WEEKEND&route_id=KJ&direction_id=0&sort=sequence")?, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(
    seg_params,
    BusynessParams {
      kind: BusynessKind::Segments,
      day_scope: DayScope::Weekend,
      stop_ids: Vec::new(),
      route_ids: vec!["KJ".to_owned()],
      direction_id: Some(0),
      level: None,
      sort: SegmentSort::Sequence
    }
  );

  let all_params = parse_params(&Url::parse("https://example.com/rapid-rail-kl/busyness?kind=all&direction_id=1&sort=sequence")?, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(all_params.kind, BusynessKind::All);
  assert_eq!(all_params.direction_id, Some(1));
  assert_eq!(all_params.sort, SegmentSort::Sequence);
  Ok(())
}

#[test]
fn parse_params_rejects_invalid_and_conflicting_inputs() -> std::result::Result<(), Box<dyn std::error::Error>> {
  for bad_url in [
    "https://example.com/rapid-rail-kl/busyness?day=mon&date=2026-12-07",
    "https://example.com/rapid-rail-kl/busyness?day=monday",
    "https://example.com/rapid-rail-kl/busyness?date=2026-13-40",
    "https://example.com/rapid-rail-kl/busyness?level=extreme",
    "https://example.com/rapid-rail-kl/busyness?stop_id=",
    "https://example.com/rapid-rail-kl/busyness?route_id=A,B,C",
    "https://example.com/rapid-rail-kl/busyness?unknown=1",
    "https://example.com/rapid-rail-kl/busyness?day=mon&day=tue",
    "https://example.com/rapid-rail-kl/busyness?kind=trains",
    "https://example.com/rapid-rail-kl/busyness?kind=stations&kind=segments",
    "https://example.com/rapid-rail-kl/busyness?direction_id=0",
    "https://example.com/rapid-rail-kl/busyness?kind=stations&direction_id=1",
    "https://example.com/rapid-rail-kl/busyness?kind=segments&direction_id=2",
    "https://example.com/rapid-rail-kl/busyness?sort=sequence",
    "https://example.com/rapid-rail-kl/busyness?kind=stations&sort=sequence",
    "https://example.com/rapid-rail-kl/busyness?kind=segments&sort=unknown",
  ] {
    let err = parse_params(&Url::parse(bad_url)?, 2).err().ok_or("expected parse error")?;
    assert_eq!(err.0, 400, "expected 400 for {bad_url}");
  }
  Ok(())
}

#[test]
fn canonical_cache_key_normalizes_kind_date_sort_and_id_order() -> std::result::Result<(), Box<dyn std::error::Error>> {
  let url_a = Url::parse("https://example.com/RAPID-RAIL-KL/busyness?date=2026-12-07&stop_id=KJ15,KG18A&level=HIGH")?;
  let url_b = Url::parse("https://example.com/rapid-rail-kl/busyness?kind=stations&day=mon&stop_id=KG18A,KJ15&level=high")?;
  let params_a = parse_params(&url_a, 20).map_err(|(_, msg)| msg)?;
  let params_b = parse_params(&url_b, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(canonical_cache_key(&url_a, "RAPID-RAIL-KL", &params_a), canonical_cache_key(&url_b, "rapid-rail-kl", &params_b));
  assert_eq!(canonical_cache_key(&url_a, "RAPID-RAIL-KL", &params_a), "https://example.com/rapid-rail-kl/busyness?kind=stations&day=mon&stop_id=KG18A%2CKJ15&level=high");

  let seg_a = Url::parse("https://example.com/rapid-rail-kl/busyness?kind=segments&date=2026-12-07&direction_id=0&sort=sequence")?;
  let seg_b = Url::parse("https://example.com/rapid-rail-kl/busyness?kind=segments&day=mon&direction_id=0&sort=sequence")?;
  let seg_params_a = parse_params(&seg_a, 20).map_err(|(_, msg)| msg)?;
  let seg_params_b = parse_params(&seg_b, 20).map_err(|(_, msg)| msg)?;
  assert_eq!(canonical_cache_key(&seg_a, "rapid-rail-kl", &seg_params_a), canonical_cache_key(&seg_b, "rapid-rail-kl", &seg_params_b));
  assert_eq!(canonical_cache_key(&seg_a, "rapid-rail-kl", &seg_params_a), "https://example.com/rapid-rail-kl/busyness?kind=segments&day=mon&direction_id=0&sort=sequence");
  Ok(())
}
