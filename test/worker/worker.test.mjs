import assert from "node:assert/strict";
import { after, afterEach, before, beforeEach, test } from "node:test";
import { createTestHarness } from "wrangler";

const server = createTestHarness({
  workers: [{ configPath: "./test/worker/wrangler.jsonc" }]
});
const worker = server.getWorker("my-gtfs-worker-test");

before(async () => {
  await server.listen();
});

beforeEach(async () => {
  await worker.applyD1Migrations("DB_KTMB");
  const { DB_KTMB: db } = await worker.getEnv();
  await db.batch([
    db
      .prepare("INSERT INTO agency (agency_id, agency_timezone) VALUES (?, ?)")
      .bind("A", "Asia/Kuala_Lumpur"),
    db
      .prepare("INSERT INTO routes (route_id, agency_id) VALUES (?, ?)")
      .bind("R", "A"),
    db
      .prepare("INSERT INTO stops (stop_id, stop_name) VALUES (?, ?)")
      .bind("S", "Test stop"),
    db
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES (?, ?, ?, ?)"
      )
      .bind("early", "R", "daily", 0),
    db
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES (?, ?, ?, ?)"
      )
      .bind("late", "R", "daily", 1),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("early", "S", 1, "08:09:00", "08:10:00"),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("late", "S", 1, "08:19:00", "08:20:00"),
    db
      .prepare(
        "INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("daily", 1, 1, 1, 1, 1, 1, 1, 20260924, 20260925)
  ]);
});

afterEach(async () => {
  await server.reset();
});

after(async () => {
  await server.close();
});

async function seedRapidBusKl() {
  await worker.applyD1Migrations("DB_RAPID_BUS_KL");
  const { DB_RAPID_BUS_KL: db } = await worker.getEnv();
  await db.batch([
    db
      .prepare("INSERT INTO agency (agency_id, agency_timezone) VALUES (?, ?)")
      .bind("RKL", "Asia/Kuala_Lumpur"),
    db
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_long_name, route_color) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("U1", "RKL", "U1", "Test Line", "E51B24"),
    db
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S1", "First Stop", 3.1, 101.6),
    db
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S2", "Second Stop", 3.2, 101.7),
    db
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH1", 3.1, 101.6, 1),
    db
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH1", 3.2, 101.7, 2),
    db
      .prepare(
        "INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("daily", 1, 1, 1, 1, 1, 1, 1, 20260924, 20260925),
    db
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
      )
      .bind("freq-headway", "U1", "daily", null, "Headway", 0),
    db
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
      )
      .bind("freq-exact", "U1", "daily", "SH1", "Exact", 1),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-headway", "S1", 1, "06:00:00", "06:00:00"),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-headway", "S2", 2, "06:05:00", "06:05:00"),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-exact", "S1", 1, "06:00:00", "06:00:00"),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-exact", "S2", 2, "06:03:00", "06:03:00"),
    db
      .prepare(
        "INSERT INTO frequencies (trip_id, start_time, end_time, headway_secs, exact_times) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-headway", "08:00:00", "08:30:00", 600, 0),
    db
      .prepare(
        "INSERT INTO frequencies (trip_id, start_time, end_time, headway_secs, exact_times) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("freq-exact", "08:00:00", "08:30:00", 600, 1)
  ]);
}

async function seedKtmbProgress(rows) {
  const { DB_KTMB: db } = await worker.getEnv();
  await db.batch(
    rows.map(([file, crc, line, byte, status]) =>
      db
        .prepare(
          "INSERT INTO \"0_import_progress\" (FileName, CRC, LastProcessedLine, LastProcessedByte, Status) VALUES (?, ?, ?, ?, ?)"
        )
        .bind(file, crc, line, byte, status)
    )
  );
}

test("serves status rows and validates method and provider", async () => {
  const method = await worker.fetch("/ktmb/status", { method: "POST" });
  assert.equal(method.status, 405);
  assert.equal(method.headers.get("Allow"), "GET");
  assert.equal((await worker.fetch("/unknown/status")).status, 404);

  await seedKtmbProgress([
    ["stops.txt", "crc1", 10, 200, 0],
    ["trips.txt", "crc2", 5, 100, 1]
  ]);

  const response = await worker.fetch("/KTMB/status/?unused=1");
  assert.equal(response.status, 200);
  assert.equal(response.headers.get("Cache-Control"), "public, max-age=60");
  const rows = (await response.json()).sort((a, b) =>
    a.FileName.localeCompare(b.FileName)
  );
  assert.equal(rows.length, 2);
  assert.equal(rows[0].FileName, "stops.txt");
  assert.equal(rows[0].CRC, "crc1");
  assert.equal(rows[0].LastProcessedLine, 10);
  assert.equal(rows[0].LastProcessedByte, 200);
  assert.equal(rows[0].Status, 0);
});

test("queries seeded /data endpoint deterministically", async () => {
  await seedKtmbProgress([
    ["stops.txt", "abc123", 12, 240, 0],
    ["trips.txt", "def456", 5, 100, 1]
  ]);

  const exact = await worker.fetch(
    "/ktmb/data/0_import_progress?filter=1@Status"
  );
  assert.equal(exact.status, 200);
  assert.deepEqual(
    (await exact.json()).data.map((row) => row.FileName),
    ["trips.txt"]
  );

  const icontains = await worker.fetch(
    "/ktmb/data/0_import_progress?icontains=OPS.T@FileName"
  );
  assert.equal(icontains.status, 200);
  assert.deepEqual(
    (await icontains.json()).data.map((row) => row.FileName),
    ["stops.txt"]
  );

  const contains = await worker.fetch(
    "/ktmb/data/0_import_progress?contains=trips@FileName"
  );
  assert.equal(contains.status, 200);
  assert.deepEqual(
    (await contains.json()).data.map((row) => row.FileName),
    ["trips.txt"]
  );

  const ranged = await worker.fetch(
    "/ktmb/data/0_import_progress?range=LastProcessedLine[10:20]&sort=-Status"
  );
  assert.equal(ranged.status, 200);
  assert.deepEqual(
    (await ranged.json()).data.map((row) => row.FileName),
    ["stops.txt"]
  );

  const projected = await worker.fetch(
    "/ktmb/data/0_import_progress?include=CRC,Status"
  );
  assert.equal(projected.status, 200);
  const projectedRows = (await projected.json()).data;
  assert.equal(projectedRows.length, 2);
  assert.equal("FileName" in projectedRows[0], false);
  assert.equal(typeof projectedRows[0].CRC, "string");

  // Unknown query parameter returns 400.
  const unknownParam = await worker.fetch("/ktmb/data/0_import_progress?filters=1@Status");
  assert.equal(unknownParam.status, 400);

  // icontains > 48 bytes succeeds without hitting D1's 50-byte LIKE pattern limit.
  const longIcontains = await worker.fetch(
    `/ktmb/data/0_import_progress?icontains=${"a".repeat(60)}@FileName`
  );
  assert.equal(longIcontains.status, 200);
  assert.deepEqual((await longIcontains.json()).data, []);

  // > 98 filter bounds returns 400 instead of hitting D1's 100-parameter limit.
  const tooManyFilters = Array.from({ length: 99 }, (_, i) => `v${i}@FileName`).join(",");
  const tooManyRes = await worker.fetch(`/ktmb/data/0_import_progress?filter=${tooManyFilters}`);
  assert.equal(tooManyRes.status, 400);
});

