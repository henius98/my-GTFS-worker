import assert from "node:assert/strict";
import http from "node:http";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";
import { execFileSync, spawn } from "node:child_process";
import { after, before, test } from "node:test";
import { unstable_startWorker } from "wrangler";
import {
  applyLocalD1Migrations,
  parseCliArgs,
  resetLocalDailyBudget,
  resolveSelectedBindings,
  startLocalD1Bridge,
  validateProviderDatabaseIds,
} from "../../scripts/local-d1-importer.mjs";

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc >>> 1) ^ (crc & 1 ? 0xedb88320 : 0);
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function buildZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const [name, content] of entries) {
    const nameBuf = Buffer.from(name, "utf8");
    const rawBuf = Buffer.isBuffer(content) ? content : Buffer.from(content, "utf8");
    const compressed = zlib.deflateRawSync(rawBuf);
    const crc = crc32(rawBuf);

    const localHeader = Buffer.alloc(30);
    localHeader.writeUInt32LE(0x04034b50, 0);
    localHeader.writeUInt16LE(20, 4);
    localHeader.writeUInt16LE(0, 6);
    localHeader.writeUInt16LE(8, 8);
    localHeader.writeUInt16LE(0, 10);
    localHeader.writeUInt16LE(0, 12);
    localHeader.writeUInt32LE(crc, 14);
    localHeader.writeUInt32LE(compressed.length, 18);
    localHeader.writeUInt32LE(rawBuf.length, 22);
    localHeader.writeUInt16LE(nameBuf.length, 26);
    localHeader.writeUInt16LE(0, 28);

    localParts.push(localHeader, nameBuf, compressed);

    const centralHeader = Buffer.alloc(46);
    centralHeader.writeUInt32LE(0x02014b50, 0);
    centralHeader.writeUInt16LE(20, 4);
    centralHeader.writeUInt16LE(20, 6);
    centralHeader.writeUInt16LE(0, 8);
    centralHeader.writeUInt16LE(8, 10);
    centralHeader.writeUInt16LE(0, 12);
    centralHeader.writeUInt16LE(0, 14);
    centralHeader.writeUInt32LE(crc, 16);
    centralHeader.writeUInt32LE(compressed.length, 20);
    centralHeader.writeUInt32LE(rawBuf.length, 24);
    centralHeader.writeUInt16LE(nameBuf.length, 28);
    centralHeader.writeUInt16LE(0, 30);
    centralHeader.writeUInt16LE(0, 32);
    centralHeader.writeUInt16LE(0, 34);
    centralHeader.writeUInt16LE(0, 36);
    centralHeader.writeUInt32LE(0, 38);
    centralHeader.writeUInt32LE(offset, 42);

    centralParts.push(centralHeader, nameBuf);
    offset += localHeader.length + nameBuf.length + compressed.length;
  }

  const centralDir = Buffer.concat(centralParts);
  const endRecord = Buffer.alloc(22);
  endRecord.writeUInt32LE(0x06054b50, 0);
  endRecord.writeUInt16LE(0, 4);
  endRecord.writeUInt16LE(0, 6);
  endRecord.writeUInt16LE(entries.length, 8);
  endRecord.writeUInt16LE(entries.length, 10);
  endRecord.writeUInt32LE(centralDir.length, 12);
  endRecord.writeUInt32LE(offset, 16);
  endRecord.writeUInt16LE(0, 20);

  return Buffer.concat([...localParts, centralDir, endRecord]);
}

function buildKtmbFixtureFeed() {
  const stopTimeLines = ["trip_id,arrival_time,departure_time,stop_id,stop_sequence,shape_dist_traveled"];
  for (let seq = 1; seq <= 120; seq += 1) {
    const minutes = String(seq % 60).padStart(2, "0");
    const hours = String(8 + Math.floor(seq / 60)).padStart(2, "0");
    stopTimeLines.push(`T1,${hours}:${minutes}:00,${hours}:${minutes}:00,S1,${seq},${seq * 100}`);
  }
  return buildZip([
    ["agency.txt", "agency_id,agency_name,agency_url,agency_timezone,agency_phone,agency_lang\nKTMB,KTM Berhad,https://ktmb.example,Asia/Kuala_Lumpur,03-2267,en\n"],
    ["calendar.txt", "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date\nDAILY,1,1,1,1,1,1,1,20260924,20260930\n"],
    ["calendar_dates.txt", "service_id,date,exception_type\nDAILY,20260925,1\n"],
    ["routes.txt", "agency_id,route_id,route_type,route_short_name,route_long_name,route_desc,route_url,route_color,route_text_color\nKTMB,R1,2,KTM1,Main Line,,,112233,FFFFFF\n"],
    ["stops.txt", "stop_id,stop_name,stop_lat,stop_lon\nS1,KL Sentral,3.134,101.686\nS2,Mid Valley,3.118,101.678\n"],
    ["trips.txt", "route_id,service_id,trip_id,direction_id\nR1,DAILY,T1,0\n"],
    ["stop_times.txt", `${stopTimeLines.join("\n")}\n`],
  ]);
}

const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "gtfs-importer-local-d1-"));
const persistDir = path.join(tempDir, "persist");
const providersPath = path.join(tempDir, "providers.toml");
const wranglerConfigPath = path.resolve("test/worker/wrangler.jsonc");
const importerBin = path.resolve("target/debug/importer");
const ktmbDbId = "00000000-0000-0000-0000-000000000001";

let feedServer;
let feedRequests = [];
let currentEtag = '"ktmb-local-v1"';
let currentZip = buildKtmbFixtureFeed();
let bridge;

function runImporter(extraEnv) {
  return new Promise((resolve, reject) => {
    const env = {
      ...process.env,
      CLOUDFLARE_ACCOUNT_ID: "local-account",
      CLOUDFLARE_API_TOKEN: "local-token",
      D1_API_BASE_URL: bridge?.baseUrl,
      PROVIDERS_CONFIG: providersPath,
      D1_CONCURRENCY_LIMIT: "4",
      D1_DATABASE_CONCURRENCY_LIMIT: "2",
      D1_MAX_DATABASES: "10",
      D1_STATEMENTS_PER_REQUEST: "2",
      D1_DAILY_WRITE_LIMIT: "20000",
      MAX_ROWS_PER_WORKFLOW: "50000",
      MAX_FEED_DOWNLOAD_MB: "16",
      MAX_UNCOMPRESSED_FEED_MB: "32",
      MAX_FEED_ARCHIVE_ENTRIES: "64",
      MAX_CSV_RECORD_KB: "64",
      MAX_STATEMENT_PAYLOAD_KB: "256",
      MAX_TEMP_FEED_STORAGE_MB: "32",
      QUERY_STATEMENT_BATCH_SIZE: "20",
      DB_SIZE_THRESHOLD_MB: "490",
      HTTP_CONNECT_TIMEOUT_SECS: "5",
      HTTP_REQUEST_TIMEOUT_SECS: "30",
      D1_QUERY_TIMEOUT_SECS: "15",
      D1_MAX_QUERY_RETRIES: "2",
      D1_MAX_RETRY_DELAY_SECS: "5",
      WORKFLOW_MAX_DURATION_SECS: "60",
      ...extraEnv,
    };
    const child = spawn(importerBin, [], { cwd: process.cwd(), env, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk) => {
      stdout += chunk.toString("utf8");
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk.toString("utf8");
    });
    child.on("error", reject);
    child.on("close", (code) => resolve({ code, stdout, stderr }));
  });
}

