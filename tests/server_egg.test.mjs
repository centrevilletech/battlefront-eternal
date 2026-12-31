// node --test tests/server_egg.test.mjs (Linux, Node 22.15+).
// Use a local signed channel and disposable executable fixtures. No game
// assets, distribution credentials, live server or internet are involved.
import assert from "node:assert/strict";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { zstdCompressSync, zstdDecompressSync } from "node:zlib";
import { setTimeout as sleep } from "node:timers/promises";
import { Egg } from "../build/native/host-runtime/update/egg.js";
import { waitHealthy } from "../build/native/host-runtime/update/server.js";
import { platformKey } from "../build/native/host-runtime/update/state.js";

const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");
const { privateKey, publicKey } = generateKeyPairSync("ed25519");
const keys = { test: publicKey.export({ type: "spki", format: "der" }).toString("base64") };

const server = `#!/usr/bin/env python3
import json, os, signal, sys, time
from pathlib import Path
state, data = Path(os.environ["BFE_STATE_DIR"]), Path(os.environ["BFE_DATA_DIR"])
assert "STEAM_PASS" not in os.environ
if sys.argv[1] == "--admin":
    cmd = json.loads(sys.argv[2])
    if cmd["action"] == "stop-if-empty":
        (state/"checked").touch()
    if (state/"unknown").exists():
        print("{}")
        sys.exit()
    if (state/"unavailable").exists():
        sys.exit(2)
    idle = not (state/"occupied").exists()
    if cmd["action"] == "stop-if-empty" and idle:
        os.kill(cmd["pid"], signal.SIGTERM)
    print(json.dumps({"ok":True, "idle":idle}))
elif sys.argv[1] == "--check-content":
    assert json.loads((state/"config.json").read_text())["rotation"]
    assert (data/"ready").exists()
    if (data/"bad").exists():
        sys.exit("invalid playlist")
elif sys.argv[1] == "--contract":
    print('{"schema":1}')
elif sys.argv[1] == "--serve":
    (state/"started").write_text(str(os.getpid()))
    while True: time.sleep(1)
else: sys.exit(3)
`;

const prepare = `
from pathlib import Path
import json, os, sys
args = sys.argv
if args[1] == "families" and "TEST_DISCOVERY" in os.environ:
    os.execv(sys.executable, [sys.executable, os.environ["TEST_DISCOVERY"], *args[1:]])
data = Path(args[args.index("--data")+1])
if args[1] == "check":
    sys.exit(int(not (data/"ready").exists()))
retail = Path(args[args.index("--game")+1])
families = (retail/"families").read_text()
if args[1] == "families":
    print(families)
    sys.exit()
assert args[1] == "prepare" and Path(args[args.index("--server")+1]).is_file()
assert not (data/"ready").exists()
if (retail/"pause").exists():
    import time
    (data/"preparing").touch()
    time.sleep(60)
if (retail/"fail").exists():
    sys.exit("preparation failed")
if (retail/"invalid").exists():
    (data/"bad").touch()
for family in families.split(","):
    receipt = data/(".prepare.json" if family == "swbf1" else "swbf2/.content/.prepare-swbf2.json")
    receipt.parent.mkdir(parents=True, exist_ok=True)
    receipt.write_text(json.dumps({"failed":[], "skipped":[]}))
(data/"ready").touch()
`;