test("returns map GeoJSON from stop_sequence fallback and shapes", async () => {
  assert.equal(
    (await worker.fetch("/ktmb/map?route_id=R", { method: "POST" })).status,
    405
  );
  assert.equal((await worker.fetch("/ktmb/map?route_id=")).status, 400);
  const missingRouteRes = await worker.fetch("/ktmb/map?route_id=missing");
  assert.equal(missingRouteRes.status, 404);
  assert.deepEqual(await missingRouteRes.json(), { error: "Not found route_id" });

  const { DB_KTMB: db } = await worker.getEnv();
  await db.batch([
    db
      .prepare(
        "UPDATE routes SET route_short_name = ?, route_color = ? WHERE route_id = ?"
      )
      .bind("KTM1", "112233", "R"),
    db
      .prepare(
        "UPDATE stops SET stop_lat = ?, stop_lon = ? WHERE stop_id = ?"
      )
      .bind(3.139, 101.686, "S"),
    db
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S2", "Second", 3.149, 101.696),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("early", "S2", 2, "08:14:00", "08:15:00")
  ]);

  const ktmbMap = await worker.fetch("/ktmb/map?route_id=R");
  assert.equal(ktmbMap.status, 200);
  assert.equal(ktmbMap.headers.get("Cache-Control"), "public, max-age=75600, immutable");
  const ktmbBody = await ktmbMap.json();
  assert.equal(ktmbBody.type, "FeatureCollection");
  const fallbackRoute = ktmbBody.features.find(
    (feature) => feature.properties.kind === "route"
  );
  assert.equal(fallbackRoute.properties.geometry_source, "stop_sequence");
  assert.equal(fallbackRoute.geometry.type, "MultiLineString");
  assert.deepEqual(fallbackRoute.geometry.coordinates, [
    [
      [101.686, 3.139],
      [101.696, 3.149]
    ]
  ]);
  const ktmbStops = ktmbBody.features.filter(
    (feature) => feature.properties.kind === "stop"
  );
  assert.deepEqual(
    ktmbStops.map((feature) => ({
      stop_id: feature.properties.stop_id,
      arrival_times: feature.properties.arrival_times,
      departure_times: feature.properties.departure_times
    })),
    [
      {
        stop_id: "S",
        arrival_times: "08:09:00, 08:19:00",
        departure_times: "08:10:00, 08:20:00"
      },
      {
        stop_id: "S2",
        arrival_times: "08:14:00",
        departure_times: "08:15:00"
      }
    ]
  );

  const ktmbAllMap = await worker.fetch("/ktmb/map");
  assert.equal(ktmbAllMap.status, 200);
  const ktmbAllBody = await ktmbAllMap.json();
  assert.equal(ktmbAllBody.type, "FeatureCollection");
  assert.ok(
    ktmbAllBody.features.some(
      (feature) =>
        feature.properties.kind === "route" &&
        feature.properties.route_id === "R" &&
        feature.properties.geometry_source === "stop_sequence"
    )
  );
  assert.deepEqual(
    ktmbAllBody.features
      .filter((feature) => feature.properties.kind === "stop")
      .map((feature) => ({
        stop_id: feature.properties.stop_id,
        arrival_times: feature.properties.arrival_times,
        departure_times: feature.properties.departure_times
      })),
    [
      {
        stop_id: "S",
        arrival_times: "08:09:00, 08:19:00",
        departure_times: "08:10:00, 08:20:00"
      },
      {
        stop_id: "S2",
        arrival_times: "08:14:00",
        departure_times: "08:15:00"
      }
    ]
  );

  await seedRapidBusKl();
  const shapeMap = await worker.fetch("/rapid-bus-kl/map?route_id=U1");
  assert.equal(shapeMap.status, 200);
  const shapeBody = await shapeMap.json();
  const shapeRoute = shapeBody.features.find(
    (feature) => feature.properties.kind === "route"
  );
  assert.equal(shapeRoute.properties.geometry_source, "shape");
  assert.equal("trip_ids" in shapeRoute.properties, false);
  assert.deepEqual(shapeRoute.geometry.coordinates, [
    [101.6, 3.1],
    [101.7, 3.2]
  ]);
  for (const stop of shapeBody.features.filter(
    (feature) => feature.properties.kind === "stop"
  )) {
    assert.equal("departure_times" in stop.properties, false);
  }

  // Add a second active trip sharing SH1 on U1 to verify unfiltered /map aggregates trip_ids without duplicating geometry.
  const { DB_RAPID_BUS_KL: busDb } = await worker.getEnv();
  await busDb
    .prepare(
      "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
    )
    .bind("freq-exact-2", "U1", "daily", "SH1", "Exact 2", 1)
    .run();

  const shapeAllMap = await worker.fetch("/rapid-bus-kl/map");
  assert.equal(shapeAllMap.status, 200);
  const shapeAllBody = await shapeAllMap.json();
  assert.equal(shapeAllBody.type, "FeatureCollection");
  const shapeAllRoutes = shapeAllBody.features.filter(
    (feature) => feature.properties.kind === "route"
  );
  assert.equal(shapeAllRoutes.length, 1);
  assert.equal(shapeAllRoutes[0].properties.route_id, "U1");
  assert.equal(shapeAllRoutes[0].properties.shape_id, "SH1");
  assert.equal(shapeAllRoutes[0].properties.geometry_source, "shape");
  assert.deepEqual(shapeAllRoutes[0].properties.trip_ids, [
    "freq-exact",
    "freq-exact-2"
  ]);
  assert.deepEqual(shapeAllRoutes[0].geometry.coordinates, [
    [101.6, 3.1],
    [101.7, 3.2]
  ]);
  for (const stop of shapeAllBody.features.filter(
    (feature) => feature.properties.kind === "stop"
  )) {
    assert.equal("departure_times" in stop.properties, false);
  }

  // Shaped provider with map_departure_times = true (rapid-rail-kl) returns departure_times on filtered and unfiltered /map.
  await worker.applyD1Migrations("DB_RAPID_RAIL_KL");
  const { DB_RAPID_RAIL_KL: railDb } = await worker.getEnv();
  await railDb.batch([
    railDb
      .prepare("INSERT INTO agency (agency_id, agency_timezone) VALUES (?, ?)")
      .bind("RRKL", "Asia/Kuala_Lumpur"),
    railDb
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_long_name, route_color) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("AGL", "RRKL", "AGL", "Ampang Line", "E57200"),
    railDb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("AG18", "Ampang", 3.15, 101.76),
    railDb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("AG17", "Cahaya", 3.14, 101.75),
    railDb
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH_AGL", 3.15, 101.76, 1),
    railDb
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH_AGL", 3.14, 101.75, 2),
    railDb
      .prepare(
        "INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("daily", 1, 1, 1, 1, 1, 1, 1, 20260924, 20260925),
    railDb
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, direction_id) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("AGL_0", "AGL", "daily", "SH_AGL", 0),
    railDb
      .prepare(
        "INSERT INTO stop_times (route_id, direction_id, trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("AGL", 0, "AGL_0", "AG18", 1, "6:00:00", "6:00:18"),
    railDb
      .prepare(
        "INSERT INTO stop_times (route_id, direction_id, trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("AGL", 0, "AGL_0", "AG17", 2, "6:02:03", "6:02:21")
  ]);

  for (const path of ["/rapid-rail-kl/map?route_id=AGL", "/rapid-rail-kl/map"]) {
    const railRes = await worker.fetch(path);
    assert.equal(railRes.status, 200, path);
    const railBody = await railRes.json();
    assert.deepEqual(
      railBody.features
        .filter((feature) => feature.properties.kind === "stop")
        .map((feature) => ({
          stop_id: feature.properties.stop_id,
          arrival_times: feature.properties.arrival_times,
          departure_times: feature.properties.departure_times
        })),
      [
        {
          stop_id: "AG17",
          arrival_times: "6:02:03",
          departure_times: "6:02:21"
        },
        {
          stop_id: "AG18",
          arrival_times: "6:00:00",
          departure_times: "6:00:18"
        }
      ],
      path
    );
  }
});

test("filters map GeoJSON shapes, fallback segments, and stops by date including calendar_dates exceptions", async () => {
  for (const invalid of [
    "/ktmb/map?date=monday",
    "/ktmb/map?date=2026-02-29",
    "/ktmb/map?date=",
    "/ktmb/map?date=2026-09-24&date=2026-09-25"
  ]) {
    const response = await worker.fetch(invalid);
    assert.equal(response.status, 400, invalid);
    assert.equal(typeof (await response.json()).error, "string", invalid);
  }
  assert.equal((await worker.fetch("/ktmb/map/monday")).status, 404);

  // Provider without calendar_dates (rapid-bus-kl): weekday + [start_date, end_date].
  await seedRapidBusKl();
  const { DB_RAPID_BUS_KL: db } = await worker.getEnv();
  await db.batch([
    db
      .prepare(
        "UPDATE calendar SET saturday = 0, sunday = 0, start_date = 20260921, end_date = 20260927 WHERE service_id = ?"
      )
      .bind("daily"),
    db
      .prepare(
        "INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("sunday_only", 0, 0, 0, 0, 0, 0, 1, 20260921, 20260927),
    db
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S3", "Sunday Stop", 3.3, 101.8),
    db
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH_SUN", 3.1, 101.6, 1),
    db
      .prepare(
        "INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)"
      )
      .bind("SH_SUN", 3.3, 101.8, 2),
    db
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
      )
      .bind("sun-trip", "U1", "sunday_only", "SH_SUN", "Sunday", 0),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("sun-trip", "S1", 1, "09:00:00", "09:00:00"),
    db
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("sun-trip", "S3", 2, "09:10:00", "09:10:00")
  ]);

  // 2026-09-21 is Monday.
  const monRes = await worker.fetch("/rapid-bus-kl/map?route_id=U1&date=2026-09-21");
  assert.equal(monRes.status, 200);
  const monBody = await monRes.json();
  assert.deepEqual(
    monBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => f.properties.shape_id),
    ["SH1"]
  );
  assert.deepEqual(
    monBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => f.properties.stop_id),
    ["S1", "S2"]
  );

  // 20260927 is Sunday (YYYYMMDD format).
  const sunRes = await worker.fetch("/rapid-bus-kl/map?date=20260927");
  assert.equal(sunRes.status, 200);
  const sunBody = await sunRes.json();
  assert.deepEqual(
    sunBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        shape_id: f.properties.shape_id,
        trip_ids: f.properties.trip_ids
      })),
    [{ shape_id: "SH_SUN", trip_ids: ["sun-trip"] }]
  );
  assert.deepEqual(
    sunBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => f.properties.stop_id),
    ["S1", "S3"]
  );

  // 2026-09-26 is Saturday (inactive) and 2026-09-28 is outside calendar range.
  for (const emptyDate of ["2026-09-26", "2026-09-28"]) {
    const emptyRes = await worker.fetch(
      `/rapid-bus-kl/map?route_id=U1&date=${emptyDate}`
    );
    assert.equal(emptyRes.status, 404, emptyDate);
    assert.deepEqual(
      await emptyRes.json(),
      { error: "Route does not operate on the requested date" },
      emptyDate
    );
  }
  const multiInactiveRes = await worker.fetch(
    "/rapid-bus-kl/map?route_id=U1,missing&date=2026-09-26"
  );
  assert.equal(multiInactiveRes.status, 404);
  assert.deepEqual(await multiInactiveRes.json(), {
    error: "Route does not operate on the requested date"
  });

  // Provider with calendar_dates (ktmb): exception_type 2 removes base service, exception_type 1 adds holiday service.
  const { DB_KTMB: ktmb } = await worker.getEnv();
  await ktmb.batch([
    ktmb
      .prepare("UPDATE stops SET stop_lat = ?, stop_lon = ? WHERE stop_id = ?")
      .bind(3.139, 101.686, "S"),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S2", "Second", 3.149, 101.696),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S3", "Holiday", 3.159, 101.706),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("early", "S2", 2, "08:14:00", "08:15:00"),
    ktmb
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES (?, ?, ?, ?)"
      )
      .bind("hol-trip", "R", "holiday_only", 0),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("hol-trip", "S", 1, "09:00:00", "09:00:00"),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("hol-trip", "S3", 2, "09:10:00", "09:10:00"),
    ktmb
      .prepare(
        "INSERT INTO calendar_dates (service_id, date, exception_type) VALUES (?, ?, ?)"
      )
      .bind("daily", 20260924, 2),
    ktmb
      .prepare(
        "INSERT INTO calendar_dates (service_id, date, exception_type) VALUES (?, ?, ?)"
      )
      .bind("holiday_only", 20260924, 1)
  ]);

  // Omitting both params defaults date to today (WORKER_TEST_NOW = 2026-09-24) and returns all active routes.
  const ktmbDefault = await worker.fetch("/ktmb/map");
  assert.equal(ktmbDefault.status, 200);
  const ktmbDefaultBody = await ktmbDefault.json();
  assert.deepEqual(
    ktmbDefaultBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        route_id: f.properties.route_id,
        type: f.geometry.type,
        coordinates: f.geometry.coordinates
      })),
    [
      {
        route_id: "R",
        type: "MultiLineString",
        coordinates: [
          [
            [101.686, 3.139],
            [101.706, 3.159]
          ]
        ]
      }
    ]
  );
  assert.deepEqual(
    ktmbDefaultBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => f.properties.stop_id),
    ["S", "S3"]
  );

  // 2026-09-24: daily removed (exception_type = 2), holiday_only added (exception_type = 1).
  const ktmbHoliday = await worker.fetch("/ktmb/map?route_id=R&date=2026-09-24");
  assert.equal(ktmbHoliday.status, 200);
  const ktmbHolidayBody = await ktmbHoliday.json();
  assert.deepEqual(
    ktmbHolidayBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        route_id: f.properties.route_id,
        type: f.geometry.type,
        coordinates: f.geometry.coordinates
      })),
    [
      {
        route_id: "R",
        type: "MultiLineString",
        coordinates: [
          [
            [101.686, 3.139],
            [101.706, 3.159]
          ]
        ]
      }
    ]
  );
  assert.deepEqual(
    ktmbHolidayBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => f.properties.stop_id),
    ["S", "S3"]
  );

  // 2026-09-25: normal daily service applies, holiday_only inactive.
  const ktmbNormal = await worker.fetch("/ktmb/map?route_id=R&date=20260925");
  assert.equal(ktmbNormal.status, 200);
  const ktmbNormalBody = await ktmbNormal.json();
  assert.deepEqual(
    ktmbNormalBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        route_id: f.properties.route_id,
        type: f.geometry.type,
        coordinates: f.geometry.coordinates
      })),
    [
      {
        route_id: "R",
        type: "MultiLineString",
        coordinates: [
          [
            [101.686, 3.139],
            [101.696, 3.149]
          ]
        ]
      }
    ]
  );
  assert.deepEqual(
    ktmbNormalBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => f.properties.stop_id),
    ["S", "S2"]
  );
});