before(async () => {
  execFileSync("cargo", ["build", "-p", "importer"], { cwd: process.cwd(), stdio: "inherit" });

  feedServer = http.createServer((req, res) => {
    feedRequests.push({ url: req.url, ifNoneMatch: req.headers["if-none-match"] ?? null });
    if (req.headers["if-none-match"] === currentEtag) {
      res.writeHead(304, { ETag: currentEtag });
      res.end();
      return;
    }
    res.writeHead(200, {
      "Content-Type": "application/zip",
      "Content-Length": currentZip.length,
      ETag: currentEtag,
    });
    res.end(currentZip);
  });
  await new Promise((resolve) => feedServer.listen(0, "127.0.0.1", resolve));
  const { port: feedPort } = feedServer.address();

  fs.writeFileSync(
    providersPath,
    `[[accounts]]\nname = "1"\nbudget_provider = "ktmb"\n\n[[providers]]\nname = "ktmb"\naccount = "1"\nis_active = true\nstatic_url = "http://127.0.0.1:${feedPort}/"\nstatic_provider = "ktmb"\ndatabase_id = "${ktmbDbId}"\n`,
    "utf8",
  );

  fs.mkdirSync(persistDir, { recursive: true });
  applyLocalD1Migrations({ configPath: wranglerConfigPath, persistDir, bindings: ["DB_KTMB"], quiet: true });
  bridge = await startLocalD1Bridge({ configPath: wranglerConfigPath, persistDir, quiet: true });

  // Seed a legacy row that must survive until all staged tables swap atomically.
  const { db } = bridge.databases.get(ktmbDbId);
  await db.prepare("INSERT INTO stops (stop_id, stop_name, stop_lat, stop_lon) VALUES (?, ?, ?, ?)").bind("LEGACY", "Old Stop", 3.0, 101.0).run();
});

after(async () => {
  if (bridge) {
    await bridge.close();
  }
  if (feedServer) {
    await new Promise((resolve) => feedServer.close(resolve));
  }
  fs.rmSync(tempDir, { recursive: true, force: true });
});

test("importer advances contiguous checkpoints under tight write budget, resumes to atomic swap, skips on 304, and serves via Worker", async () => {
  const { db } = bridge.databases.get(ktmbDbId);
  const initialLiveStops = (await db.prepare("SELECT stop_id FROM stops ORDER BY stop_id").all()).results.map((row) => row.stop_id);
  assert.ok(initialLiveStops.includes("LEGACY"));

  // Run 1: Tight daily write budget (2000 metadata + 2 ledger + 88 data writes = 2090).
  // All 7 CSV files run concurrently against the shared 88-write data budget; ordered budget reservation
  // + adaptive batching must commit all 88 data writes contiguously (with stop_times.txt taking 81..88 rows
  // depending on how many of the 7 small-file rows run first) without swapping live tables.
  const run1 = await runImporter({ D1_DAILY_WRITE_LIMIT: "2090" });
  assert.equal(run1.code, 0, `Run 1 failed:\n${run1.stdout}\n${run1.stderr}`);
  assert.match(run1.stdout, /1 provider\(s\) remain incomplete \(ktmb\); write budget exhausted: true/);

  const liveStopsAfterRun1 = await db.prepare("SELECT stop_id FROM stops ORDER BY stop_id").all();
  assert.deepEqual(
    liveStopsAfterRun1.results.map((row) => row.stop_id),
    initialLiveStops,
    "live stops must remain untouched until every file completes staging",
  );

  const allProg1 = await db.prepare('SELECT FileName, LastProcessedLine, LastProcessedByte, Status FROM "0_import_progress"').all();
  const totalCommitted1 = allProg1.results.reduce((sum, row) => sum + row.LastProcessedLine, 0);
  assert.equal(totalCommitted1, 88, `expected all 88 data writes committed across files, got ${JSON.stringify(allProg1.results)}`);

  const stopTimesProg1 = allProg1.results.filter((row) => row.FileName === "stop_times.txt");
  assert.equal(stopTimesProg1.length, 1);
  assert.equal(stopTimesProg1[0].Status, 1);
  assert.ok(
    stopTimesProg1[0].LastProcessedLine >= 81 && stopTimesProg1[0].LastProcessedLine <= 88,
    `expected stop_times.txt to commit 81..88 rows, got ${JSON.stringify(stopTimesProg1[0])}`,
  );
  assert.ok(stopTimesProg1[0].LastProcessedByte > 0, "expected byte checkpoint > 0");

  // Run 1b: Sub-batch remaining budget (+7 data writes < QUERY_STATEMENT_BATCH_SIZE=20) must still commit 7 rows across remaining files instead of stalling at 0.
  const budgetRowAfterRun1 = (await db.prepare('SELECT Reserved FROM "0_daily_import_budget" WHERE Id = 1').all()).results[0];
  const run1bLimit = String(budgetRowAfterRun1.Reserved + 2002 + 7);
  const run1b = await runImporter({ D1_DAILY_WRITE_LIMIT: run1bLimit });
  assert.equal(run1b.code, 0, `Run 1b failed:\n${run1b.stdout}\n${run1b.stderr}`);
  assert.match(run1b.stdout, /write budget exhausted: true/);
  const allProg1b = await db.prepare('SELECT FileName, LastProcessedLine, LastProcessedByte, Status FROM "0_import_progress"').all();
  const totalCommitted1b = allProg1b.results.reduce((sum, row) => sum + row.LastProcessedLine, 0);
  assert.equal(totalCommitted1b, 95, `expected 95 total data writes committed across files, got ${JSON.stringify(allProg1b.results)}`);
  const stopTimesProg1b = allProg1b.results.filter((row) => row.FileName === "stop_times.txt");
  assert.equal(stopTimesProg1b.length, 1);
  assert.ok(
    stopTimesProg1b[0].LastProcessedLine >= 88 && stopTimesProg1b[0].LastProcessedLine <= 95,
    `expected stop_times.txt to reach 88..95 rows, got ${JSON.stringify(stopTimesProg1b[0])}`,
  );
  assert.equal(stopTimesProg1b[0].Status, 1);

  // Run 2: Raise daily limit to resume from the saved byte checkpoint and commit atomic swap.
  const run2 = await runImporter({ D1_DAILY_WRITE_LIMIT: "20000" });
  assert.equal(run2.code, 0, `Run 2 failed:\n${run2.stdout}\n${run2.stderr}`);
  assert.match(run2.stdout, /Committing atomic swap for 7 table\(s\)/);
  assert.match(run2.stdout, /0 provider\(s\) remain incomplete; write budget exhausted: false/);
  assert.match(run2.stdout, new RegExp(`Importing stop_times\\.txt into stop_times__staging \\(resuming from row ${stopTimesProg1b[0].LastProcessedLine}, byte ${stopTimesProg1b[0].LastProcessedByte}\\)`));

  const liveStopsAfterRun2 = await db.prepare("SELECT stop_id FROM stops ORDER BY stop_id").all();
  assert.deepEqual(
    liveStopsAfterRun2.results.map((row) => row.stop_id),
    ["S1", "S2"],
  );
  const stopTimesCount = await db.prepare("SELECT COUNT(*) AS c FROM stop_times").all();
  assert.equal(stopTimesCount.results[0].c, 120);

  const leftoverStaging = await db.prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name LIKE '%__staging'").all();
  assert.equal(leftoverStaging.results.length, 0, "all staging tables must be swapped or removed");

  const versionRows = await db.prepare('SELECT ETag FROM "0_dataset_versions" ORDER BY rowid DESC LIMIT 1').all();
  assert.ok(versionRows.results[0]?.ETag?.startsWith(`${currentEtag}+s`), `expected schema-tagged ETag, got ${versionRows.results[0]?.ETag}`);

  // Run 3: Unchanged ETag -> 304 Not Modified -> skips with 0 rows processed.
  const requestsBeforeRun3 = feedRequests.length;
  const run3 = await runImporter({ D1_DAILY_WRITE_LIMIT: "20000" });
  assert.equal(run3.code, 0, `Run 3 failed:\n${run3.stdout}\n${run3.stderr}`);
  assert.match(run3.stdout, /Feed unchanged and all 7 files are complete\. Skipping\./);
  assert.match(run3.stdout, /processed 0 of 50000 rows/);
  assert.equal(feedRequests.length, requestsBeforeRun3 + 1);
  assert.equal(feedRequests.at(-1).ifNoneMatch, currentEtag);

  // Close the importer bridge before starting the Worker against the same local D1 state.
  await bridge.close();
  bridge = null;

  const worker = await unstable_startWorker({
    config: wranglerConfigPath,
    dev: { persist: persistDir, remote: false, logLevel: "error" },
  });
  try {
    const statusRes = await worker.fetch("http://local/ktmb/status");
    assert.equal(statusRes.status, 200);
    const statusBody = await statusRes.json();
    assert.equal(statusBody.length, 7);
    assert.ok(statusBody.every((row) => row.Status === 0));

    const stopsRes = await worker.fetch("http://local/ktmb/data/stops");
    assert.equal(stopsRes.status, 200);
    const stopsBody = await stopsRes.json();
    assert.deepEqual(
      stopsBody.data.map((row) => row.stop_id).sort(),
      ["S1", "S2"],
    );

    const mapRes = await worker.fetch("http://local/ktmb/map?route_id=R1");
    assert.equal(mapRes.status, 200);
    const mapBody = await mapRes.json();
    assert.equal(mapBody.type, "FeatureCollection");
  } finally {
    await worker.dispose();
  }
});