function release(number, generation = 1, withLauncher = true) {
  const version = `0.1.0-preview.${number}`;
  const content = {
    "resources/host-runtime/server/src/main.js": "// launcher",
    "resources/host-runtime/server/bfeserver": server + `# version ${number}\n`,
    "resources/host-runtime/update/egg.js": "// next launcher",
    "resources/toolchain/python/bin/python3": '#!/bin/sh\nexec python3 "$@"\n',
    "resources/tools/prepare.py": "# fixture",
    "resources/tools/prepare_server.py": prepare + `# generation ${generation}\n`,
  };
  if (!withLauncher) delete content["resources/host-runtime/update/egg.js"];
  const blobs = new Map();
  const files = Object.entries(content).map(([name, text]) => {
    const bytes = Buffer.from(text), zipped = zstdCompressSync(bytes);
    const sha256 = sha(bytes);
    blobs.set(sha256, zipped);
    return { path: name, size: bytes.length, mode: text.startsWith("#!") ? 0o755 : 0o644, zsize: zipped.length, sha256 };
  });
  const platform = platformKey(), executable = files[0].path;
  const manifest = zstdCompressSync(Buffer.from(JSON.stringify({ schema: 1, platform, version, executable, files })));
  const payload = Buffer.from(JSON.stringify({
    schema: 1, channel: "development-preview", version, release_id: String(number),
    platforms: { [platform]: { manifest: "tree.zst", sha256: sha(manifest) } },
  }));
  const envelope = { key: "test", payload: payload.toString("base64"), signature: sign(null, payload, privateKey).toString("base64") };
  return { version, blobs, manifest, envelope };
}

function fixture(t, families = "swbf1") {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "egg server "));
  const state = path.join(home, "bfe-state"), retail = path.join(home, "retail");
  fs.mkdirSync(retail);
  fs.writeFileSync(path.join(retail, "families"), families);
  const ctx = { home, state, retail, feed: release(1), requests: 0, tick: 0 };
  const fetchImpl = async (url) => {
    const name = path.basename(url);
    if (name === "healthz") {
      if (ctx.noHealth) throw Error("status unavailable");
      if (ctx.failStart === ctx.egg.running.pair.version) {
        return Response.json({ status: "fault", error: "bad build" }, { status: 503 });
      }
      const file = path.join(state, "started");
      if (!fs.existsSync(file) || +fs.readFileSync(file) !== ctx.egg.running.child.pid) return new Response(null, { status: 503 });
      return Response.json({ ok: true, status: "running", tick: ++ctx.tick, multiplayerReady: true, networkContract: { schema: 1 } });
    }
    ctx.requests++;
    if (ctx.offline) throw Error("offline");
    if (name === "development-preview.json") return Response.json(ctx.feed.envelope);
    if (name === "tree.zst") {
      ctx.onDownload?.();
      return new Response(ctx.feed.manifest);
    }
    const blob = ctx.feed.blobs.get(name.split(".")[0]);
    assert(blob, url);
    return new Response(blob);
  };
  ctx.boot = (overrides = {}) => {
    const env = { PATH: process.env.PATH, SERVER_PORT: "18450", STEAM_PASS: "fixture", ...overrides };
    ctx.egg = new Egg({ home, keys, env, fetchImpl, healthTimeoutMs: 6000, intervalMs: 50 });
    return ctx.egg;
  };
  ctx.boot();
  t.after(async () => {
    ctx.egg.stop();
    await ctx.egg.running?.exited;
    fs.rmSync(home, { recursive: true, force: true });
  });
  return ctx;
}

test("first boot, no-op polling, offline restart and same-version repair preserve settings and mods", async (t) => {
  const ctx = fixture(t, "swbf1,swbf2");
  const { egg, state } = ctx;
  assert.equal(await egg.maintain(), "updated");
  const current = egg.pairs.current;
  const { data } = egg.files(current);
  assert(fs.existsSync(path.join(data, "swbf2/.content/.prepare-swbf2.json")));
  const config = path.join(state, "config.json");
  const settings = JSON.parse(fs.readFileSync(config));
  assert.deepEqual(settings.rotation, ["swbf1/nab2:rep:conquest", "swbf2/tat2:gcw:eli"]);
  assert.equal(settings.gamePort, 18450);
  assert.notEqual(egg.env.PORT, "18450");
  fs.writeFileSync(config, JSON.stringify({ ...settings, name: "Local settings" }));
  fs.writeFileSync(path.join(data, "mods", "example"), "installed");
  const pid = egg.running.child.pid;
  assert.equal(await egg.maintain(), "current");
  assert.equal(egg.running.child.pid, pid);
  egg.stop();
  await egg.running.exited;
  ctx.offline = true;
  const next = ctx.boot();
  assert.equal(await next.maintain(), "started");
  assert.deepEqual(next.pairs.current, current);
  fs.unlinkSync(path.join(data, "ready"));
  assert.equal(await next.maintain(), "updated");
  const replacement = next.files(next.pairs.current).data;
  assert.notEqual(data, replacement);
  assert.equal(fs.readFileSync(path.join(replacement, "mods", "example"), "utf8"), "installed");
  assert.equal(JSON.parse(fs.readFileSync(config)).name, "Local settings");
});