test("supports comma-separated multi-route /map queries across shapes, fallback segments, and partial matches", async () => {
  for (const invalid of [
    "/ktmb/map?route_id=R,",
    "/ktmb/map?route_id=,R",
    "/ktmb/map?route_id=R,,R2",
    "/ktmb/map?route_id=R&route_id=R2"
  ]) {
    assert.equal((await worker.fetch(invalid)).status, 400, invalid);
  }
  assert.equal(
    (await worker.fetch("/ktmb/map?route_id=missing1,missing2")).status,
    404
  );

  // Stop-sequence provider (ktmb): two active routes sharing stop S2 keep separate route features and per-route stop times.
  const { DB_KTMB: ktmb } = await worker.getEnv();
  await ktmb.batch([
    ktmb
      .prepare(
        "UPDATE stops SET stop_lat = ?, stop_lon = ? WHERE stop_id = ?"
      )
      .bind(3.139, 101.686, "S"),
    ktmb
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_color) VALUES (?, ?, ?, ?)"
      )
      .bind("R2", "A", "KTM2", "445566"),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S2", "Second", 3.149, 101.696),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S3", "Third", 3.159, 101.706),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("early", "S2", 2, "08:14:00", "08:15:00"),
    ktmb
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES (?, ?, ?, ?)"
      )
      .bind("r2-trip", "R2", "daily", 0),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("r2-trip", "S2", 1, "10:00:00", "10:00:00"),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("r2-trip", "S3", 2, "10:10:00", "10:10:00")
  ]);

  const ktmbMulti = await worker.fetch("/ktmb/map?route_id=R2,R,missing,R");
  assert.equal(ktmbMulti.status, 200);
  const ktmbMultiBody = await ktmbMulti.json();
  assert.deepEqual(
    ktmbMultiBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        route_id: f.properties.route_id,
        geometry_source: f.properties.geometry_source,
        coordinates: f.geometry.coordinates
      })),
    [
      {
        route_id: "R",
        geometry_source: "stop_sequence",
        coordinates: [
          [
            [101.686, 3.139],
            [101.696, 3.149]
          ]
        ]
      },
      {
        route_id: "R2",
        geometry_source: "stop_sequence",
        coordinates: [
          [
            [101.696, 3.149],
            [101.706, 3.159]
          ]
        ]
      }
    ]
  );
  assert.deepEqual(
    ktmbMultiBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => ({
        route_id: f.properties.route_id,
        stop_id: f.properties.stop_id,
        arrival_times: f.properties.arrival_times
      })),
    [
      { route_id: "R", stop_id: "S", arrival_times: "08:09:00, 08:19:00" },
      { route_id: "R", stop_id: "S2", arrival_times: "08:14:00" },
      { route_id: "R2", stop_id: "S2", arrival_times: "10:00:00" },
      { route_id: "R2", stop_id: "S3", arrival_times: "10:10:00" }
    ]
  );

  // Shapes provider (rapid-bus-kl): U1 has a valid shape, U2 shares SH1, U3 has no shape (falls back to stop_sequence).
  await seedRapidBusKl();
  const { DB_RAPID_BUS_KL: bus } = await worker.getEnv();
  await bus.batch([
    bus
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_color) VALUES (?, ?, ?, ?)"
      )
      .bind("U2", "RKL", "U2", "223344"),
    bus
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_color) VALUES (?, ?, ?, ?)"
      )
      .bind("U3", "RKL", "U3", "556677"),
    bus
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S3", "Third", 3.3, 101.8),
    bus
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
      )
      .bind("u2-trip", "U2", "daily", "SH1", "Shared Shape", 0),
    bus
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("u2-trip", "S1", 1, "09:00:00", "09:00:00"),
    bus
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("u2-trip", "S2", 2, "09:10:00", "09:10:00"),
    bus
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, shape_id, trip_headsign, direction_id) VALUES (?, ?, ?, ?, ?, ?)"
      )
      .bind("u3-trip", "U3", "daily", "", "No Shape", 0),
    bus
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("u3-trip", "S2", 1, "11:00:00", "11:00:00"),
    bus
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("u3-trip", "S3", 2, "11:15:00", "11:15:00")
  ]);

  const busMulti = await worker.fetch("/rapid-bus-kl/map?route_id=U3,U1,U2,UNKNOWN");
  assert.equal(busMulti.status, 200);
  const busMultiBody = await busMulti.json();
  assert.deepEqual(
    busMultiBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => ({
        route_id: f.properties.route_id,
        geometry_source: f.properties.geometry_source,
        type: f.geometry.type
      })),
    [
      { route_id: "U1", geometry_source: "shape", type: "LineString" },
      { route_id: "U2", geometry_source: "shape", type: "LineString" },
      { route_id: "U3", geometry_source: "stop_sequence", type: "MultiLineString" }
    ]
  );
  assert.deepEqual(
    busMultiBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => [f.properties.route_id, f.properties.stop_id]),
    [
      ["U1", "S1"],
      ["U1", "S2"],
      ["U2", "S1"],
      ["U2", "S2"],
      ["U3", "S2"],
      ["U3", "S3"]
    ]
  );
});

test("caches /map routes individually, queries D1 only for cache misses, and enforces WORKER_MAP_MAX_ROUTES", async () => {
  const tooManyRoutes = Array.from({ length: 21 }, (_, i) => `R${i}`).join(",");
  const limitRes = await worker.fetch(`/ktmb/map?route_id=${tooManyRoutes}`);
  assert.equal(limitRes.status, 400);
  assert.deepEqual(await limitRes.json(), {
    error: "Too many route_id values; maximum is 20"
  });

  const { DB_KTMB: ktmb } = await worker.getEnv();
  await ktmb.batch([
    ktmb
      .prepare("UPDATE stops SET stop_lat = ?, stop_lon = ? WHERE stop_id = ?")
      .bind(3.139, 101.686, "S"),
    ktmb
      .prepare(
        "INSERT INTO routes (route_id, agency_id, route_short_name, route_color) VALUES (?, ?, ?, ?)"
      )
      .bind("R2", "A", "KTM2", "445566"),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S2", "Second", 3.149, 101.696),
    ktmb
      .prepare(
        "INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)"
      )
      .bind("S3", "Third", 3.159, 101.706),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("early", "S2", 2, "08:14:00", "08:15:00"),
    ktmb
      .prepare(
        "INSERT INTO trips (trip_id, route_id, service_id, direction_id) VALUES (?, ?, ?, ?)"
      )
      .bind("r2-trip", "R2", "daily", 0),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("r2-trip", "S2", 1, "10:00:00", "10:00:00"),
    ktmb
      .prepare(
        "INSERT INTO stop_times (trip_id, stop_id, stop_sequence, arrival_time, departure_time) VALUES (?, ?, ?, ?, ?)"
      )
      .bind("r2-trip", "S3", 2, "10:10:00", "10:10:00")
  ]);

  // 1. Prime cache for route R via single-route request.
  const primeR = await worker.fetch("/ktmb/map?route_id=R");
  assert.equal(primeR.status, 200);
  await primeR.json();

  // 2. Remove R from D1; multi-route request for R,R2 must reuse cached R and query D1 only for R2.
  await ktmb.prepare("DELETE FROM trips WHERE route_id = ?").bind("R").run();
  const combinedRes = await worker.fetch("/ktmb/map?route_id=R,R2");
  assert.equal(combinedRes.status, 200);
  assert.equal(combinedRes.headers.get("Cache-Control"), "public, max-age=75600, immutable");
  const combinedBody = await combinedRes.json();
  assert.deepEqual(
    combinedBody.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => f.properties.route_id),
    ["R", "R2"]
  );
  assert.deepEqual(
    combinedBody.features
      .filter((f) => f.properties.kind === "stop")
      .map((f) => [f.properties.route_id, f.properties.stop_id]),
    [
      ["R", "S"],
      ["R", "S2"],
      ["R2", "S2"],
      ["R2", "S3"]
    ]
  );

  // 3. Remove R2 from D1 too; single-route request for R2 must hit the cache populated by the multi-route call.
  await ktmb.prepare("DELETE FROM trips WHERE route_id = ?").bind("R2").run();
  const cachedR2 = await worker.fetch("/ktmb/map?route_id=R2");
  assert.equal(cachedR2.status, 200);
  assert.equal(cachedR2.headers.get("Cache-Control"), "public, max-age=75600, immutable");
  const cachedR2Body = await cachedR2.json();
  assert.deepEqual(
    cachedR2Body.features
      .filter((f) => f.properties.kind === "route")
      .map((f) => f.properties.route_id),
    ["R2"]
  );
});

test("serves /sql read-only queries and enforces method", async () => {
  const method = await worker.fetch("/ktmb/sql", { method: "GET" });
  assert.equal(method.status, 405);
  assert.equal(method.headers.get("Allow"), "POST");

  const ok = await worker.fetch("/ktmb/sql", {
    method: "POST",
    headers: { "X-Admin-Key": "test-secret" },
    body: "SELECT stop_id FROM stops WHERE stop_id = 'S'"
  });
  assert.equal(ok.status, 200);
  assert.equal(ok.headers.get("Content-Type"), "application/json");
  assert.deepEqual(await ok.json(), { data: [{ stop_id: "S" }] });

  const bad = await worker.fetch("/ktmb/sql", {
    method: "POST",
    headers: { "X-Admin-Key": "test-secret" },
    body: "DELETE FROM stops"
  });
  assert.equal(bad.status, 400);

  const oversizedSql = await worker.fetch("/ktmb/sql", {
    method: "POST",
    headers: { "X-Admin-Key": "test-secret" },
    body: `SELECT '${"x".repeat(100_000)}'`
  });
  assert.equal(oversizedSql.status, 413);
});