test("local-d1-importer CLI accepts bare -- separator, new debug flags, scopes bindings, and rejects database_id drift", async () => {
  const parsed = parseCliArgs([
    "--",
    "--serve-only",
    "--reset-budget",
    "--log-queries",
    "--provider",
    "ktmb,rapid-rail-kl",
    "--daily-write-limit",
    "250000",
    "--max-rows",
    "50000",
  ]);
  assert.equal(parsed.serveOnly, true);
  assert.equal(parsed.resetBudget, true);
  assert.equal(parsed.logQueries, true);
  assert.deepEqual(parsed.selectedProviders, ["ktmb", "rapid-rail-kl"]);
  assert.equal(parsed.dailyWriteLimit, 250000);
  assert.equal(parsed.maxRows, 50000);

  const statusParsed = parseCliArgs(["--status", "--provider", "rapid-rail-kl"]);
  assert.equal(statusParsed.status, true);
  assert.deepEqual(statusParsed.selectedProviders, ["rapid-rail-kl"]);

  assert.throws(() => parseCliArgs(["--daily-write-limit", "0"]), /Invalid --daily-write-limit/);
  assert.throws(() => parseCliArgs(["--max-rows", "0"]), /Invalid --max-rows/);
  assert.throws(() => parseCliArgs(["--provider"]), /Missing value for --provider/);
  assert.throws(() => parseCliArgs(["--status", "--reset"]), /cannot be combined/);
  assert.throws(() => parseCliArgs(["--status", "--reset-budget"]), /cannot be combined/);
  assert.throws(() => parseCliArgs(["--status", "--serve-only"]), /cannot be combined/);

  const multiProviders = {
    accounts: [
      { name: "1", budgetProvider: "ktmb" },
      { name: "2", budgetProvider: "mybas-johor" },
    ],
    providers: [
      { name: "ktmb", account: "1", databaseId: "id-ktmb" },
      { name: "rapid-rail-kl", account: "1", databaseId: "id-rail" },
      { name: "mybas-johor", account: "2", databaseId: "id-johor" },
    ],
  };
  const multiWrangler = [
    { binding: "DB_KTMB", databaseName: "gtfs-ktmb", databaseId: "id-ktmb" },
    { binding: "DB_RAPID_RAIL_KL", databaseName: "gtfs-rail", databaseId: "id-rail" },
    { binding: "DB_MYBAS_JOHOR", databaseName: "gtfs-johor", databaseId: "id-johor" },
  ];
  assert.equal(resolveSelectedBindings(multiProviders, multiWrangler, null), null);
  assert.deepEqual(resolveSelectedBindings(multiProviders, multiWrangler, ["rapid-rail-kl"]), ["DB_KTMB", "DB_RAPID_RAIL_KL"]);
  assert.deepEqual(resolveSelectedBindings(multiProviders, multiWrangler, ["ktmb"]), ["DB_KTMB"]);
  assert.deepEqual(resolveSelectedBindings(multiProviders, multiWrangler, ["mybas-johor"]), ["DB_MYBAS_JOHOR"]);

  assert.throws(
    () => validateProviderDatabaseIds(providersPath, [{ binding: "DB_KTMB", databaseName: "gtfs-ktmb", databaseId: "different-id" }]),
    /database_id mismatch/,
  );
  assert.throws(
    () => validateProviderDatabaseIds(providersPath, [{ binding: "DB_KTMB", databaseName: "gtfs-ktmb", databaseId: ktmbDbId }], ["unknown"]),
    /Unknown provider/,
  );
  assert.doesNotThrow(() => validateProviderDatabaseIds(providersPath, [{ binding: "DB_KTMB", databaseName: "gtfs-ktmb", databaseId: ktmbDbId }], ["ktmb"]));

  const checkBridge = await startLocalD1Bridge({ configPath: wranglerConfigPath, persistDir, quiet: true });
  try {
    const initialStats = checkBridge.stats();
    assert.equal(initialStats.rowsRead, 0);
    assert.equal(initialStats.rowsWritten, 0);

    const resetCount = await resetLocalDailyBudget(checkBridge.databases, { quiet: true });
    assert.equal(resetCount, 1);
    const { db } = checkBridge.databases.get(ktmbDbId);
    const row = (await db.prepare('SELECT DAY, Reserved FROM "0_daily_import_budget" WHERE Id = 1').all()).results[0];
    assert.deepEqual(row, { DAY: "", Reserved: 0 });
  } finally {
    await checkBridge.close();
  }

  const statusOutput = execFileSync(
    process.execPath,
    [
      path.resolve("scripts/local-d1-importer.mjs"),
      "--status",
      "--config",
      wranglerConfigPath,
      "--persist-to",
      persistDir,
      "--providers",
      providersPath,
      "--provider",
      "ktmb",
    ],
    { cwd: process.cwd(), encoding: "utf8" },
  );
  assert.match(statusOutput, /\[local-d1\] === DB_KTMB /);
  assert.doesNotMatch(statusOutput, /DB_RAPID_BUS_KL/);
});