test("unknown occupancy, busy server and late join defer all disruptive work", async (t) => {
  const ctx = fixture(t);
  const { egg, state } = ctx;
  await egg.maintain();
  const pid = egg.running.child.pid, checks = ctx.requests;
  ctx.feed = release(2, 2);
  for (const file of ["unknown", "occupied", "unavailable"]) {
    const marker = path.join(state, file);
    fs.writeFileSync(marker, "");
    if (file === "unavailable") await assert.rejects(egg.maintain());
    else assert.equal(await egg.maintain(), "busy");
    assert.equal(egg.running.child.pid, pid);
    fs.unlinkSync(marker);
  }
  assert.equal(ctx.requests, checks);
  ctx.onDownload = () => fs.writeFileSync(path.join(state, "occupied"), "");
  assert.equal(await egg.maintain(), "busy");
  assert.equal(egg.running.child.pid, pid);
  assert.equal(fs.readdirSync(egg.root).filter((file) => file.startsWith("library-")).length, 1);
  fs.unlinkSync(path.join(state, "occupied"));
  ctx.onDownload = null;
  assert.equal(await egg.maintain(), "updated");
  assert.notEqual(egg.running.child.pid, pid);
  assert.equal(egg.pairs.current.version, ctx.feed.version);
  assert.notEqual(egg.pairs.current.library, egg.pairs.previous.library);
  assert.equal(await egg.maintain(), "current");
});

test("a startup health timeout cannot evict players or treat unknown occupancy as empty", async (t) => {
  const ctx = fixture(t);
  const { egg, state } = ctx;
  const checked = path.join(state, "checked");
  egg.healthTimeoutMs = 1500;
  ctx.noHealth = true;
  fs.writeFileSync(path.join(state, "unknown"), "");
  const starting = egg.maintain();
  await until(() => fs.existsSync(checked));
  const pid = egg.running.child.pid;
  assert(!fs.existsSync(egg.record));
  fs.writeFileSync(path.join(state, "occupied"), "");
  fs.unlinkSync(path.join(state, "unknown"));
  fs.unlinkSync(checked);
  await until(() => fs.existsSync(checked));
  ctx.noHealth = false;
  assert.equal(await starting, "updated");
  assert.equal(egg.running.child.pid, pid);
  assert.equal(await egg.maintain(), "busy");
});