test("PUT /<provider>/schedule uploads operator-scoped timetable, serves /map, /data, /status, and purges cache", async () => {
  await worker.applyD1Migrations("DB_INTERCITY_BUS");

  const options = await worker.fetch("/intercity-bus/schedule", { method: "OPTIONS" });
  assert.equal(options.status, 204);
  assert.equal(options.headers.get("Access-Control-Allow-Methods"), "GET, POST, PUT, OPTIONS");

  const wrongMethod = await worker.fetch("/intercity-bus/schedule", { method: "GET" });
  assert.equal(wrongMethod.status, 405);
  assert.equal(wrongMethod.headers.get("Allow"), "PUT");

  const automated = await worker.fetch("/ktmb/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ operator: { id: "cpo", name: "CPO" }, stops: [], routes: [] })
  });
  assert.equal(automated.status, 403);

  const missing = await worker.fetch("/unknown-provider/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ operator: { id: "cpo", name: "CPO" }, stops: [], routes: [] })
  });
  assert.equal(missing.status, 404);

  const badTime = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "central-pahang-omnibus", name: "Central Pahang Omnibus" },
      routes: [{ id: "r1", name: "Bad", stops: ["s1"], departures: ["25.00AM"] }]
    })
  });
  assert.equal(badTime.status, 400);

  const swappedCoords = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "central-pahang-omnibus", name: "Central Pahang Omnibus" },
      stops: [{ id: "bentong", name: "Bentong", lat: 101.908, lon: 3.522 }]
    })
  });
  assert.equal(swappedCoords.status, 400);

  const halfCoords = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "central-pahang-omnibus", name: "Central Pahang Omnibus" },
      stops: [{ id: "bentong", name: "Bentong", lat: 3.522 }]
    })
  });
  assert.equal(halfCoords.status, 400);

  const duplicateRoutes = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "central-pahang-omnibus", name: "Central Pahang Omnibus" },
      routes: [
        { id: "dup", name: "Outbound", stops: ["a", "b"], departures: ["06:00"] },
        { id: "dup", name: "Return", stops: ["b", "a"], departures: ["07:00"] }
      ]
    })
  });
  assert.equal(duplicateRoutes.status, 400);

  // Upload operator 1: central-pahang-omnibus
  const upload = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: {
        id: "central-pahang-omnibus",
        name: "Central Pahang Omnibus",
        notes: "Stage & intercity bus"
      },
      effective_date: "2026-08-15",
      stops: [
        { id: "bentong", name: "Bentong", lat: 3.522, lon: 101.908, terminal_name: "Bentong Bus Terminal" },
        { id: "karak", name: "Karak" },
        { id: "gombak", name: "Gombak", lat: 3.232, lon: 101.724 },
        { id: "pekeliling", name: "Pekeliling", lat: 3.172, lon: 101.698, terminal_name: "Pekeliling Bus Terminal" }
      ],
      routes: [
        {
          id: "bentong-pekeliling",
          name: "Bentong -> Pekeliling",
          duration_mins: 75,
          fare: 10.0,
          stops: [
            { stop_id: "bentong", offset_mins: 0, fare_from_origin: 0.0 },
            { stop_id: "karak", offset_mins: 25, fare_from_origin: 4.5 },
            { stop_id: "gombak", offset_mins: 55, fare_from_origin: 8.0 },
            "pekeliling"
          ],
          departures: ["6.00AM", { time: "1.00PM", arrival_time: "2.25PM", bus_type: "Express", notes: "Via Karak" }]
        },
        {
          id: "pekeliling-bentong",
          name: "Pekeliling -> Bentong",
          duration_mins: 75,
          fare: 10.0,
          stops: ["pekeliling", "bentong"],
          departures: ["7.30AM", "7.30PM"]
        }
      ]
    })
  });
  assert.equal(upload.status, 200);
  const uploaded = await upload.json();
  assert.equal(uploaded.provider, "intercity-bus");
  assert.equal(uploaded.operator_id, "central-pahang-omnibus");
  assert.deepEqual(uploaded.counts, {
    operators: 1,
    stops: 4,
    routes: 2,
    route_stops: 6,
    departures: 4
  });

  // Upload operator 2 reusing the same route_id ("bentong-pekeliling") and re-referencing shared stop "pekeliling" without coordinates.
  // Existing coordinates and terminal_name on "pekeliling" must be preserved.
  const uploadOp2 = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "pahang-express", name: "Pahang Express" },
      effective_date: "2026-08-15",
      days: ["thu", "fri", "sat", "sun"],
      stops: [{ id: "pekeliling", name: "Pekeliling" }],
      routes: [
        {
          id: "bentong-pekeliling",
          name: "Bentong -> Pekeliling (Express)",
          duration_mins: 65,
          fare: 14.0,
          stops: ["bentong", "pekeliling"],
          departures: ["8.00AM"]
        }
      ]
    })
  });
  assert.equal(uploadOp2.status, 200);
  const uploadedOp2 = await uploadOp2.json();
  assert.equal(uploadedOp2.operator_id, "pahang-express");

  // Verify shared stop "pekeliling" kept its coordinates and terminal_name after operator 2 uploaded without them.
  const sharedStopRes = await worker.fetch("/intercity-bus/data/stops?filter=pekeliling@stop_id");
  assert.equal(sharedStopRes.status, 200);
  const sharedStopBody = await sharedStopRes.json();
  assert.equal(sharedStopBody.data[0].stop_lat, 3.172);
  assert.equal(sharedStopBody.data[0].stop_lon, 101.698);
  assert.equal(sharedStopBody.data[0].terminal_name, "Pekeliling Bus Terminal");

  // /status shows one progress row per operator.
  const statusRes = await worker.fetch("/intercity-bus/status");
  assert.equal(statusRes.status, 200);
  const statusRows = await statusRes.json();
  assert.equal(statusRows.length, 2);
  assert.ok(statusRows.some((row) => row.FileName === "central-pahang-omnibus.json" && row.CRC === uploaded.version && row.Status === 0));
  assert.ok(statusRows.some((row) => row.FileName === "pahang-express.json" && row.CRC === uploadedOp2.version && row.Status === 0));

  // Unfiltered /map returns both operators' active routes (Thursday 2026-09-24).
  const mapRes = await worker.fetch("/intercity-bus/map");
  assert.equal(mapRes.status, 200);
  const mapBody = await mapRes.json();
  const routeFeatures = mapBody.features.filter((f) => f.properties.kind === "route");
  const stopFeatures = mapBody.features.filter((f) => f.properties.kind === "stop");
  assert.equal(routeFeatures.length, 3);
  assert.equal(routeFeatures[0].properties.geometry_source, "stop_sequence");
  const bentongOnCpo = stopFeatures.find(
    (f) => f.properties.operator_id === "central-pahang-omnibus" && f.properties.route_id === "bentong-pekeliling" && f.properties.stop_id === "bentong"
  );
  assert.equal(bentongOnCpo?.properties.departure_times, "06:00:00, 13:00:00");
  const pekelilingOnCpo = stopFeatures.find(
    (f) => f.properties.operator_id === "central-pahang-omnibus" && f.properties.route_id === "bentong-pekeliling" && f.properties.stop_id === "pekeliling"
  );
  assert.equal(pekelilingOnCpo?.properties.arrival_times, "07:15:00, 14:25:00");
  // Mappable intermediate stop "gombak" receives computed departure_time + offset_mins (55m).
  const gombakOnCpo = stopFeatures.find(
    (f) => f.properties.operator_id === "central-pahang-omnibus" && f.properties.route_id === "bentong-pekeliling" && f.properties.stop_id === "gombak"
  );
  assert.equal(gombakOnCpo?.properties.arrival_times, "06:55:00, 13:55:00");
  // Karak has no coordinates so it is skipped on /map.
  assert.equal(stopFeatures.some((f) => f.properties.stop_id === "karak"), false);

  // Filter /map by operator_id, route_id-only, multi-route (with and without operator_id, cold + cached), and verify GTFS providers reject operator_id.
  const opMapRes = await worker.fetch("/intercity-bus/map?operator_id=pahang-express");
  assert.equal(opMapRes.status, 200);
  const opMapBody = await opMapRes.json();
  assert.equal(opMapBody.features.filter((f) => f.properties.kind === "route").length, 1);
  assert.equal(opMapBody.features[0].properties.operator_id, "pahang-express");

  // Single route_id without operator_id returns matching routes across both operators.
  const sharedRouteOnlyRes = await worker.fetch("/intercity-bus/map?route_id=bentong-pekeliling");
  assert.equal(sharedRouteOnlyRes.status, 200);
  const sharedRouteOnlyBody = await sharedRouteOnlyRes.json();
  assert.equal(sharedRouteOnlyBody.features.filter((f) => f.properties.kind === "route").length, 2);

  // Multi-route without operator_id (cold + cached) merges routes across operators.
  const multiRouteAllCold = await worker.fetch("/intercity-bus/map?route_id=bentong-pekeliling,pekeliling-bentong");
  assert.equal(multiRouteAllCold.status, 200);
  const multiRouteAllBody = await multiRouteAllCold.json();
  assert.equal(multiRouteAllBody.features.filter((f) => f.properties.kind === "route").length, 3);
  const multiRouteAllWarm = await worker.fetch("/intercity-bus/map?route_id=bentong-pekeliling,pekeliling-bentong");
  assert.equal(multiRouteAllWarm.status, 200);
  assert.deepEqual(await multiRouteAllWarm.json(), multiRouteAllBody);

  const multiRouteCold = await worker.fetch("/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=bentong-pekeliling,pekeliling-bentong");
  assert.equal(multiRouteCold.status, 200);
  const multiRouteColdBody = await multiRouteCold.json();
  assert.equal(multiRouteColdBody.features.filter((f) => f.properties.kind === "route").length, 2);
  const multiRouteWarm = await worker.fetch("/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=bentong-pekeliling,pekeliling-bentong");
  assert.equal(multiRouteWarm.status, 200);
  assert.deepEqual(await multiRouteWarm.json(), multiRouteColdBody);

  const inactiveOpRes = await worker.fetch("/intercity-bus/map?operator_id=pahang-express&date=2026-09-21");
  assert.equal(inactiveOpRes.status, 404);
  const unknownOpRes = await worker.fetch("/intercity-bus/map?operator_id=does-not-exist");
  assert.equal(unknownOpRes.status, 404);
  const unknownRouteRes = await worker.fetch("/intercity-bus/map?route_id=does-not-exist");
  assert.equal(unknownRouteRes.status, 404);
  const gtfsOpParamRes = await worker.fetch("/ktmb/map?operator_id=cpo");
  assert.equal(gtfsOpParamRes.status, 400);

  // /data queries work across all normalized tables, including weekday and fare filters.
  const operatorsRes = await worker.fetch("/intercity-bus/data/operators?sort=operator_id");
  assert.equal(operatorsRes.status, 200);
  assert.equal((await operatorsRes.json()).data.length, 2);

  const routesRes = await worker.fetch("/intercity-bus/data/routes?filter=central-pahang-omnibus@operator_id&sort=route_id");
  assert.equal(routesRes.status, 200);
  assert.equal((await routesRes.json()).data.length, 2);

  const routeStopsRes = await worker.fetch("/intercity-bus/data/route_stops?filter=central-pahang-omnibus@operator_id,bentong-pekeliling@route_id&sort=stop_sequence");
  assert.equal(routeStopsRes.status, 200);
  assert.equal((await routeStopsRes.json()).data.length, 4);

  const dataRes = await worker.fetch("/intercity-bus/data/departures?filter=central-pahang-omnibus@operator_id,bentong-pekeliling@route_id&sort=departure_time");
  assert.equal(dataRes.status, 200);
  const dataBody = await dataRes.json();
  assert.equal(dataBody.data.length, 2);
  assert.equal(dataBody.data[0].departure_time, "06:00:00");
  assert.equal(dataBody.data[0].fare, 10);
  assert.equal(dataBody.data[0].currency, "MYR");
  assert.equal(dataBody.data[1].arrival_time, "14:25:00");
  assert.equal(dataBody.data[1].notes, "Via Karak");

  const weekdayFareRes = await worker.fetch("/intercity-bus/data/departures?filter=1@thursday&range=fare[12:15]");
  assert.equal(weekdayFareRes.status, 200);
  const weekdayFareBody = await weekdayFareRes.json();
  assert.equal(weekdayFareBody.data.length, 1);
  assert.equal(weekdayFareBody.data[0].operator_id, "pahang-express");

  // Prime filtered per-route & per-operator /map caches before replacing central-pahang-omnibus.
  for (const path of [
    "/intercity-bus/map?operator_id=central-pahang-omnibus",
    "/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=bentong-pekeliling",
    "/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=pekeliling-bentong"
  ]) {
    const res = await worker.fetch(path);
    assert.equal(res.status, 200);
    await res.json();
  }

  // Replace only central-pahang-omnibus atomically and verify pahang-express is preserved.
  const replace = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "central-pahang-omnibus", name: "Central Pahang Omnibus" },
      effective_date: "2026-08-15",
      routes: [
        {
          id: "bentong-pekeliling",
          name: "Bentong -> Pekeliling",
          stops: ["bentong", "pekeliling"],
          departures: ["09:10"]
        }
      ]
    })
  });
  assert.equal(replace.status, 200);
  const replaced = await replace.json();
  assert.notEqual(replaced.version, uploaded.version);

  const updatedStatusRes = await worker.fetch("/intercity-bus/status");
  assert.equal(updatedStatusRes.status, 200);
  const updatedStatusRows = await updatedStatusRes.json();
  assert.equal(updatedStatusRows.length, 2);
  assert.ok(updatedStatusRows.some((row) => row.FileName === "central-pahang-omnibus.json" && row.CRC === replaced.version));
  assert.ok(updatedStatusRows.some((row) => row.FileName === "pahang-express.json" && row.CRC === uploadedOp2.version));

  const updatedMapRes = await worker.fetch("/intercity-bus/map");
  assert.equal(updatedMapRes.status, 200);
  const updatedMap = await updatedMapRes.json();
  assert.equal(updatedMap.features.filter((f) => f.properties.kind === "route").length, 2);
  const updatedCpoStop = updatedMap.features.find(
    (f) => f.properties.kind === "stop" && f.properties.operator_id === "central-pahang-omnibus" && f.properties.stop_id === "bentong"
  );
  assert.equal(updatedCpoStop?.properties.departure_times, "09:10:00");

  const updatedOutboundRes = await worker.fetch("/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=bentong-pekeliling");
  assert.equal(updatedOutboundRes.status, 200);
  const updatedOutbound = await updatedOutboundRes.json();
  const updatedOutboundStop = updatedOutbound.features.find(
    (f) => f.properties.kind === "stop" && f.properties.stop_id === "bentong"
  );
  assert.equal(updatedOutboundStop?.properties.departure_times, "09:10:00");

  const removedReturnRes = await worker.fetch("/intercity-bus/map?operator_id=central-pahang-omnibus&route_id=pekeliling-bentong");
  assert.equal(removedReturnRes.status, 404);
});