function buildRapidRailKlFixtureFeed() {
  const agStops = [
    ["AG18", "AMPANG", 3.150318, 101.760049],
    ["AG17", "CAHAYA", 3.140575, 101.756677],
    ["AG16", "CEMPAKA", 3.138324, 101.752979],
    ["AG15", "PANDAN INDAH", 3.134581, 101.746509],
    ["AG14", "PANDAN JAYA", 3.130141, 101.739122],
    ["AG13", "MALURI", 3.12329, 101.727283],
    ["AG12", "MIHARJA", 3.120973, 101.717922],
    ["AG11", "CHAN SOW LIN", 3.128105, 101.715637],
    ["AG10", "PUDU", 3.134879, 101.711957],
    ["AG9", "HANG TUAH", 3.140012, 101.705984],
    ["AG8", "PLAZA RAKYAT", 3.144049, 101.702105],
    ["AG7", "MASJID JAMEK", 3.14927, 101.696377],
    ["AG6", "BANDARAYA - UOB", 3.155567, 101.694485],
    ["AG5", "SULTAN ISMAIL", 3.161245, 101.694109],
    ["AG4", "PWTC", 3.166333, 101.693586],
    ["AG3", "TITIWANGSA", 3.173497, 101.695367],
    ["AG2", "SENTUL", 3.178484, 101.695542],
    ["AG1", "SENTUL TIMUR", 3.185897, 101.695217],
  ];

  const spStops = [];
  for (let i = 31; i >= 1; i -= 1) {
    const t = (31 - i) / 30;
    const lat = Number((2.996016 + t * (3.185897 - 2.996016)).toFixed(6));
    const lon = Number((101.575521 + t * (101.695217 - 101.575521)).toFixed(6));
    spStops.push([`SP${i}`, `SP STATION ${i}`, lat, lon]);
  }

  const stopLines = ["stop_id,stop_name,stop_lat,stop_lon,category,route_id,geometry,isOKU,status,search"];
  for (const [id, name, lat, lon] of agStops) {
    stopLines.push(`${id},${name},${lat},${lon},LRT,AG,[object Object],true,valid,LRT ${name}`);
  }
  for (const [id, name, lat, lon] of spStops) {
    stopLines.push(`${id},${name},${lat},${lon},LRT,PH,[object Object],true,valid,LRT ${name}`);
  }

  const ag0Schedule = [
    ["AG18", "6:00:00", "6:00:18"],
    ["AG17", "6:02:03", "6:02:21"],
    ["AG16", "6:03:15", "6:03:33"],
    ["AG15", "6:04:43", "6:05:01"],
    ["AG14", "6:06:21", "6:06:39"],
    ["AG13", "6:08:28", "6:08:46"],
    ["AG12", "6:10:09", "6:10:27"],
    ["AG11", "6:11:49", "6:12:07"],
    ["AG10", "6:13:34", "6:13:52"],
    ["AG9", "6:15:05", "6:15:23"],
    ["AG8", "6:16:29", "6:16:47"],
    ["AG7", "6:18:19", "6:18:37"],
    ["AG6", "6:20:12", "6:20:30"],
    ["AG5", "6:21:39", "6:21:57"],
    ["AG4", "6:23:07", "6:23:25"],
    ["AG3", "6:24:50", "6:25:08"],
    ["AG2", "6:26:10", "6:26:28"],
    ["AG1", "6:27:47", "6:28:05"],
  ];

  const ag1Schedule = [
    ["AG1", "6:00:00", "6:00:18"],
    ["AG2", "6:01:37", "6:01:55"],
    ["AG3", "6:02:57", "6:03:15"],
    ["AG4", "6:04:40", "6:04:58"],
    ["AG5", "6:06:08", "6:06:26"],
    ["AG6", "6:07:35", "6:07:53"],
    ["AG7", "6:09:28", "6:09:46"],
    ["AG8", "6:11:18", "6:11:36"],
    ["AG9", "6:12:42", "6:13:00"],
    ["AG10", "6:14:13", "6:14:31"],
    ["AG11", "6:15:58", "6:16:16"],
    ["AG12", "6:17:32", "6:17:50"],
    ["AG13", "6:19:16", "6:19:34"],
    ["AG14", "6:21:22", "6:21:40"],
    ["AG15", "6:23:01", "6:23:19"],
    ["AG16", "6:24:31", "6:24:49"],
    ["AG17", "6:25:45", "6:26:03"],
    ["AG18", "6:28:02", "6:28:20"],
  ];

  const fmtTime = (totalSecs) => {
    const h = Math.floor(totalSecs / 3600);
    const m = Math.floor((totalSecs % 3600) / 60);
    const s = totalSecs % 60;
    return `${h}:${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
  };

  const stopTimeLines = ["\uFEFFroute_id,direction_id,trip_id,arrival_time,departure_time,stop_id,stop_sequence"];
  for (const svc of ["MonFri", "Sat", "Sun"]) {
    ag0Schedule.forEach(([stopId, arr, dep], idx) => {
      stopTimeLines.push(`AGL,0,AGL_${svc}_0,${arr},${dep},${stopId},${idx + 1}`);
    });
    ag1Schedule.forEach(([stopId, arr, dep], idx) => {
      stopTimeLines.push(`AGL,1,AGL_${svc}_1,${arr},${dep},${stopId},${idx + 1}`);
    });
  }
  spStops.forEach(([stopId], idx) => {
    const arr = fmtTime(6 * 3600 + idx * 90);
    const dep = fmtTime(6 * 3600 + idx * 90 + 18);
    stopTimeLines.push(`SPL,0,SPL_MonFri_0,${arr},${dep},${stopId},${idx + 1}`);
  });
  [...spStops].reverse().forEach(([stopId], idx) => {
    const arr = fmtTime(6 * 3600 + idx * 90);
    const dep = fmtTime(6 * 3600 + idx * 90 + 18);
    stopTimeLines.push(`SPL,1,SPL_MonFri_1,${arr},${dep},${stopId},${idx + 1}`);
  });

  const shapeLines = [
    "shape_id,shape_pt_lon,shape_pt_lat,shape_pt_sequence",
    "shp_AG_0,101.760359,3.150787,1",
    "shp_AG_0,101.717873,3.121031,2",
    "shp_AG_0,101.71558,3.127923,3",
    "shp_AG_0,101.715645,3.128252,4",
    "shp_AG_0,101.711957,3.134879,5",
    "shp_AG_0,101.695208,3.186597,6",
    "shp_AG_1,101.695208,3.186597,1",
    "shp_AG_1,101.711957,3.134879,2",
    "shp_AG_1,101.715645,3.128252,3",
    "shp_AG_1,101.71558,3.127923,4",
    "shp_AG_1,101.717873,3.121031,5",
    "shp_AG_1,101.760359,3.150787,6",
    "shp_PH_0,101.575521,2.996016,1",
    "shp_PH_0,101.715637,3.128105,2",
    "shp_PH_0,101.695217,3.185897,3",
    "shp_PH_1,101.695217,3.185897,1",
    "shp_PH_1,101.715637,3.128105,2",
    "shp_PH_1,101.575521,2.996016,3",
  ];

  return buildZip([
    ["agency.txt", "agency_id,agency_name,agency_url,agency_timezone,agency_phone,agency_lang\nrapidrail,Rapid Rail,https://myrapid.com.my,Asia/Kuala_Lumpur,03-7885,en\n"],
    [
      "calendar.txt",
      [
        "service_id,monday,tuesday,wednesday,thursday,friday,saturday,sunday,start_date,end_date",
        "MonFri,1,1,1,1,1,0,0,20260101,20271231",
        "Sat,0,0,0,0,0,1,0,20260101,20271231",
        "Sun,0,0,0,0,0,0,1,20260101,20271231",
      ].join("\n") + "\n",
    ],
    [
      "routes.txt",
      [
        "route_id,agency_id,route_short_name,route_long_name,route_desc,route_type,route_color,route_text_color,category,status",
        "AG,rapidrail,AGL,Ampang Line,Ampang ~ Sentul Timur,1,e57200,FFFFFF,LRT,valid",
        "PH,rapidrail,SPL,Sri Petaling Line,Putra Height ~ Sentul Timur,1,76232f,FFFFFF,LRT,valid",
      ].join("\n") + "\n",
    ],
    [
      "trips.txt",
      [
        "route_id,service_id,trip_id,trip_headsign,direction_id,shape_id",
        "AG,MonFri,AGL_MonFri_0,From Ampang to Sentul Timur,0,shp_AG_0",
        "AG,Sat,AGL_Sat_0,From Ampang to Sentul Timur,0,shp_AG_0",
        "AG,Sun,AGL_Sun_0,From Ampang to Sentul Timur,0,shp_AG_0",
        "AG,MonFri,AGL_MonFri_1,From Sentul Timur to Ampang,1,shp_AG_1",
        "AG,Sat,AGL_Sat_1,From Sentul Timur to Ampang,1,shp_AG_1",
        "AG,Sun,AGL_Sun_1,From Sentul Timur to Ampang,1,shp_AG_1",
        "PH,MonFri,SPL_MonFri_0,From Putra Heights to Sentul Timur,0,shp_PH_0",
        "PH,MonFri,SPL_MonFri_1,From Sentul Timur to Putra Heights,1,shp_PH_1",
      ].join("\n") + "\n",
    ],
    ["stops.txt", `${stopLines.join("\n")}\n`],
    ["stop_times.txt", `${stopTimeLines.join("\n")}\n`],
    ["shapes.txt", `${shapeLines.join("\n")}\n`],
    [
      "frequencies.txt",
      [
        "trip_id     , start_time, end_time, headway_secs",
        "AGL_MonFri_0, 6:00:00   , 9:00:00 ,          180",
        "AGL_MonFri_1, 6:00:00   , 9:00:00 ,          180",
        "SPL_MonFri_0, 6:00:00   , 9:00:00 ,          180",
        "SPL_MonFri_1, 6:00:00   , 9:00:00 ,          180",
      ].join("\n") + "\n",
    ],
  ]);
}

test("rapid-rail-kl ingestion normalizes AG line end-to-end across /data/* and /map while preserving PH", async () => {
  const rrklTempDir = fs.mkdtempSync(path.join(os.tmpdir(), "gtfs-rapid-rail-kl-e2e-"));
  const rrklPersistDir = path.join(rrklTempDir, "persist");
  const rrklProvidersPath = path.join(rrklTempDir, "providers.toml");
  const rrklDbId = "00000000-0000-0000-0000-000000000004";
  const rrklZip = buildRapidRailKlFixtureFeed();

  let rrklFeedServer;
  let rrklBridge;
  let rrklWorker;
  const rrklFeedRequests = [];
  try {
    rrklFeedServer = http.createServer((req, res) => {
      rrklFeedRequests.push({ url: req.url, ifNoneMatch: req.headers["if-none-match"] ?? null });
      if (req.headers["if-none-match"] === '"rrkl-v1"') {
        res.writeHead(304, { ETag: '"rrkl-v1"' });
        res.end();
        return;
      }
      res.writeHead(200, { "Content-Type": "application/zip", "Content-Length": rrklZip.length, ETag: '"rrkl-v1"' });
      res.end(rrklZip);
    });
    await new Promise((resolve) => rrklFeedServer.listen(0, "127.0.0.1", resolve));
    const { port: rrklFeedPort } = rrklFeedServer.address();

    fs.writeFileSync(
      rrklProvidersPath,
      [
        "[[accounts]]",
        'name = "1"',
        'budget_provider = "ktmb"',
        "",
        "[[providers]]",
        'name = "ktmb"',
        'account = "1"',
        "is_active = false",
        `static_url = "http://127.0.0.1:${rrklFeedPort}/"`,
        'static_provider = "ktmb"',
        `database_id = "${ktmbDbId}"`,
        "",
        "[[providers]]",
        'name = "rapid-rail-kl"',
        'account = "1"',
        "is_active = true",
        `static_url = "http://127.0.0.1:${rrklFeedPort}/"`,
        'static_provider = "rapid-rail-kl"',
        `database_id = "${rrklDbId}"`,
        "",
      ].join("\n"),
      "utf8",
    );

    fs.mkdirSync(rrklPersistDir, { recursive: true });
    applyLocalD1Migrations({ configPath: wranglerConfigPath, persistDir: rrklPersistDir, bindings: ["DB_KTMB", "DB_RAPID_RAIL_KL"], quiet: true });
    rrklBridge = await startLocalD1Bridge({ configPath: wranglerConfigPath, persistDir: rrklPersistDir, quiet: true });

    const importRun = await runImporter({
      D1_API_BASE_URL: rrklBridge.baseUrl,
      PROVIDERS_CONFIG: rrklProvidersPath,
      D1_DAILY_WRITE_LIMIT: "50000",
    });
    assert.equal(importRun.code, 0, `rapid-rail-kl import failed:\n${importRun.stdout}\n${importRun.stderr}`);
    assert.match(importRun.stdout, /\[rapid-rail-kl\] Normalized GTFS feed/);
    assert.match(importRun.stdout, /\[rapid-rail-kl\] All files staged\. Committing atomic swap for 8 table\(s\)/);

    // Second run sends raw If-None-Match stripped from the versioned ETag and skips cleanly on 304.
    const secondRun = await runImporter({
      D1_API_BASE_URL: rrklBridge.baseUrl,
      PROVIDERS_CONFIG: rrklProvidersPath,
      D1_DAILY_WRITE_LIMIT: "50000",
    });
    assert.equal(secondRun.code, 0, `rapid-rail-kl 304 run failed:\n${secondRun.stdout}\n${secondRun.stderr}`);
    assert.match(secondRun.stdout, /Feed unchanged and all 8 files are complete\. Skipping\./);
    assert.equal(rrklFeedRequests.at(-1)?.ifNoneMatch, '"rrkl-v1"');

    await rrklBridge.close();
    rrklBridge = null;

    rrklWorker = await unstable_startWorker({
      config: wranglerConfigPath,
      dev: { persist: rrklPersistDir, remote: false, logLevel: "error" },
    });

    // 1. /data/routes returns AG with updated route_desc and unchanged PH.
    const routesRes = await rrklWorker.fetch("http://local/rapid-rail-kl/data/routes");
    assert.equal(routesRes.status, 200);
    const { data: routes } = await routesRes.json();
    const agRoute = routes.find((r) => r.route_id === "AG");
    const phRoute = routes.find((r) => r.route_id === "PH");
    assert.equal(agRoute?.route_desc, "Ampang ~ Chan Sow Lin");
    assert.equal(phRoute?.route_desc, "Putra Height ~ Sentul Timur");

    // 2. /data/trips reflects updated AG headsigns and untouched PH headsigns.
    const tripsRes = await rrklWorker.fetch("http://local/rapid-rail-kl/data/trips");
    assert.equal(tripsRes.status, 200);
    const { data: trips } = await tripsRes.json();
    assert.equal(trips.find((t) => t.trip_id === "AGL_MonFri_0")?.trip_headsign, "From Ampang to Chan Sow Lin");
    assert.equal(trips.find((t) => t.trip_id === "AGL_MonFri_1")?.trip_headsign, "From Chan Sow Lin to Ampang");
    assert.equal(trips.find((t) => t.trip_id === "SPL_MonFri_0")?.trip_headsign, "From Putra Heights to Sentul Timur");

    // 3. /data/frequencies keeps all AGL_* and SPL_* frequency windows unchanged.
    const freqRes = await rrklWorker.fetch("http://local/rapid-rail-kl/data/frequencies");
    assert.equal(freqRes.status, 200);
    const { data: freqs } = await freqRes.json();
    assert.deepEqual(
      freqs
        .map((f) => ({
          trip_id: f.trip_id.trim(),
          start_time: f.start_time,
          end_time: f.end_time,
          headway_secs: Number(String(f.headway_secs).trim()),
        }))
        .sort((a, b) => a.trip_id.localeCompare(b.trip_id)),
      [
        { trip_id: "AGL_MonFri_0", start_time: "06:00:00", end_time: "09:00:00", headway_secs: 180 },
        { trip_id: "AGL_MonFri_1", start_time: "06:00:00", end_time: "09:00:00", headway_secs: 180 },
        { trip_id: "SPL_MonFri_0", start_time: "06:00:00", end_time: "09:00:00", headway_secs: 180 },
        { trip_id: "SPL_MonFri_1", start_time: "06:00:00", end_time: "09:00:00", headway_secs: 180 },
      ],
    );

    // 4. /data/stop_times verifies every stop & inter-stop delta across all AGL_*_0, AGL_*_1, and SPL_* trips.
    const expectedAg0 = [
      ["AG18", 1, "06:00:00", "06:00:18"],
      ["AG17", 2, "06:02:03", "06:02:21"],
      ["AG16", 3, "06:03:15", "06:03:33"],
      ["AG15", 4, "06:04:43", "06:05:01"],
      ["AG14", 5, "06:06:21", "06:06:39"],
      ["AG13", 6, "06:08:28", "06:08:46"],
      ["AG12", 7, "06:10:09", "06:10:27"],
      ["AG11", 8, "06:11:49", "06:12:07"],
    ];
    const expectedAg1 = [
      ["AG11", 1, "06:00:00", "06:00:18"],
      ["AG12", 2, "06:01:34", "06:01:52"],
      ["AG13", 3, "06:03:18", "06:03:36"],
      ["AG14", 4, "06:05:24", "06:05:42"],
      ["AG15", 5, "06:07:03", "06:07:21"],
      ["AG16", 6, "06:08:33", "06:08:51"],
      ["AG17", 7, "06:09:47", "06:10:05"],
      ["AG18", 8, "06:12:04", "06:12:22"],
    ];
    for (const svc of ["MonFri", "Sat", "Sun"]) {
      const ag0Res = await rrklWorker.fetch(`http://local/rapid-rail-kl/data/stop_times?filter=AGL_${svc}_0@trip_id&sort=stop_sequence`);
      assert.equal(ag0Res.status, 200);
      const { data: ag0Stops } = await ag0Res.json();
      assert.deepEqual(
        ag0Stops.map((s) => [s.stop_id, s.stop_sequence, s.arrival_time, s.departure_time]),
        expectedAg0,
      );

      const ag1Res = await rrklWorker.fetch(`http://local/rapid-rail-kl/data/stop_times?filter=AGL_${svc}_1@trip_id&sort=stop_sequence`);
      assert.equal(ag1Res.status, 200);
      const { data: ag1Stops } = await ag1Res.json();
      assert.deepEqual(
        ag1Stops.map((s) => [s.stop_id, s.stop_sequence, s.arrival_time, s.departure_time]),
        expectedAg1,
      );
    }

    const spl0Res = await rrklWorker.fetch("http://local/rapid-rail-kl/data/stop_times?filter=SPL_MonFri_0@trip_id&sort=stop_sequence");
    assert.equal(spl0Res.status, 200);
    const { data: spl0Stops } = await spl0Res.json();
    assert.equal(spl0Stops.length, 31);
    assert.equal(spl0Stops[0].stop_id, "SP31");
    assert.equal(spl0Stops[0].arrival_time, "06:00:00");
    assert.equal(spl0Stops[30].stop_id, "SP1");
    assert.equal(spl0Stops[30].arrival_time, "06:45:00");

    const spl1Res = await rrklWorker.fetch("http://local/rapid-rail-kl/data/stop_times?filter=SPL_MonFri_1@trip_id&sort=stop_sequence");
    assert.equal(spl1Res.status, 200);
    const { data: spl1Stops } = await spl1Res.json();
    assert.equal(spl1Stops.length, 31);
    assert.equal(spl1Stops[0].stop_id, "SP1");
    assert.equal(spl1Stops[0].arrival_time, "06:00:00");
    assert.equal(spl1Stops[30].stop_id, "SP31");
    assert.equal(spl1Stops[30].arrival_time, "06:45:00");

    // 5. /map (both unfiltered and ?route_id=AG) returns only AG11-AG18 for AG, with shp_AG_0 ending at AG11 and shp_AG_1 starting at AG11, while PH retains SP1-SP31 and full polylines.
    for (const mapPath of ["/rapid-rail-kl/map", "/rapid-rail-kl/map?route_id=AG"]) {
      const mapRes = await rrklWorker.fetch(`http://local${mapPath}`);
      assert.equal(mapRes.status, 200);
      const collection = await mapRes.json();
      assert.equal(collection.type, "FeatureCollection");

      const agStopFeatures = collection.features.filter((f) => f.properties.kind === "stop" && f.properties.route_id === "AG");
      assert.deepEqual(
        agStopFeatures.map((f) => f.properties.stop_id).sort(),
        ["AG11", "AG12", "AG13", "AG14", "AG15", "AG16", "AG17", "AG18"],
      );

      const shpAg0 = collection.features.find((f) => f.properties.kind === "route" && f.properties.shape_id === "shp_AG_0");
      const shpAg1 = collection.features.find((f) => f.properties.kind === "route" && f.properties.shape_id === "shp_AG_1");
      assert.ok(shpAg0 && shpAg1, `missing AG shapes in ${mapPath}`);

      const [ag0EndLon, ag0EndLat] = shpAg0.geometry.coordinates.at(-1);
      const [ag1StartLon, ag1StartLat] = shpAg1.geometry.coordinates[0];
      assert.ok(Math.abs(ag0EndLat - 3.128105) < 1e-4 && Math.abs(ag0EndLon - 101.715637) < 1e-4, `shp_AG_0 must end at AG11, got [${ag0EndLon}, ${ag0EndLat}]`);
      assert.ok(Math.abs(ag1StartLat - 3.128105) < 1e-4 && Math.abs(ag1StartLon - 101.715637) < 1e-4, `shp_AG_1 must start at AG11, got [${ag1StartLon}, ${ag1StartLat}]`);

      if (mapPath === "/rapid-rail-kl/map") {
        const phStopFeatures = collection.features.filter((f) => f.properties.kind === "stop" && f.properties.route_id === "PH");
        assert.equal(phStopFeatures.length, 31, "PH must retain all SP1-SP31 stops");
        assert.ok(phStopFeatures.some((f) => f.properties.stop_id === "SP1"));
        assert.ok(phStopFeatures.some((f) => f.properties.stop_id === "SP31"));

        const shpPh0 = collection.features.find((f) => f.properties.kind === "route" && f.properties.shape_id === "shp_PH_0");
        const shpPh1 = collection.features.find((f) => f.properties.kind === "route" && f.properties.shape_id === "shp_PH_1");
        assert.equal(shpPh0?.geometry.coordinates.length, 3);
        assert.equal(shpPh1?.geometry.coordinates.length, 3);
        assert.deepEqual(shpPh0.geometry.coordinates.at(-1), [101.695217, 3.185897]);
        assert.deepEqual(shpPh1.geometry.coordinates[0], [101.695217, 3.185897]);
      }
    }
  } finally {
    if (rrklWorker) await rrklWorker.dispose();
    if (rrklBridge) await rrklBridge.close();
    if (rrklFeedServer) await new Promise((resolve) => rrklFeedServer.close(resolve));
    fs.rmSync(rrklTempDir, { recursive: true, force: true });
  }
});