test("reject bad downloads, restore after failed preparation or startup, then recover on retry", async (t) => {
  const ctx = fixture(t, "swbf2");
  const { egg, retail } = ctx;
  await egg.maintain();
  const lastGood = egg.pairs.current, pid = egg.running.child.pid;
  ctx.feed = release(2);
  ctx.feed.manifest = Buffer.from("corrupt");
  assert.equal(await egg.maintain(), "current");
  assert.equal(egg.running.child.pid, pid);
  ctx.feed = release(2);
  ctx.feed.envelope.signature = "";
  assert.equal(await egg.maintain(), "current");
  assert.equal(egg.running.child.pid, pid);
  ctx.feed = release(2, 2, false);
  assert.equal(await egg.maintain(), "current");
  assert.equal(egg.running.child.pid, pid);
  ctx.feed = release(3);
  for (const [file, reason] of [["fail", /Preparation failed/], ["invalid", /invalid playlist/]]) {
    fs.writeFileSync(path.join(retail, file), "");
    await assert.rejects(egg.maintain(), reason);
    assert.deepEqual(egg.running.pair, lastGood);
    assert.deepEqual(JSON.parse(fs.readFileSync(egg.record)).current, lastGood);
    fs.unlinkSync(path.join(retail, file));
  }
  ctx.failStart = ctx.feed.version;
  await assert.rejects(egg.maintain(), /bad build/);
  assert.deepEqual(egg.running.pair, lastGood);
  assert.deepEqual(fs.readdirSync(egg.root).filter((file) => file.startsWith("library-")), [lastGood.library]);
  // Three failed attempts set the release aside: no more outages, and no
  // more downloads of it, until a newer one or the next day.
  ctx.failStart = null;
  const restored = egg.running.child.pid, asked = ctx.requests;
  assert.equal(await egg.maintain(), "current");
  assert.equal(egg.running.child.pid, restored);
  assert.equal(ctx.requests, asked + 1);
  egg.attempt = { ...egg.attempt, at: Date.now() - 25 * 3600 * 1000 };
  assert.equal(await egg.maintain(), "updated");
  assert.equal(egg.attempt, null);
  assert.deepEqual(egg.pairs.previous, lastGood);
  assert.equal(egg.pairs.current.version, ctx.feed.version);
  assert(fs.existsSync(egg.files(lastGood).data));
});

function seed(ctx) {
  const dir = path.join(ctx.egg.root, "versions", ctx.feed.version);
  const tree = JSON.parse(zstdDecompressSync(ctx.feed.manifest));
  for (const file of tree.files) {
    const dest = path.join(dir, file.path);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.writeFileSync(dest, zstdDecompressSync(ctx.feed.blobs.get(file.sha256)), { mode: file.mode });
  }
  fs.writeFileSync(path.join(dir, "resources/bfe-tree.json"), JSON.stringify(tree));
  fs.writeFileSync(path.join(dir, ".bfe-install.json"), JSON.stringify({ seed: true, version: tree.version, executable: tree.executable }));
}

async function until(predicate) {
  for (let attempt = 0; attempt < 500; attempt++) {
    if (predicate()) return;
    await sleep(25);
  }
  assert.fail("Timed out waiting for the egg");
}

function installGame(folder, archive) {
  const dir = path.join(folder, "GameData/Data/_lvl_pc");
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, archive), "");
}

const discovery = path.resolve("tools/prepare_server.py");

for (const setting of [".", "./", "", "retail"]) {
  test(`retail setting '${setting}' finds nested uploads on boot and on an empty server repair`, async (t) => {
    const ctx = fixture(t, "swbf1,swbf2");
    installGame(path.join(ctx.retail, "First Game"), "mission.lvl");
    installGame(path.join(ctx.retail, "Second Game"), "ingame.lvl");
    const legacy = path.join(ctx.home, "prepared");
    fs.mkdirSync(legacy);
    fs.writeFileSync(path.join(legacy, ".prepare.json"), "{}");
    fs.writeFileSync(path.join(legacy, "ready"), "");
    const egg = ctx.boot({ BFE_RETAIL_DIR: setting, BFE_DATA_DIR: "prepared", TEST_DISCOVERY: discovery });
    await egg.maintain();
    assert.equal(egg.pairs.current.families, "swbf1,swbf2");
    assert.equal(egg.pairs.current.library, "legacy");
    ctx.feed = release(2, 2);
    assert.equal(await egg.maintain(), "updated");
    assert.notEqual(egg.pairs.current.library, "legacy");
    assert.equal(await egg.maintain(), "current");
  });
}