test("enforces admin auth and 413 byte/row limits on PUT /<provider>/schedule", async () => {
  const authServer = createTestHarness({
    workers: [{ configPath: "./test/worker/wrangler.jsonc", env: "auth" }]
  });
  try {
    await authServer.listen();
    const authWorker = authServer.getWorker("my-gtfs-worker-test-auth");
    await authWorker.applyD1Migrations("DB_INTERCITY_BUS");

    const smallBody = JSON.stringify({
      operator: { id: "cpo", name: "CPO" },
      stops: [{ id: "s1", name: "A" }],
      routes: [{ id: "r1", name: "R1", stops: ["s1"], departures: ["06:00"] }]
    });

    const unauth = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: smallBody
    });
    assert.equal(unauth.status, 401);

    const wrongKey = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json", Authorization: "Bearer wrong" },
      body: smallBody
    });
    assert.equal(wrongKey.status, 401);

    const bearerOk = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json", Authorization: "Bearer test-secret" },
      body: smallBody
    });
    assert.equal(bearerOk.status, 200);

    const headerKeyOk = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
      body: smallBody
    });
    assert.equal(headerKeyOk.status, 200);

    const tooManyBytes = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
      body: JSON.stringify({ operator: { id: "cpo", name: "CPO" }, stops: [{ id: "s1", name: "x".repeat(300) }] })
    });
    assert.equal(tooManyBytes.status, 413);

    // Fits within 256 bytes, but expands to 1 operator + 0 stops + 1 route + 4 route_stops + 5 departures = 11 > 10 rows.
    const tooManyRows = await authWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
      body: JSON.stringify({
        operator: { id: "c", name: "C" },
        routes: [{ id: "r", name: "R", stops: ["a", "b", "c", "d"], departures: ["06:00", "07:00", "08:00", "09:00", "10:00"] }]
      })
    });
    assert.equal(tooManyRows.status, 413);
  } finally {
    await authServer.close();
  }

  const noKeyServer = createTestHarness({
    workers: [{ configPath: "./test/worker/wrangler.jsonc", env: "no_admin_key" }]
  });
  try {
    await noKeyServer.listen();
    const noKeyWorker = noKeyServer.getWorker("my-gtfs-worker-test-no_admin_key");
    await noKeyWorker.applyD1Migrations("DB_KTMB");
    await noKeyWorker.applyD1Migrations("DB_INTERCITY_BUS");

    // WORKER_ALLOW_ANONYMOUS_SQL=true allows /sql, but must NOT unlock PUT /schedule.
    const sqlOk = await noKeyWorker.fetch("/ktmb/sql", {
      method: "POST",
      body: "SELECT 1 AS ok"
    });
    assert.equal(sqlOk.status, 200);

    const scheduleForbidden = await noKeyWorker.fetch("/intercity-bus/schedule", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ operator: { id: "cpo", name: "CPO" }, stops: [], routes: [] })
    });
    assert.equal(scheduleForbidden.status, 403);
  } finally {
    await noKeyServer.close();
  }
});

