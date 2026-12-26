WITH ordered AS (
  SELECT
    t.route_id,
    t.direction_id,
    COALESCE(t.trip_headsign, '') AS direction_headsign,
    st.trip_id,
    st.stop_sequence,
    st.stop_id AS from_stop_id,
    st.departure_time,
    LEAD(st.stop_id) OVER (PARTITION BY t.route_id, t.service_id, st.trip_id ORDER BY st.stop_sequence) AS to_stop_id,
    LEAD(st.arrival_time) OVER (PARTITION BY t.route_id, t.service_id, st.trip_id ORDER BY st.stop_sequence) AS next_arrival_time,
    LEAD(st.departure_time) OVER (PARTITION BY t.route_id, t.service_id, st.trip_id ORDER BY st.stop_sequence) AS next_departure_time
  FROM stop_times AS st
  JOIN trips AS t ON t.trip_id = st.trip_id
),
ranked AS (
  SELECT
    route_id,
    direction_id,
    stop_sequence,
    from_stop_id,
    to_stop_id,
    direction_headsign,
    departure_time,
    next_arrival_time,
    next_departure_time,
    ROW_NUMBER() OVER (PARTITION BY route_id, direction_id, from_stop_id, to_stop_id ORDER BY stop_sequence, trip_id) AS rn
  FROM ordered
  WHERE to_stop_id IS NOT NULL
    AND to_stop_id <> from_stop_id
)
SELECT
  route_id,
  direction_id,
  stop_sequence,
  from_stop_id,
  to_stop_id,
  direction_headsign,
  departure_time AS sample_departure_time,
  next_arrival_time AS sample_arrival_time,
  next_departure_time AS sample_next_departure_time
FROM ranked
WHERE rn = 1
ORDER BY route_id, direction_id, stop_sequence, from_stop_id, to_stop_id