test("the server root by its full path finds nested uploads like a dot", async (t) => {
  const ctx = fixture(t, "swbf1,swbf2");
  installGame(path.join(ctx.retail, "First Game"), "mission.lvl");
  installGame(path.join(ctx.retail, "Second Game"), "ingame.lvl");
  const legacy = path.join(ctx.home, "prepared");
  fs.mkdirSync(legacy);
  fs.writeFileSync(path.join(legacy, ".prepare.json"), "{}");
  fs.writeFileSync(path.join(legacy, "ready"), "");
  const egg = ctx.boot({ BFE_RETAIL_DIR: ctx.home, BFE_DATA_DIR: "prepared", TEST_DISCOVERY: discovery });
  await egg.maintain();
  assert.equal(egg.pairs.current.families, "swbf1,swbf2");
  assert.equal(egg.pairs.current.library, "legacy");
  ctx.feed = release(2, 2);
  assert.equal(await egg.maintain(), "updated");
  assert.notEqual(egg.pairs.current.library, "legacy");
  assert.equal(await egg.maintain(), "current");
});

test("a dot respects an existing installation above retail", async (t) => {
  const ctx = fixture(t, "swbf2");
  installGame(path.join(ctx.retail, "Second Game"), "ingame.lvl");
  installGame(path.join(ctx.home, "First Game"), "mission.lvl");
  fs.writeFileSync(path.join(ctx.home, "families"), "swbf1");
  const egg = ctx.boot({ BFE_RETAIL_DIR: ".", TEST_DISCOVERY: discovery });
  await egg.maintain();
  assert.equal(egg.pairs.current.families, "swbf1");
});

test("a dot does not bypass duplicate installations or follow a linked fallback", async (t) => {
  const ctx = fixture(t, "swbf2");
  installGame(path.join(ctx.retail, "Second Game"), "ingame.lvl");
  const egg = ctx.boot({ BFE_RETAIL_DIR: ".", TEST_DISCOVERY: discovery });
  fs.renameSync(ctx.retail, ctx.retail + "-linked");
  fs.symlinkSync(ctx.retail + "-linked", ctx.retail);
  await assert.rejects(egg.maintain(), /No installation/);
  fs.unlinkSync(ctx.retail);
  fs.renameSync(ctx.retail + "-linked", ctx.retail);
  installGame(path.join(ctx.home, "First Game"), "mission.lvl");
  installGame(path.join(ctx.home, "Duplicate"), "mission.lvl");
  await assert.rejects(egg.maintain(), /Multiple/);
});

test("a custom folder is never redirected to retail", async (t) => {
  const ctx = fixture(t);
  const custom = ctx.boot({ BFE_RETAIL_DIR: "custom", TEST_DISCOVERY: discovery });
  await assert.rejects(custom.maintain(), (error) => {
    assert(error.message.includes(path.join(ctx.home, "custom")));
    assert.match(error.message, /BFE_RETAIL_DIR=retail/);
    return true;
  });
  const folder = path.join(ctx.home, "custom");
  installGame(path.join(folder, "retail", "Too Deep"), "mission.lvl");
  await assert.rejects(custom.maintain(), /No installation/);
  installGame(folder, "ingame.lvl");
  fs.writeFileSync(path.join(folder, "families"), "swbf2");
  await custom.maintain();
  assert.equal(custom.pairs.current.families, "swbf2");
});