test("GET /rapid-rail-kl/busyness serves station busyness profiles, filters, and validation", async () => {
  await worker.applyD1Migrations("DB_RAPID_RAIL_KL");
  const { DB_RAPID_RAIL_KL: db } = await worker.getEnv();
  await db.batch([
    db
      .prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES (?, ?, ?, ?, ?)")
      .bind("KJ15", "KL SENTRAL", 3.1341, 101.6861, "KJ"),
    db
      .prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES (?, ?, ?, ?, ?)")
      .bind("KG18A", "BUKIT BINTANG", 3.1466, 101.7114, "MRT"),
    db
      .prepare("INSERT INTO trips (route_id, service_id, trip_id, trip_headsign, direction_id, shape_id) VALUES (?, ?, ?, ?, ?, ?)")
      .bind("KGL", "MonFri", "KGL_MonFri_0", "From Kwasa Damansara to Kajang", 0, "shp_MRT_0"),
    db
      .prepare("INSERT INTO stop_times (route_id, direction_id, trip_id, arrival_time, departure_time, stop_id, stop_sequence) VALUES (?, ?, ?, ?, ?, ?, ?)")
      .bind("KGL", 0, "KGL_MonFri_0", "06:00:00", "06:00:18", "KG18A", 1),
    db
      .prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES (?, ?, ?, ?, ?)")
      .bind("SP1", "SENTUL TIMUR", 3.1862, 101.6952, "PH"),
    db
      .prepare(
        "INSERT INTO station_busyness (day_scope, stop_id, route_id, source_station_code, avg_daily_entries_30d, avg_daily_exits_30d, avg_daily_total_30d, avg_daily_transfers_30d, avg_daily_entries_90d, avg_daily_exits_90d, avg_daily_total_90d, avg_daily_transfers_90d, sample_days_30d, sample_days_90d, busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "KJ15", "KJ", "KJ15", 35000.0, 36000.0, 71000.0, 12000.0, 34000.0, 35000.0, 69000.0, 11500.0, 30, 90, 100, "very_high", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO station_busyness (day_scope, stop_id, route_id, source_station_code, avg_daily_entries_30d, avg_daily_exits_30d, avg_daily_total_30d, avg_daily_transfers_30d, avg_daily_entries_90d, avg_daily_exits_90d, avg_daily_total_90d, avg_daily_transfers_90d, sample_days_30d, sample_days_90d, busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "KG18A", "KGL", "KG18", 25000.0, 26000.0, 51000.0, 0.0, 24000.0, 25000.0, 49000.0, 0.0, 30, 90, 75, "high", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO station_busyness (day_scope, stop_id, route_id, source_station_code, avg_daily_entries_30d, avg_daily_exits_30d, avg_daily_total_30d, avg_daily_transfers_30d, avg_daily_entries_90d, avg_daily_exits_90d, avg_daily_total_90d, avg_daily_transfers_90d, sample_days_30d, sample_days_90d, busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "SP1", "PH", "AG01", 2000.0, 2100.0, 4100.0, 0.0, 1900.0, 2000.0, 3900.0, 0.0, 30, 90, 10, "low", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO station_busyness (day_scope, stop_id, route_id, source_station_code, avg_daily_entries_30d, avg_daily_exits_30d, avg_daily_total_30d, avg_daily_transfers_30d, avg_daily_entries_90d, avg_daily_exits_90d, avg_daily_total_90d, avg_daily_transfers_90d, sample_days_30d, sample_days_90d, busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("mon", "KG18A", "KGL", "KG18", 28000.0, 29000.0, 57000.0, 0.0, 27000.0, 28000.0, 55000.0, 0.0, 4, 13, 90, "very_high", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO segment_busyness (day_scope, route_id, direction_id, stop_sequence, from_stop_id, to_stop_id, direction_headsign, avg_daily_onboard_30d, avg_daily_onboard_90d, avg_train_load_30d, avg_train_load_90d, utilization_pct, sample_days_30d, sample_days_90d, busy_score, route_busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "KJ", 0, 1, "KJ15", "KG18A", "From Putra Heights to Gombak", 45000.0, 44000.0, 260.0, 255.0, 44.5, 30, 90, 95, 100, "very_high", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO segment_busyness (day_scope, route_id, direction_id, stop_sequence, from_stop_id, to_stop_id, direction_headsign, avg_daily_onboard_30d, avg_daily_onboard_90d, avg_train_load_30d, avg_train_load_90d, utilization_pct, sample_days_30d, sample_days_90d, busy_score, route_busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "KJ", 0, 2, "KG18A", "SP1", "From Putra Heights to Gombak", 22000.0, 21000.0, 127.0, 121.0, 21.5, 30, 90, 55, 50, "moderate", "2026-12-01"),
    db
      .prepare(
        "INSERT INTO segment_busyness (day_scope, route_id, direction_id, stop_sequence, from_stop_id, to_stop_id, direction_headsign, avg_daily_onboard_30d, avg_daily_onboard_90d, avg_train_load_30d, avg_train_load_90d, utilization_pct, sample_days_30d, sample_days_90d, busy_score, route_busy_score, busy_level, data_as_of) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)"
      )
      .bind("all", "KJ", 1, 1, "SP1", "KG18A", "From Gombak to Putra Heights", 38000.0, 37000.0, 219.0, 213.0, 37.2, 30, 90, 82, 75, "high", "2026-12-01")
  ]);

  // Default request returns day_scope = "all" sorted by busy_score DESC and omits segments.
  const allRes = await worker.fetch("/rapid-rail-kl/busyness");
  assert.equal(allRes.status, 200);
  const allBody = await allRes.json();
  assert.equal(allBody.provider, "rapid-rail-kl");
  assert.equal(allBody.day_scope, "all");
  assert.equal(allBody.data_as_of, "2026-12-01");
  assert.equal("segments" in allBody, false);
  assert.deepEqual(
    allBody.stations.map((s) => s.stop_id),
    ["KJ15", "KG18A", "SP1"]
  );
  assert.equal(allBody.stations[0].busy_level, "very_high");
  assert.equal(allBody.stations[0].avg_daily_transfers_90d, 11500.0);
  assert.equal(allBody.stations[1].source_station_code, "KG18");
  assert.equal(allBody.stations[1].stop_name, "BUKIT BINTANG");
  assert.equal(allBody.stations[1].route_id, "KGL");
  assert.equal("data_as_of" in allBody.stations[0], false);

  // kind=segments with direction_id and sort=sequence returns segments in track order with stop names.
  const segSeqRes = await worker.fetch("/rapid-rail-kl/busyness?kind=segments&route_id=KJ&direction_id=0&sort=sequence");
  assert.equal(segSeqRes.status, 200);
  const segSeqBody = await segSeqRes.json();
  assert.equal("stations" in segSeqBody, false);
  assert.equal(segSeqBody.data_as_of, "2026-12-01");
  assert.deepEqual(
    segSeqBody.segments.map((seg) => [seg.stop_sequence, seg.from_stop_id, seg.to_stop_id, seg.route_busy_score]),
    [
      [1, "KJ15", "KG18A", 100],
      [2, "KG18A", "SP1", 50]
    ]
  );
  assert.equal(segSeqBody.segments[0].from_stop_name, "KL SENTRAL");
  assert.equal(segSeqBody.segments[0].to_stop_name, "BUKIT BINTANG");
  assert.equal(segSeqBody.segments[0].direction_headsign, "From Putra Heights to Gombak");
  assert.equal(segSeqBody.segments[0].avg_train_load_90d, 255.0);
  assert.equal(segSeqBody.segments[0].utilization_pct, 44.5);

  // kind=segments with stop_id matches both incoming and outgoing segments.
  const segStopRes = await worker.fetch("/rapid-rail-kl/busyness?kind=segments&stop_id=KG18A");
  assert.equal(segStopRes.status, 200);
  const segStopBody = await segStopRes.json();
  assert.deepEqual(
    segStopBody.segments.map((seg) => [seg.direction_id, seg.from_stop_id, seg.to_stop_id]),
    [
      [0, "KJ15", "KG18A"],
      [1, "SP1", "KG18A"],
      [0, "KG18A", "SP1"]
    ]
  );

  // kind=all returns both stations and segments in one response.
  const bothRes = await worker.fetch("/rapid-rail-kl/busyness?kind=all&route_id=KJ");
  assert.equal(bothRes.status, 200);
  const bothBody = await bothRes.json();
  assert.equal(bothBody.stations.length, 1);
  assert.equal(bothBody.segments.length, 3);

  // Date parameter resolves to weekday scope (2026-12-07 is a Monday).
  const monRes = await worker.fetch("/rapid-rail-kl/busyness?date=2026-12-07");
  assert.equal(monRes.status, 200);
  const monBody = await monRes.json();
  assert.equal(monBody.day_scope, "mon");
  assert.equal(monBody.stations.length, 1);
  assert.equal(monBody.stations[0].stop_id, "KG18A");
  assert.equal(monBody.stations[0].busy_score, 90);

  // Filter by route_id, stop_id, and level.
  const routeRes = await worker.fetch("/rapid-rail-kl/busyness?route_id=KGL");
  assert.equal(routeRes.status, 200);
  assert.deepEqual(
    (await routeRes.json()).stations.map((s) => s.stop_id),
    ["KG18A"]
  );

  const stopRes = await worker.fetch("/rapid-rail-kl/busyness?stop_id=SP1,KJ15&level=very_high");
  assert.equal(stopRes.status, 200);
  assert.deepEqual(
    (await stopRes.json()).stations.map((s) => s.stop_id),
    ["KJ15"]
  );

  // Generic /data/station_busyness and /data/segment_busyness work automatically via compiled schema.
  const dataRes = await worker.fetch("/rapid-rail-kl/data/station_busyness?filter=all@day_scope&sort=-busy_score");
  assert.equal(dataRes.status, 200);
  const dataBody = await dataRes.json();
  assert.equal(dataBody.data.length, 3);
  assert.equal(dataBody.data[0].stop_id, "KJ15");

  const segDataRes = await worker.fetch("/rapid-rail-kl/data/segment_busyness?filter=all@day_scope&sort=-busy_score");
  assert.equal(segDataRes.status, 200);
  const segDataBody = await segDataRes.json();
  assert.equal(segDataBody.data.length, 3);
  assert.equal(segDataBody.data[0].from_stop_id, "KJ15");

  // Providers without station_busyness/segment_busyness return 404.
  const ktmbRes = await worker.fetch("/ktmb/busyness");
  assert.equal(ktmbRes.status, 404);
  const ktmbSegRes = await worker.fetch("/ktmb/busyness?kind=segments");
  assert.equal(ktmbSegRes.status, 404);

  // Conflicting or invalid params return 400; non-GET returns 405.
  const conflictRes = await worker.fetch("/rapid-rail-kl/busyness?day=mon&date=2026-12-07");
  assert.equal(conflictRes.status, 400);
  const dirOnStationsRes = await worker.fetch("/rapid-rail-kl/busyness?direction_id=0");
  assert.equal(dirOnStationsRes.status, 400);
  const seqOnStationsRes = await worker.fetch("/rapid-rail-kl/busyness?sort=sequence");
  assert.equal(seqOnStationsRes.status, 400);
  const postRes = await worker.fetch("/rapid-rail-kl/busyness", { method: "POST" });
  assert.equal(postRes.status, 405);
});

test("GET and PUT /rapid-rail-kl/route-adjustments manage per-route adjustments, expose on /data, and purge cache", async () => {
  await worker.applyD1Migrations("DB_RAPID_RAIL_KL");
  const { DB_RAPID_RAIL_KL: db } = await worker.getEnv();
  await db.batch([
    db.prepare("DELETE FROM route_time_adjustments"),
    db.prepare("DELETE FROM stop_times"),
    db.prepare("DELETE FROM shapes"),
    db.prepare("DELETE FROM trips"),
    db.prepare("DELETE FROM calendar"),
    db.prepare("DELETE FROM stops"),
    db.prepare("DELETE FROM routes"),
    db
      .prepare("INSERT INTO routes (route_id, route_short_name, route_long_name, route_color) VALUES (?, ?, ?, ?)")
      .bind("AG", "AGL", "Ampang Line", "e57200"),
    db
      .prepare("INSERT INTO routes (route_id, route_short_name, route_long_name, route_color) VALUES (?, ?, ?, ?)")
      .bind("KJ", "KJL", "Kelana Jaya Line", "D50032"),
    db
      .prepare("INSERT INTO calendar (service_id, monday, tuesday, wednesday, thursday, friday, saturday, sunday, start_date, end_date) VALUES (?, 1, 1, 1, 1, 1, 1, 1, 20260101, 20271231)")
      .bind("ALL"),
    db
      .prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES (?, ?, ?, ?, ?)")
      .bind("AG11", "CHAN SOW LIN", 3.1277, 101.7156, "AG"),
    db
      .prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon, route_id) VALUES (?, ?, ?, ?, ?)")
      .bind("KJ15", "KL SENTRAL", 3.1341, 101.6861, "KJ"),
    db
      .prepare("INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)")
      .bind("shp_AG_0", 3.1277, 101.7156, 1),
    db
      .prepare("INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)")
      .bind("shp_AG_0", 3.13, 101.72, 2),
    db
      .prepare("INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)")
      .bind("shp_KJ_0", 3.1341, 101.6861, 1),
    db
      .prepare("INSERT INTO shapes (shape_id, shape_pt_lat, shape_pt_lon, shape_pt_sequence) VALUES (?, ?, ?, ?)")
      .bind("shp_KJ_0", 3.14, 101.69, 2),
    db
      .prepare("INSERT INTO trips (route_id, service_id, trip_id, direction_id, shape_id) VALUES (?, ?, ?, 0, ?)")
      .bind("AG", "ALL", "AG_0", "shp_AG_0"),
    db
      .prepare("INSERT INTO trips (route_id, service_id, trip_id, direction_id, shape_id) VALUES (?, ?, ?, 0, ?)")
      .bind("KJ", "ALL", "KJ_0", "shp_KJ_0"),
    db
      .prepare("INSERT INTO stop_times (route_id, direction_id, trip_id, arrival_time, departure_time, stop_id, stop_sequence) VALUES (?, 0, ?, ?, ?, ?, 1)")
      .bind("AGL", "AG_0", "06:00:00", "06:00:18", "AG11"),
    db
      .prepare("INSERT INTO stop_times (route_id, direction_id, trip_id, arrival_time, departure_time, stop_id, stop_sequence) VALUES (?, 0, ?, ?, ?, ?, 1)")
      .bind("KJL", "KJ_0", "06:00:00", "06:00:18", "KJ15")
  ]);

  // Initial GET returns all routes defaulting to 0 and warms the edge cache.
  const initialGet = await worker.fetch("/rapid-rail-kl/route-adjustments");
  assert.equal(initialGet.status, 200);
  const initialBody = await initialGet.json();
  assert.equal(initialBody.provider, "rapid-rail-kl");
  assert.deepEqual(initialBody.adjustments, [
    { route_id: "AG", route_short_name: "AGL", route_long_name: "Ampang Line", adjustment_secs: 0, updated_at: null },
    { route_id: "KJ", route_short_name: "KJL", route_long_name: "Kelana Jaya Line", adjustment_secs: 0, updated_at: null }
  ]);

  // /map omits adjustment_secs so immutable daily map caches never serve stale adjustments.
  const initialMap = await worker.fetch("/rapid-rail-kl/map");
  assert.equal(initialMap.status, 200);
  const initialMapRoutes = (await initialMap.json()).features.filter((f) => f.properties.kind === "route");
  assert.ok(initialMapRoutes.length > 0 && initialMapRoutes.every((f) => !("adjustment_secs" in f.properties)));

  // Providers without route_time_adjustments return 404 on /route-adjustments.
  const ktmbAdj = await worker.fetch("/ktmb/route-adjustments");
  assert.equal(ktmbAdj.status, 404);
  const ktmbPut = await worker.fetch("/ktmb/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { R1: 30 } })
  });
  assert.equal(ktmbPut.status, 404);

  // Validation and method checks.
  const badQuery = await worker.fetch("/rapid-rail-kl/route-adjustments?foo=bar");
  assert.equal(badQuery.status, 400);
  const wrongMethod = await worker.fetch("/rapid-rail-kl/route-adjustments", { method: "POST" });
  assert.equal(wrongMethod.status, 405);
  assert.equal(wrongMethod.headers.get("allow"), "GET, PUT");
  const unknownRoute = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { KJL: 60 } })
  });
  assert.equal(unknownRoute.status, 400);
  const outOfRange = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { KJ: 3601 } })
  });
  assert.equal(outOfRange.status, 400);
  const emptyPut = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: {} })
  });
  assert.equal(emptyPut.status, 400);
  const tooLarge = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: " ".repeat(65_537)
  });
  assert.equal(tooLarge.status, 413);

  // Partial upsert updates KJ without touching AG, purges /route-adjustments cache, and exposes via /data.
  const firstPut = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { KJ: 90 } })
  });
  assert.equal(firstPut.status, 200);
  assert.equal(firstPut.headers.get("cache-control"), "no-store");
  const firstPutBody = await firstPut.json();
  assert.equal(firstPutBody.adjustments.find((a) => a.route_id === "AG").adjustment_secs, 0);
  assert.equal(firstPutBody.adjustments.find((a) => a.route_id === "AG").updated_at, null);
  assert.equal(firstPutBody.adjustments.find((a) => a.route_id === "KJ").adjustment_secs, 90);
  assert.ok(firstPutBody.adjustments.find((a) => a.route_id === "KJ").updated_at);

  const afterFirstGet = await worker.fetch("/rapid-rail-kl/route-adjustments");
  assert.equal(afterFirstGet.status, 200);
  assert.equal((await afterFirstGet.json()).adjustments.find((a) => a.route_id === "KJ").adjustment_secs, 90);

  const dataRes = await worker.fetch("/rapid-rail-kl/data/route_time_adjustments");
  assert.equal(dataRes.status, 200);
  const dataBody = await dataRes.json();
  assert.equal(dataBody.data.length, 1);
  assert.equal(dataBody.data[0].route_id, "KJ");
  assert.equal(dataBody.data[0].adjustment_secs, 90);

  // Second partial upsert updates AG and preserves KJ.
  const secondPut = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { AG: -45 } })
  });
  assert.equal(secondPut.status, 200);
  const secondPutBody = await secondPut.json();
  assert.deepEqual(
    secondPutBody.adjustments.map((a) => [a.route_id, a.adjustment_secs]),
    [
      ["AG", -45],
      ["KJ", 90]
    ]
  );

  // Explicit 0 resets a route's adjustment while keeping the other intact.
  const resetPut = await worker.fetch("/rapid-rail-kl/route-adjustments", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ adjustments: { KJ: 0 } })
  });
  assert.equal(resetPut.status, 200);
  assert.deepEqual(
    (await resetPut.json()).adjustments.map((a) => [a.route_id, a.adjustment_secs]),
    [
      ["AG", -45],
      ["KJ", 0]
    ]
  );
});

