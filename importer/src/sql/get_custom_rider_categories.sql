SELECT
  rider_category_id,
  rider_category_name,
  is_default_fare_category
FROM
  custom_rider_categories
ORDER BY
  rider_category_id ASC;