test("a pinned, offline seed adopts the existing prepared folder and refuses a repair without retail files", async (t) => {
  const ctx = fixture(t, "swbf2");
  seed(ctx);
  const legacy = path.join(ctx.home, "prepared");
  fs.mkdirSync(legacy);
  fs.writeFileSync(path.join(legacy, ".prepare-swbf2.json"), "{}");
  fs.writeFileSync(path.join(legacy, "ready"), "");
  fs.renameSync(ctx.retail, ctx.retail + "-offline");
  fs.mkdirSync(ctx.retail);
  const egg = ctx.boot({ BFE_AUTO_UPDATE: "0" });
  ctx.feed = release(2);
  await egg.maintain();
  assert.equal(egg.pairs.current.library, "legacy");
  assert.equal(egg.pairs.current.families, "swbf2");
  assert.equal(egg.pairs.current.version, "0.1.0-preview.1");
  assert.deepEqual(JSON.parse(fs.readFileSync(path.join(ctx.state, "config.json"))).rotation, ["swbf2/tat2:gcw:eli"]);
  const pid = egg.running.child.pid;
  fs.rmdirSync(ctx.retail);
  fs.unlinkSync(path.join(legacy, "ready"));
  await assert.rejects(egg.maintain(), /Supply the owned installation/);
  assert.equal(egg.running.child.pid, pid);
  fs.renameSync(ctx.retail + "-offline", ctx.retail);
  assert.equal(await egg.maintain(), "updated");
  assert.equal(ctx.requests, 0);
  assert.equal(egg.pairs.current.version, "0.1.0-preview.1");
  assert(fs.existsSync(path.join(legacy, ".prepare-swbf2.json")));
});

test("an interrupted preparation stops its workers and the foreground loop recovers and updates unattended", async (t) => {
  const ctx = fixture(t);
  seed(ctx);
  const { egg, retail } = ctx;
  const partial = path.join(egg.root, "versions/.staging-0.1.0-preview.2-12-0123abcd");
  fs.mkdirSync(partial);
  fs.writeFileSync(path.join(retail, "pause"), "");
  const start = egg.run();
  await until(() => fs.readdirSync(egg.root).some((name) => fs.existsSync(path.join(egg.root, name, "preparing"))));
  egg.stop();
  assert.equal(await start, 0);
  assert(!fs.existsSync(egg.record));
  assert(!fs.existsSync(partial));
  fs.unlinkSync(path.join(retail, "pause"));
  const next = ctx.boot();
  const active = next.run();
  await until(() => next.pairs.current?.version === ctx.feed.version);
  const library = next.pairs.current.library;
  ctx.feed = release(2);
  await until(() => next.pairs.current.version === ctx.feed.version);
  assert.equal(next.pairs.current.library, library, "2004 data can be reused when only the binary changes");
  assert.equal(next.pairs.previous.version, "0.1.0-preview.1");
  next.stop();
  await active;
});

test("a start after a killed preparation runs the working server before trying again", async (t) => {
  const ctx = fixture(t);
  await ctx.egg.maintain();
  const good = ctx.egg.pairs.current;
  ctx.feed = release(2, 2);
  const pause = path.join(ctx.retail, "pause");
  fs.writeFileSync(pause, "");
  const cut = ctx.egg.maintain().catch(() => {});
  await until(() => fs.readdirSync(ctx.egg.root).some((name) => fs.existsSync(path.join(ctx.egg.root, name, "preparing"))));
  const killed = ctx.egg.attempt;
  assert.equal(killed.count, 1);
  ctx.egg.stop();
  await cut;
  assert.equal(ctx.egg.attempt.count, 0, "a panel stop is not the release's failure");
  ctx.egg.attempt = killed;
  const next = ctx.boot();
  assert.equal(await next.maintain(), "started");
  assert.deepEqual(next.running.pair, good);
  fs.unlinkSync(pause);
  assert.equal(await next.maintain(), "updated");
  assert.equal(next.pairs.current.version, ctx.feed.version);
});