test("enforces admin auth on PUT /rapid-rail-kl/route-adjustments", async () => {
  const authServer = createTestHarness({
    workers: [{ configPath: "./test/worker/wrangler.jsonc", env: "auth" }]
  });
  try {
    await authServer.listen();
    const authWorker = authServer.getWorker("my-gtfs-worker-test-auth");
    await authWorker.applyD1Migrations("DB_RAPID_RAIL_KL");
    const { DB_RAPID_RAIL_KL: db } = await authWorker.getEnv();
    await db.prepare("INSERT OR REPLACE INTO routes (route_id, route_short_name, route_long_name) VALUES (?, ?, ?)").bind("KJ", "KJL", "Kelana Jaya Line").run();

    const unauth = await authWorker.fetch("/rapid-rail-kl/route-adjustments", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ adjustments: { KJ: 30 } })
    });
    assert.equal(unauth.status, 401);

    const wrongKey = await authWorker.fetch("/rapid-rail-kl/route-adjustments", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "wrong" },
      body: JSON.stringify({ adjustments: { KJ: 30 } })
    });
    assert.equal(wrongKey.status, 401);

    const bearerOk = await authWorker.fetch("/rapid-rail-kl/route-adjustments", {
      method: "PUT",
      headers: { "Content-Type": "application/json", Authorization: "Bearer test-secret" },
      body: JSON.stringify({ adjustments: { KJ: 30 } })
    });
    assert.equal(bearerOk.status, 200);

    const headerKeyOk = await authWorker.fetch("/rapid-rail-kl/route-adjustments", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
      body: JSON.stringify({ adjustments: { KJ: -15 } })
    });
    assert.equal(headerKeyOk.status, 200);
  } finally {
    await authServer.close();
  }

  // WORKER_ALLOW_ANONYMOUS_SQL=true must NOT unlock PUT /route-adjustments when WORKER_ADMIN_KEY is unset.
  const noKeyServer = createTestHarness({
    workers: [{ configPath: "./test/worker/wrangler.jsonc", env: "no_admin_key" }]
  });
  try {
    await noKeyServer.listen();
    const noKeyWorker = noKeyServer.getWorker("my-gtfs-worker-test-no_admin_key");
    await noKeyWorker.applyD1Migrations("DB_RAPID_RAIL_KL");
    const forbidden = await noKeyWorker.fetch("/rapid-rail-kl/route-adjustments", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ adjustments: { KJ: 30 } })
    });
    assert.equal(forbidden.status, 403);
  } finally {
    await noKeyServer.close();
  }
});


test("serves GET /mybas-johor/fares (GTFS Fares v2) and rejects PUT with 403", async () => {
  await worker.applyD1Migrations("DB_MYBAS_JOHOR");
  const { DB_MYBAS_JOHOR: db } = await worker.getEnv();
  await db.batch([
    db.prepare("INSERT INTO routes (route_id, route_short_name, route_long_name) VALUES (?, ?, ?)").bind("J33CWLMYJB", "J33", "JB Sentral - Larkin"),
    db.prepare("INSERT INTO trips (route_id, service_id, trip_id, direction_id) VALUES (?, ?, ?, ?)").bind("J33CWLMYJB", "WD", "T1", 0),
    db.prepare("INSERT INTO stops (stop_id, stop_name) VALUES (?, ?)").bind("80000012", "JB Sentral"),
    db.prepare("INSERT INTO stops (stop_id, stop_name) VALUES (?, ?)").bind("80000371", "Larkin Sentral"),
    db.prepare("INSERT INTO stop_times (trip_id, stop_id, stop_sequence) VALUES (?, ?, ?)").bind("T1", "80000012", 1),
    db.prepare("INSERT INTO stop_times (trip_id, stop_id, stop_sequence) VALUES (?, ?, ?)").bind("T1", "80000371", 2),
    db.prepare("INSERT INTO areas (area_id, area_name) VALUES (?, ?)").bind("area_80000012", "JB Sentral"),
    db.prepare("INSERT INTO areas (area_id, area_name) VALUES (?, ?)").bind("area_80000371", "Larkin Sentral"),
    db.prepare("INSERT INTO stop_areas (area_id, stop_id) VALUES (?, ?)").bind("area_80000012", "80000012"),
    db.prepare("INSERT INTO stop_areas (area_id, stop_id) VALUES (?, ?)").bind("area_80000371", "80000371"),
    db.prepare("INSERT INTO rider_categories (rider_category_id, rider_category_name, is_default_fare_category) VALUES (?, ?, ?)").bind("Adult", "Adult", 1),
    db.prepare("INSERT INTO rider_categories (rider_category_id, rider_category_name, is_default_fare_category) VALUES (?, ?, ?)").bind("Child", "Child", 0),
    db.prepare("INSERT INTO fare_media (fare_media_id, fare_media_name, fare_media_type) VALUES (?, ?, ?)").bind("Card", "Manjalink Card", 2),
    db.prepare("INSERT INTO fare_media (fare_media_id, fare_media_name, fare_media_type) VALUES (?, ?, ?)").bind("Cash", "Cash", 0),
    db.prepare("INSERT INTO fare_products (fare_product_id, fare_product_name, amount, currency, fare_media_id, rider_category_id) VALUES (?, ?, ?, ?, ?, ?)").bind("J33CWLMYJB_12_371_Adult_Card", "J33CWLMYJB_12_371_Adult_Card", 1.4, "MYR", "Card", "Adult"),
    db.prepare("INSERT INTO fare_products (fare_product_id, fare_product_name, amount, currency, fare_media_id, rider_category_id) VALUES (?, ?, ?, ?, ?, ?)").bind("J33CWLMYJB_12_371_Child_Cash", "J33CWLMYJB_12_371_Child_Cash", 0.7, "MYR", "Cash", "Child"),
    db.prepare("INSERT INTO fare_leg_rules (leg_group_id, from_area_id, to_area_id, fare_product_id) VALUES (?, ?, ?, ?)").bind("BA", "area_80000012", "area_80000371", "J33CWLMYJB_12_371_Adult_Card"),
    db.prepare("INSERT INTO fare_leg_rules (leg_group_id, from_area_id, to_area_id, fare_product_id) VALUES (?, ?, ?, ?)").bind("BA", "area_80000012", "area_80000371", "J33CWLMYJB_12_371_Child_Cash")
  ]);

  // Unfiltered GTFS v2 request is rejected with 400.
  const unfiltered = await worker.fetch("/mybas-johor/fares");
  assert.equal(unfiltered.status, 400);

  // OD lookup returns both products with route_id extracted from fare_product_id and Cache-Tag header.
  const odRes = await worker.fetch("/mybas-johor/fares?from_stop_id=80000012&to_stop_id=80000371");
  assert.equal(odRes.status, 200);
  assert.equal(odRes.headers.get("cache-control"), "public, max-age=60");
  assert.equal(odRes.headers.get("cache-tag"), "mybas-johor,mybas-johor:fares");
  const odBody = await odRes.json();
  assert.equal(odBody.provider, "mybas-johor");
  assert.equal(odBody.source, "gtfs_v2");
  assert.equal(odBody.fares.length, 2);
  assert.equal(odBody.fares[0].route_id, "J33CWLMYJB");
  assert.equal(odBody.fares[0].amount, 1.4);
  assert.equal(odBody.fares[0].rider_category.is_default, true);
  assert.equal(odBody.fares[0].fare_media.name, "Manjalink Card");

  // Case-insensitive rider_category filter works.
  const childRes = await worker.fetch("/mybas-johor/fares?route_id=J33CWLMYJB&rider_category=child");
  assert.equal(childRes.status, 200);
  const childBody = await childRes.json();
  assert.equal(childBody.fares.length, 1);
  assert.equal(childBody.fares[0].amount, 0.7);

  // PUT on feed-managed mybas-johor is rejected with 403.
  const putForbidden = await worker.fetch("/mybas-johor/fares", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ fares: [{ amount: 1.0 }] })
  });
  assert.equal(putForbidden.status, 403);
});

