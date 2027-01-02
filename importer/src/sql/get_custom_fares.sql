SELECT
  from_stop_id,
  to_stop_id,
  route_id,
  rider_category_id,
  fare_media_id,
  amount,
  currency,
  updated_at
FROM
  custom_fares
ORDER BY
  from_stop_id ASC,
  to_stop_id ASC,
  route_id ASC,
  rider_category_id ASC,
  fare_media_id ASC;