test("a game whose retail files are gone keeps its prepared battles", async (t) => {
  const ctx = fixture(t, "swbf1,swbf2");
  const { egg } = ctx;
  await egg.maintain();
  const pair = egg.pairs.current, pid = egg.running.child.pid;
  fs.writeFileSync(path.join(ctx.retail, "families"), "swbf1");
  assert.equal(await egg.maintain(), "current");
  ctx.feed = release(2, 2);
  await assert.rejects(egg.maintain(), /Supply the owned installation/);
  assert.equal(egg.running.child.pid, pid);
  assert.deepEqual(egg.pairs.current, pair);
  // Once the rotation no longer plays that game, its data can go.
  const file = path.join(ctx.state, "config.json");
  fs.writeFileSync(file, JSON.stringify({ ...JSON.parse(fs.readFileSync(file)), rotation: ["swbf1/nab2:rep:conquest"] }));
  assert.equal(await egg.maintain(), "updated");
  assert.equal(egg.pairs.current.families, "swbf1");
});

test("a broken cold start restores the previous healthy pair and keeps that choice across restarts", async (t) => {
  const ctx = fixture(t);
  await ctx.egg.maintain();
  const good = ctx.egg.pairs.current;
  ctx.feed = release(2, 2);
  await ctx.egg.maintain();
  const bad = ctx.egg.pairs.current;
  assert.notEqual(good.library, bad.library);
  ctx.egg.stop();
  await ctx.egg.running.exited;

  ctx.offline = true;
  ctx.failStart = bad.version;
  const fallback = ctx.boot();
  await assert.rejects(fallback.maintain(), /bad build/);
  assert.deepEqual(fallback.running.pair, good);
  assert.deepEqual(JSON.parse(fs.readFileSync(fallback.record)).current, good);
  assert.equal(await fallback.maintain(), "current");
  assert(!fs.existsSync(fallback.files(bad).data));
  assert(fs.existsSync(path.join(fallback.root, "launcher.js")));
  fallback.stop();
  await fallback.running.exited;
  assert.equal(await ctx.boot().maintain(), "started");
  assert.deepEqual(ctx.egg.running.pair, good);
});

test("waitHealthy accepts a live server waiting for players and still rejects a hung server", async () => {
  const contract = { schema: 1 };
  const config = { health: "http://127.0.0.1:18450/healthz", healthTimeoutMs: 120 };
  let liveTick = 0;
  const healthy = await waitHealthy({
    config,
    contract,
    pauseMs: 10,
    fetchImpl: async () => Response.json({
      ok: true,
      status: "running",
      tick: (liveTick += 60),
      waitingForPlayers: true,
      multiplayerReady: true,
      networkContract: contract,
    }),
  });
  assert.equal(healthy.waitingForPlayers, true);
  assert.equal(healthy.tick, 120);

  for (const [label, payload] of [
    ["hung while waiting at tick 0", { ok: true, status: "running", tick: 0, waitingForPlayers: true, multiplayerReady: true, networkContract: contract }],
    ["hung while waiting at nonzero tick", { ok: true, status: "running", tick: 60, waitingForPlayers: true, multiplayerReady: true, networkContract: contract }],
    ["hung while running", { ok: true, status: "running", tick: 42, waitingForPlayers: false, multiplayerReady: true, networkContract: contract }],
  ]) {
    await assert.rejects(
      () => waitHealthy({ config, contract, pauseMs: 10, fetchImpl: async () => Response.json(payload) }),
      (error) => error.code === "HEALTH_TIMEOUT",
      label,
    );
  }
});

test("waitHealthy needs fresh progress after loading, a reset or a tick wrap", async () => {
  const contract = { schema: 1 };
  const config = { health: "http://127.0.0.1:18450/healthz", healthTimeoutMs: 2000 };
  // Older servers have no waitingForPlayers field.
  const running = (tick) => ({ ok: true, status: "running", tick, multiplayerReady: true, networkContract: contract });
  for (const samples of [
    [running(1), { status: "loading" }, running(20), running(21)],
    [running(1), running("2"), running(20), running(21)],
    [running(100), running(0), running(21)],
    [running(0xffff_ffff), running(0), running(21)],
  ]) {
    const result = await waitHealthy({
      config, contract, pauseMs: 1,
      fetchImpl: async () => Response.json(samples.shift()),
    });
    assert.equal(result.tick, 21);
  }
});