test("multi-account import routes ktmb to account 1 and rapid-rail-kl to account 2 in a single importer process", async () => {
  const multiTempDir = fs.mkdtempSync(path.join(os.tmpdir(), "gtfs-multi-account-e2e-"));
  const multiPersistDir = path.join(multiTempDir, "persist");
  const multiProvidersPath = path.join(multiTempDir, "providers.toml");
  const rrklDbId = "00000000-0000-0000-0000-000000000004";
  const ktmbZip = buildKtmbFixtureFeed();
  const rrklZip = buildRapidRailKlFixtureFeed();

  let multiFeedServer;
  let multiBridge;
  try {
    multiFeedServer = http.createServer((req, res) => {
      if (req.url === "/ktmb") {
        res.writeHead(200, { "Content-Type": "application/zip", "Content-Length": ktmbZip.length, ETag: '"ktmb-ma-v1"' });
        res.end(ktmbZip);
        return;
      }
      if (req.url === "/rapid-rail-kl") {
        res.writeHead(200, { "Content-Type": "application/zip", "Content-Length": rrklZip.length, ETag: '"rrkl-ma-v1"' });
        res.end(rrklZip);
        return;
      }
      res.writeHead(404);
      res.end();
    });
    await new Promise((resolve) => multiFeedServer.listen(0, "127.0.0.1", resolve));
    const { port: multiFeedPort } = multiFeedServer.address();

    fs.writeFileSync(
      multiProvidersPath,
      [
        "[[accounts]]",
        'name = "1"',
        'budget_provider = "ktmb"',
        "",
        "[[accounts]]",
        'name = "2"',
        'budget_provider = "rapid-rail-kl"',
        "",
        "[[providers]]",
        'name = "ktmb"',
        'account = "1"',
        "is_active = true",
        `static_url = "http://127.0.0.1:${multiFeedPort}/"`,
        'static_provider = "ktmb"',
        `database_id = "${ktmbDbId}"`,
        "",
        "[[providers]]",
        'name = "rapid-rail-kl"',
        'account = "2"',
        "is_active = true",
        `static_url = "http://127.0.0.1:${multiFeedPort}/"`,
        'static_provider = "rapid-rail-kl"',
        `database_id = "${rrklDbId}"`,
        "",
      ].join("\n"),
      "utf8",
    );

    fs.mkdirSync(multiPersistDir, { recursive: true });
    applyLocalD1Migrations({ configPath: wranglerConfigPath, persistDir: multiPersistDir, bindings: ["DB_KTMB", "DB_RAPID_RAIL_KL"], quiet: true });

    // Bridge enforces strict per-database account isolation: querying a DB under the wrong account returns 404.
    const accountByDatabaseId = new Map([
      [ktmbDbId, "cf-account-one"],
      [rrklDbId, "cf-account-two"],
    ]);
    multiBridge = await startLocalD1Bridge({
      configPath: wranglerConfigPath,
      persistDir: multiPersistDir,
      quiet: true,
      accountByDatabaseId,
    });

    const run = await runImporter({
      CLOUDFLARE_ACCOUNT_ID_1: "cf-account-one",
      CLOUDFLARE_API_TOKEN_1: "cf-token-one",
      CLOUDFLARE_ACCOUNT_ID_2: "cf-account-two",
      CLOUDFLARE_API_TOKEN_2: "cf-token-two",
      D1_API_BASE_URL: multiBridge.baseUrl,
      PROVIDERS_CONFIG: multiProvidersPath,
      D1_DAILY_WRITE_LIMIT: "50000",
    });
    assert.equal(run.code, 0, `multi-account import failed:\n${run.stdout}\n${run.stderr}`);

    const stats = multiBridge.stats();
    assert.equal(stats.errorResponses, 0, "bridge must not observe any cross-account or SQL errors");
    assert.ok((stats.queriesByAccount["cf-account-one"] ?? 0) > 0, "account 1 must receive ktmb D1 queries");
    assert.ok((stats.queriesByAccount["cf-account-two"] ?? 0) > 0, "account 2 must receive rapid-rail-kl D1 queries");

    const ktmbDb = multiBridge.databases.get(ktmbDbId).db;
    const rrklDb = multiBridge.databases.get(rrklDbId).db;

    const ktmbStops = (await ktmbDb.prepare("SELECT COUNT(*) AS cnt FROM stops").all()).results[0].cnt;
    const rrklRoutes = (await rrklDb.prepare("SELECT COUNT(*) AS cnt FROM routes").all()).results[0].cnt;
    const ktmbBudget = (await ktmbDb.prepare('SELECT DAY, Reserved FROM "0_daily_import_budget" WHERE Id = 1').all()).results[0];
    const rrklBudget = (await rrklDb.prepare('SELECT DAY, Reserved FROM "0_daily_import_budget" WHERE Id = 1').all()).results[0];

    assert.equal(ktmbStops, 2);
    assert.equal(rrklRoutes, 2);
    assert.ok(ktmbBudget.DAY.length === 10 && ktmbBudget.Reserved > 0, `account 1 budget must record usage: ${JSON.stringify(ktmbBudget)}`);
    assert.ok(rrklBudget.DAY.length === 10 && rrklBudget.Reserved > 0, `account 2 budget must record usage: ${JSON.stringify(rrklBudget)}`);

    // Also verify scripts/generate-wrangler.sh --account emits isolated single-account Wrangler configs.
    const acc1Config = path.join(multiTempDir, "wrangler.1.toml");
    const acc2Config = path.join(multiTempDir, "wrangler.2.toml");
    execFileSync("bash", ["./scripts/generate-wrangler.sh", "--providers", multiProvidersPath, "--account", "1", "--output", acc1Config], {
      cwd: process.cwd(),
      stdio: "pipe",
    });
    execFileSync("bash", ["./scripts/generate-wrangler.sh", "--providers", multiProvidersPath, "--account", "2", "--output", acc2Config], {
      cwd: process.cwd(),
      stdio: "pipe",
    });
    const acc1Toml = fs.readFileSync(acc1Config, "utf8");
    const acc2Toml = fs.readFileSync(acc2Config, "utf8");
    assert.match(acc1Toml, /binding = "DB_KTMB"/);
    assert.doesNotMatch(acc1Toml, /binding = "DB_RAPID_RAIL_KL"/);
    assert.match(acc2Toml, /binding = "DB_RAPID_RAIL_KL"/);
    assert.doesNotMatch(acc2Toml, /binding = "DB_KTMB"/);
  } finally {
    if (multiBridge) await multiBridge.close();
    if (multiFeedServer) await new Promise((resolve) => multiFeedServer.close(resolve));
    fs.rmSync(multiTempDir, { recursive: true, force: true });
  }
});