test("serves GET /intercity-bus/fares (timetable + intermediate subtraction) and rejects PUT with 403", async () => {
  await worker.applyD1Migrations("DB_INTERCITY_BUS");
  const upload = await worker.fetch("/intercity-bus/schedule", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      operator: { id: "cpo", name: "Central Pahang Omnibus" },
      currency: "MYR",
      stops: [
        { id: "bentong", name: "Bentong" },
        { id: "karak", name: "Karak" },
        { id: "gombak", name: "Gombak" },
        { id: "pekeliling", name: "Pekeliling" }
      ],
      routes: [
        {
          id: "btg-pkl",
          name: "Bentong - Pekeliling",
          fare: 10.0,
          stops: [
            { stop_id: "bentong", offset_mins: 0, fare_from_origin: 0.0 },
            { stop_id: "karak", offset_mins: 25, fare_from_origin: 4.5 },
            { stop_id: "gombak", offset_mins: 55, fare_from_origin: 8.0 },
            { stop_id: "pekeliling", offset_mins: 75, fare_from_origin: 10.0 }
          ],
          departures: [
            { time: "08:00", fare: 10.0, bus_type: "Standard", days: ["mon", "thu"] },
            { time: "09:00", fare: 12.5, bus_type: "Executive", days: ["thu"] }
          ]
        }
      ]
    })
  });
  assert.equal(upload.status, 200);

  // Full origin-to-destination returns both bus types on Thursday (2026-09-24).
  const fullRes = await worker.fetch("/intercity-bus/fares?from_stop_id=bentong&to_stop_id=pekeliling&date=2026-09-24");
  assert.equal(fullRes.status, 200);
  const fullBody = await fullRes.json();
  assert.equal(fullBody.source, "timetable");
  assert.deepEqual(
    fullBody.fares.map((f) => [f.bus_type, f.amount]),
    [
      ["Executive", 12.5],
      ["Standard", 10]
    ]
  );

  // Intermediate stop pair computes 8.0 - 4.5 = 3.5.
  const midRes = await worker.fetch("/intercity-bus/fares?from_stop_id=karak&to_stop_id=gombak");
  assert.equal(midRes.status, 200);
  const midBody = await midRes.json();
  assert.equal(midBody.fares.length, 1);
  assert.equal(midBody.fares[0].amount, 3.5);
  assert.equal(midBody.fares[0].operator_id, "cpo");

  // Off-day date returns empty array.
  const offDayRes = await worker.fetch("/intercity-bus/fares?from_stop_id=bentong&to_stop_id=pekeliling&date=2026-09-25");
  assert.equal(offDayRes.status, 200);
  assert.deepEqual((await offDayRes.json()).fares, []);

  // PUT on manual timetable provider is rejected with 403.
  const putForbidden = await worker.fetch("/intercity-bus/fares", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({ fares: [{ amount: 5.0 }] })
  });
  assert.equal(putForbidden.status, 403);
});

test("supports PUT and GET /rapid-rail-kl/fares with specificity, deletes, validation, and auth limits", async () => {
  await worker.applyD1Migrations("DB_RAPID_RAIL_KL");
  const { DB_RAPID_RAIL_KL: db } = await worker.getEnv();
  await db.batch([
    db.prepare("INSERT INTO routes (route_id, route_short_name, route_long_name) VALUES (?, ?, ?)").bind("KJ", "KJL", "Kelana Jaya Line"),
    db.prepare("INSERT INTO stops (stop_id, stop_name, route_id) VALUES (?, ?, ?)").bind("KJ10", "KLCC", "KJ"),
    db.prepare("INSERT INTO stops (stop_id, stop_name, route_id) VALUES (?, ?, ?)").bind("KJ15", "KL Sentral", "KJ"),
    db.prepare("INSERT INTO trips (route_id, service_id, trip_id, direction_id) VALUES (?, ?, ?, ?)").bind("KJ", "WD", "T1", 0),
    db.prepare("INSERT INTO stop_times (route_id, direction_id, trip_id, stop_id, stop_sequence) VALUES (?, ?, ?, ?, ?)").bind("KJ", 0, "T1", "KJ10", 1),
    db.prepare("INSERT INTO stop_times (route_id, direction_id, trip_id, stop_id, stop_sequence) VALUES (?, ?, ?, ?, ?)").bind("KJ", 0, "T1", "KJ15", 2)
  ]);

  // Unknown stop_id rejected with 400.
  const badStop = await worker.fetch("/rapid-rail-kl/fares", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      fares: [{ from_stop_id: "NO_SUCH_STOP", to_stop_id: "KJ15", amount: 2.0 }]
    })
  });
  assert.equal(badStop.status, 400);

  // Upsert network flat + route flat + network OD + route OD rules.
  const putOk = await worker.fetch("/rapid-rail-kl/fares", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      mode: "upsert",
      currency: "MYR",
      rider_categories: [
        { id: "adult", name: "Adult", is_default: true },
        { id: "concession", name: "Concession", is_default: false }
      ],
      fare_media: [
        { id: "cash", name: "Cash", type: 0 },
        { id: "cashless", name: "Cashless", type: 2 }
      ],
      fares: [
        { rider_category: "adult", fare_media: "cashless", amount: 1.0 },
        { route_id: "KJ", rider_category: "adult", fare_media: "cashless", amount: 1.5 },
        { from_stop_id: "KJ10", to_stop_id: "KJ15", rider_category: "adult", fare_media: "cashless", amount: 2.1 },
        { from_stop_id: "KJ10", to_stop_id: "KJ15", rider_category: "adult", fare_media: "cash", amount: 2.4 },
        { from_stop_id: "KJ10", to_stop_id: "KJ15", rider_category: "concession", fare_media: "cashless", amount: 1.2 }
      ]
    })
  });
  assert.equal(putOk.status, 200);
  assert.equal(putOk.headers.get("cache-control"), "no-store");
  const putBody = await putOk.json();
  assert.equal(putBody.counts.fares_upserted, 5);

  // OD query resolves network_od (2.10) over route_flat (1.50) and network_flat (1.00).
  const odRes = await worker.fetch("/rapid-rail-kl/fares?from_stop_id=KJ10&to_stop_id=KJ15&route_id=KJ&rider_category=adult&fare_media=cashless");
  assert.equal(odRes.status, 200);
  const odBody = await odRes.json();
  assert.equal(odBody.source, "custom");
  assert.equal(odBody.fares.length, 1);
  assert.equal(odBody.fares[0].amount, 2.1);

  // Non-existent queried stop returns [] even when network_flat rule exists.
  const ghostStop = await worker.fetch("/rapid-rail-kl/fares?from_stop_id=GHOST&to_stop_id=KJ15");
  assert.equal(ghostStop.status, 200);
  assert.deepEqual((await ghostStop.json()).fares, []);

  // Delete specific rule via amount: null.
  const delRes = await worker.fetch("/rapid-rail-kl/fares", {
    method: "PUT",
    headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
    body: JSON.stringify({
      mode: "upsert",
      fares: [{ from_stop_id: "KJ10", to_stop_id: "KJ15", rider_category: "adult", fare_media: "cashless", amount: null }]
    })
  });
  assert.equal(delRes.status, 200);
  assert.equal((await delRes.json()).counts.fares_deleted, 1);

  // Re-querying the exact previously-cached filtered URL sees route_flat (1.50) immediately after PUT invalidates cache.
  const sameUrlAfterDel = await worker.fetch("/rapid-rail-kl/fares?from_stop_id=KJ10&to_stop_id=KJ15&route_id=KJ&rider_category=adult&fare_media=cashless");
  assert.equal(sameUrlAfterDel.status, 200);
  const sameUrlBody = await sameUrlAfterDel.json();
  assert.equal(sameUrlBody.fares.length, 1);
  assert.equal(sameUrlBody.fares[0].amount, 1.5);

  // After deleting network_od, route_flat (1.50) now wins for adult+cashless on KJ while concession stays 1.20.
  const afterDel = await worker.fetch("/rapid-rail-kl/fares?from_stop_id=KJ10&to_stop_id=KJ15&route_id=KJ&fare_media=cashless");
  assert.equal(afterDel.status, 200);
  const afterDelFares = (await afterDel.json()).fares;
  assert.equal(afterDelFares.find((f) => f.rider_category.id === "adult").amount, 1.5);
  assert.equal(afterDelFares.find((f) => f.rider_category.id === "concession").amount, 1.2);

  // Auth & payload limits in env.auth (WORKER_FARES_MAX_BYTES=512).
  const authServer = createTestHarness({
    workers: [{ configPath: "./test/worker/wrangler.jsonc", env: "auth" }]
  });
  try {
    await authServer.listen();
    const authWorker = authServer.getWorker("my-gtfs-worker-test-auth");
    await authWorker.applyD1Migrations("DB_RAPID_RAIL_KL");
    const unauth = await authWorker.fetch("/rapid-rail-kl/fares", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ fares: [{ amount: 1.0 }] })
    });
    assert.equal(unauth.status, 401);

    const tooLarge = await authWorker.fetch("/rapid-rail-kl/fares", {
      method: "PUT",
      headers: { "Content-Type": "application/json", "X-Admin-Key": "test-secret" },
      body: JSON.stringify({ fares: Array.from({ length: 30 }, (_, i) => ({ route_id: `R${i}`, amount: 1.0 })) })
    });
    assert.equal(tooLarge.status, 413);
  } finally {
    await authServer.close();
  }
});
