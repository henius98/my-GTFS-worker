SELECT
  stop_id,
  route_id
FROM
  stops
WHERE
  stop_id IS NOT NULL
  AND TRIM(stop_id) <> ''
ORDER BY
  stop_id ASC;