test("deploy.sh provisions, migrates, deploys per account without wrangler warnings, skips inactive accounts, and with-cf-secrets.py scopes env", () => {
  const deployDir = fs.mkdtempSync(path.join(os.tmpdir(), "gtfs-deploy-multi-"));
  const stubBinDir = path.join(deployDir, "bin");
  const wranglerLogPath = path.join(deployDir, "wrangler.log");
  try {
    fs.mkdirSync(stubBinDir, { recursive: true });
    fs.mkdirSync(path.join(deployDir, "scripts"), { recursive: true });
    fs.mkdirSync(path.join(deployDir, "migrations", "ktmb"), { recursive: true });
    fs.mkdirSync(path.join(deployDir, "migrations", "rapid-rail-kl"), { recursive: true });
    fs.copyFileSync(path.resolve("scripts/deploy.sh"), path.join(deployDir, "scripts/deploy.sh"));
    fs.copyFileSync(path.resolve("scripts/generate-wrangler.sh"), path.join(deployDir, "scripts/generate-wrangler.sh"));
    fs.copyFileSync(path.resolve("scripts/providers_config.py"), path.join(deployDir, "scripts/providers_config.py"));

    // Stub wrangler CLI that logs account/token + arguments and returns a deterministic UUID on `d1 create`.
    const stubWranglerPath = path.join(stubBinDir, "wrangler");
    fs.writeFileSync(
      stubWranglerPath,
      `#!/bin/bash
set -euo pipefail
echo "ACC=\${CLOUDFLARE_ACCOUNT_ID:-} TOK=\${CLOUDFLARE_API_TOKEN:-} ARGS=$*" >> "${wranglerLogPath}"
if [ "\${1:-}" = "d1" ] && [ "\${2:-}" = "info" ]; then
  exit 1
fi
if [ "\${1:-}" = "d1" ] && [ "\${2:-}" = "list" ]; then
  echo '[]'
  exit 0
fi
if [ "\${1:-}" = "d1" ] && [ "\${2:-}" = "create" ]; then
  echo 'database_id = "11111111-2222-3333-4444-555555555555"'
  exit 0
fi
exit 0
`,
      { mode: 0o755 },
    );

    const deployProvidersPath = path.join(deployDir, "providers.toml");
    fs.writeFileSync(
      deployProvidersPath,
      [
        "[[accounts]]",
        'name = "1"',
        'budget_provider = "ktmb"',
        'worker_url = "https://acc1.workers.dev"',
        "",
        "[[accounts]]",
        'name = "2"',
        'budget_provider = "rapid-rail-kl"',
        'worker_url = "https://acc2.workers.dev"',
        "",
        "[[accounts]]",
        'name = "3"',
        'budget_provider = "mybas-johor"',
        "",
        "[[providers]]",
        'name = "ktmb"',
        'account = "1"',
        "is_active = true",
        'static_url = "https://example.invalid/"',
        'static_provider = "ktmb"',
        'database_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"',
        "",
        "[[providers]]",
        'name = "rapid-rail-kl"',
        'account = "2"',
        "is_active = true",
        'static_url = "https://example.invalid/"',
        'static_provider = "rapid-rail-kl"',
        'database_id = ""',
        "",
        "[[providers]]",
        'name = "mybas-johor"',
        'account = "3"',
        "is_active = false",
        'static_url = "https://example.invalid/"',
        'static_provider = "mybas-johor"',
        'database_id = ""',
        "",
      ].join("\n"),
      "utf8",
    );

    const baseEnv = {
      ...process.env,
      PATH: `${stubBinDir}:${process.env.PATH}`,
      D1_MAX_DATABASES: "10",
      CLOUDFLARE_ACCOUNT_ID_1: "id-acc-1",
      CLOUDFLARE_API_TOKEN_1: "tok-acc-1",
      CLOUDFLARE_ACCOUNT_ID_2: "id-acc-2",
      CLOUDFLARE_API_TOKEN_2: "tok-acc-2",
    };

    // 1. Default run with no --account flag: deploys accounts 1 & 2, provisions account 2's DB (with omitted max_databases),
    // skips inactive account 3 without requiring account 3 secrets, and prints both deployed Worker URLs.
    const fullOutput = execFileSync("bash", ["./scripts/deploy.sh"], { cwd: deployDir, env: baseEnv, encoding: "utf8" });
    assert.match(fullOutput, /Skipping account '3': no active providers assigned/);
    assert.match(fullOutput, /https:\/\/acc1\.workers\.dev/);
    assert.match(fullOutput, /https:\/\/acc2\.workers\.dev/);

    const updatedProviders = fs.readFileSync(deployProvidersPath, "utf8");
    assert.match(updatedProviders, /database_id = "11111111-2222-3333-4444-555555555555"/);

    const logLines = fs.readFileSync(wranglerLogPath, "utf8").trim().split("\n");
    assert.ok(logLines.some((l) => l.startsWith("ACC=id-acc-1 TOK=tok-acc-1 ARGS=d1 migrations apply DB_KTMB --remote --config ")));
    assert.ok(logLines.some((l) => l.startsWith("ACC=id-acc-1 TOK=tok-acc-1 ARGS=deploy --config ")));
    assert.ok(logLines.some((l) => l.startsWith("ACC=id-acc-2 TOK=tok-acc-2 ARGS=d1 create gtfs-rapid-rail-kl-db-")));
    assert.ok(logLines.some((l) => l.startsWith("ACC=id-acc-2 TOK=tok-acc-2 ARGS=d1 migrations apply DB_RAPID_RAIL_KL --remote --config ")));
    assert.ok(logLines.some((l) => l.startsWith("ACC=id-acc-2 TOK=tok-acc-2 ARGS=deploy --config ")));

    // No ephemeral .wrangler-account-*.toml files should remain after deploy.
    const leftovers = fs.readdirSync(deployDir).filter((name) => name.startsWith(".wrangler-account-"));
    assert.deepEqual(leftovers, []);

    // 2. --deploy-only --account 2 deploys only account 2 without requiring D1_MAX_DATABASES or running migrations.
    fs.writeFileSync(wranglerLogPath, "", "utf8");
    const deployOnlyEnv = { ...baseEnv };
    delete deployOnlyEnv.D1_MAX_DATABASES;
    execFileSync("bash", ["./scripts/deploy.sh", "--deploy-only", "--account", "2"], { cwd: deployDir, env: deployOnlyEnv, encoding: "utf8" });
    const deployOnlyLines = fs.readFileSync(wranglerLogPath, "utf8").trim().split("\n");
    assert.equal(deployOnlyLines.length, 1);
    assert.ok(deployOnlyLines[0].startsWith("ACC=id-acc-2 TOK=tok-acc-2 ARGS=deploy --config "));

    // 3. scripts/with-cf-secrets.py forwards only CLOUDFLARE_* keys and strips SECRETS_JSON + unrelated secrets.
    const scopedOut = execFileSync(
      "python3",
      [
        path.resolve("scripts/with-cf-secrets.py"),
        "--",
        "python3",
        "-c",
        "import json, os; print(json.dumps({k: os.environ.get(k) for k in ['CLOUDFLARE_ACCOUNT_ID_1', 'CLOUDFLARE_API_TOKEN_2', 'UNRELATED_SECRET', 'SECRETS_JSON']}))",
      ],
      {
        cwd: process.cwd(),
        env: {
          ...process.env,
          SECRETS_JSON: JSON.stringify({
            CLOUDFLARE_ACCOUNT_ID_1: "secret-id-1",
            CLOUDFLARE_API_TOKEN_2: "secret-tok-2",
            UNRELATED_SECRET: "must-not-leak",
          }),
        },
        encoding: "utf8",
      },
    );
    const jsonLine = scopedOut.trim().split("\n").at(-1);
    assert.deepEqual(JSON.parse(jsonLine), {
      CLOUDFLARE_ACCOUNT_ID_1: "secret-id-1",
      CLOUDFLARE_API_TOKEN_2: "secret-tok-2",
      UNRELATED_SECRET: null,
      SECRETS_JSON: null,
    });

    // 4. deploy.sh rejects providers.toml when even an inactive provider references an unknown account.
    fs.writeFileSync(
      deployProvidersPath,
      updatedProviders.replace('account = "3"', 'account = "typo-account"'),
      "utf8",
    );
    assert.throws(
      () => execFileSync("bash", ["./scripts/deploy.sh", "--deploy-only", "--account", "2"], { cwd: deployDir, env: deployOnlyEnv, stdio: "pipe" }),
      /references missing or unknown account 'typo-account'/,
    );
  } finally {
    fs.rmSync(deployDir, { recursive: true, force: true });
  }
});
