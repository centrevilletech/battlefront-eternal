// One foreground process for a Pelican or Pterodactyl container. Only the
// healthy binary/library pair is committed, so an interrupted update can
// always start from the last good pair. See docs/server-updates.md.
import { spawn, execFile } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import { fetchRelease } from "./feed.js";
import { readTextFile } from "./fs.js";
import { UPDATE_KEYS } from "./keys.js";
import { installedVersions, platformKey, versionsDir } from "./state.js";
import { isNewer, parseVersion } from "./version.js";
import { DEFAULTS, RUNTIME, dataKey, installServer, runPreparation, waitHealthy } from "./server.js";

const exec = promisify(execFile);
const log = (message) => console.log(`bfeserver-egg: ${message}`);
const mkdir = (dir) => fs.mkdirSync(dir, { recursive: true });
const interval = 5 * 60 * 1000;
// Each attempt takes an empty server offline. A release that keeps failing
// is left alone for a day, or until a newer one.
const MAX_ATTEMPTS = 3, SET_ASIDE_MS = 24 * 3600 * 1000;

function readPairs(file) {
  if (!fs.existsSync(file)) return {};
  const state = JSON.parse(readTextFile(file));
  for (const pair of [state.current, state.previous]) {
    if (pair && (!parseVersion(pair.version) || !/^(legacy|library-[a-zA-Z0-9]{6})$/.test(pair.library))) {
      throw Error(`Invalid release or library in ${file}`);
    }
  }
  return state;
}

// An operator can migrate an already prepared library before mounting the
// retail source. Leave the actual compatibility check to the release's tools.
function preparedFamilies(data) {
  const has = (file) => fs.existsSync(path.join(data, file));
  const families = [];
  if (has(".prepare.json")) families.push("swbf1");
  if (has("swbf2/.content/.prepare-swbf2.json") || has(".prepare-swbf2.json")) families.push("swbf2");
  return families.join(",");
}

// The games a saved rotation plays (an entry without a prefix is the first).
function playedFamilies(dir) {
  try {
    const { rotation } = JSON.parse(readTextFile(path.join(dir, "config.json")));
    return new Set(rotation.map((entry) => (entry.startsWith("swbf2/") ? "swbf2" : "swbf1")));
  } catch { return new Set(); }
}

// Never replace the operator's configuration. The panel's allocation also
// reaches bfeserver via BFE_GAME_PORT when config.json predates the egg.
function configure(dir, families, env) {
  const file = path.join(dir, "config.json");
  if (fs.existsSync(file)) return;
  const rotation = [];
  if (families.includes("swbf1")) rotation.push("swbf1/nab2:rep:conquest");
  if (families.includes("swbf2")) rotation.push("swbf2/tat2:gcw:eli");
  if (!rotation.length) throw Error("No game found. Upload an owned GameData folder under game/ or select the retail directory.");
  const config = {
    name: env.SERVER_NAME || "Battlefront Eternal server", maxPlayers: Number(env.MAX_PLAYERS || 64),
    gamePort: Number(env.SERVER_PORT || 18451), rotation, discovery: false, onlineNoticeAccepted: false,
  };
  fs.writeFileSync(file, JSON.stringify(config, null, 2) + "\n", { flag: "wx" });
}

export class Egg {
  constructor({ home = process.cwd(), env = process.env, fetchImpl = fetch, keys = UPDATE_KEYS,
    healthTimeoutMs = DEFAULTS.healthTimeoutMs, intervalMs = interval } = {}) {
    this.root = path.join(home, "bfe-managed");
    this.stateDir = path.resolve(home, env.BFE_STATE_DIR || "bfe-state");
    this.home = home;
    this.legacy = path.resolve(home, env.BFE_DATA_DIR || (fs.existsSync(path.join(home, "prepared")) ? "prepared" : "bfe-data"));
    this.record = path.join(this.root, "active.json");
    this.pairs = readPairs(this.record);
    this.keys = keys;
    this.fetchImpl = fetchImpl;
    this.healthTimeoutMs = healthTimeoutMs;
    this.intervalMs = intervalMs;
    this.abort = new AbortController();
    this.signal = this.abort.signal;
    this.env = { ...env, BFE_STATE_DIR: this.stateDir, PYTHONDONTWRITEBYTECODE: "1" };
    if (env.SERVER_PORT) this.env.BFE_GAME_PORT = env.SERVER_PORT;
    // Loopback only. The game allocation carries UDP play and TCP /info.
    this.env.PORT = this.env.BFE_GAME_PORT === "18450" ? "18451" : "18450";
    for (const key of ["STEAM_USER", "STEAM_PASS", "STEAM_AUTH"]) delete this.env[key];
    mkdir(this.root);
    mkdir(this.stateDir);
  }

  get retail() {
    // An upload or a mounted game folder can arrive after the panel starts.
    const fallback = fs.existsSync(path.join(this.home, "retail")) ? "retail" : "game";
    return path.resolve(this.home, this.env.BFE_RETAIL_DIR || fallback);
  }

  // Written before the working server stops, so an attempt that is killed
  // still counts. The next start then runs the working pair first.
  get attempt() {
    try { return JSON.parse(readTextFile(path.join(this.root, "attempt.json"))); } catch { return null; }
  }

  set attempt(value) {
    const file = path.join(this.root, "attempt.json");
    if (!value) return fs.rmSync(file, { force: true });
    fs.writeFileSync(file + ".tmp", JSON.stringify(value) + "\n");
    fs.renameSync(file + ".tmp", file);
  }

  setAside(version) {
    const attempt = this.attempt;
    return attempt?.version === version && attempt.count >= MAX_ATTEMPTS && Math.abs(Date.now() - attempt.at) < SET_ASIDE_MS;
  }

  files(pair) {
    const dir = path.join(versionsDir(this.root), pair.version);
    const data = pair.library === "legacy" ? this.legacy : path.join(this.root, pair.library);
    const server = path.join(dir, RUNTIME.server, "bfeserver");
    const env = { ...this.env, BFE_DATA_DIR: data, BFE_ENGINE_DIR: path.join(dir, RUNTIME.engine) };
    return { dir, data, server, env };
  }

  // The binary authenticates over its local operator socket. An error, a
  // loading world, an old binary or a different PID never authorizes a stop.
  async idle(stop) {
    const running = this.running;
    const { server, env } = this.files(running.pair);
    const command = JSON.stringify({ action: stop ? "stop-if-empty" : "idle", pid: running.child.pid });
    const { stdout } = await exec(server, ["--admin", command], { env, timeout: 15000, signal: this.signal });
    const result = JSON.parse(stdout);
    if (result.ok !== true || result.idle !== true) return false;
    if (stop) {
      log("Empty server accepted maintenance. Waiting for a clean shutdown.");
      await running.exited;
      this.running = null;
    }
    return true;
  }

  async tool(pair, action, retail) {
    const { dir, env, data } = this.files(pair);
    const python = path.join(dir, "resources/toolchain/python/bin/python3");
    const args = [path.join(dir, "resources/tools/prepare_server.py"), action, "--data", data];
    if (retail) args.push("--game", retail);
    const { stdout } = await exec(python, args, { env, signal: this.signal });
    return stdout.trim();
  }

  async discover(pair, retail) {
    try {
      return { retail, families: await this.tool(pair, "families", retail) };
    } catch (error) {
      // A setting that selects the server root (a dot, with or without a
      // slash, or the root by its full path) still gives root installations
      // priority. Only retry a clean miss, never an ambiguous installation
      // or a tool or permission error. Other explicit folders are not redirected.
      const nested = path.join(retail, "retail");
      const root = fs.realpathSync(retail);
      if (root !== fs.realpathSync(this.home) || error.code !== 1 ||
          error.stderr?.trim() !== `No installation with GameData under ${root}` ||
          !fs.lstatSync(nested, { throwIfNoEntry: false })?.isDirectory()) throw error;
      return { retail: nested, families: await this.tool(pair, "families", nested) };
    }
  }

  async validate(pair) {
    const { server, env } = this.files(pair);
    await exec(server, ["--check-content"], { env, signal: this.signal });
    const { stdout } = await exec(server, ["--contract"], { env, signal: this.signal });
    return JSON.parse(stdout);
  }

  async launch(pair, contract) {
    this.signal.throwIfAborted();
    const { server, env } = this.files(pair);
    const child = spawn(server, ["--serve"], { env, stdio: ["ignore", "inherit", "inherit"] });
    const ended = new AbortController();
    const exited = new Promise((resolve) => {
      child.once("error", (error) => ended.abort(error));
      child.once("close", (code) => {
        ended.abort(Error(`bfeserver exited during startup (${code})`));
        resolve(code ?? 1);
      });
    });
    this.running = { pair, child, exited, ended };
    try {
      const config = { health: `http://127.0.0.1:${env.PORT}/healthz`, healthTimeoutMs: this.healthTimeoutMs };
      const signal = AbortSignal.any([ended.signal, this.signal]);
      for (;;) {
        try {
          await waitHealthy({ config, contract, signal, fetchImpl: this.fetchImpl });
          break;
        } catch (error) {
          if (signal.aborted || error.code !== "HEALTH_TIMEOUT") throw error;
          // A new build can already be admitting players even if its health
          // endpoint stopped responding. Roll it back only once it is empty.
          if (await this.idle(true).catch(() => false)) throw error;
          log("Startup health check timed out. Waiting for health or a confirmed empty server.");
        }
      }
      signal.throwIfAborted();
      log(`Ready on ${pair.version}`);
    } catch (error) {
      if (!ended.signal.aborted) child.kill("SIGTERM");
      await exited;
      this.running = null;
      throw error.name === "AbortError" && ended.signal.aborted ? ended.signal.reason : error;
    }
  }

  // Use the same signed manifest, component hashes and Linux tools as the
  // systemd updater. No network is needed for a restart of a healthy server.
  async candidate(current) {
    let wanted;
    let version = current?.version;
    // The installer has already verified and unpacked a complete release.
    // Use it for first boot even if the host lost access to the feed.
    if (!current) {
      const seed = installedVersions(this.root).find((item) => item.record.seed);
      if (seed) {
        version = seed.version;
        wanted = JSON.parse(fs.readFileSync(path.join(seed.dir, "resources/bfe-tree.json"), "utf8"));
      }
    }
    if (!version || this.env.BFE_AUTO_UPDATE !== "0") {
      const fetchImpl = this.fetchImpl, signal = this.signal;
      try {
        const release = await fetchRelease({ channel: DEFAULTS.channel, keys: this.keys, fetch: fetchImpl, signal });
        if (current && release && this.setAside(release.version) && isNewer(release.version, version)) {
          log(`${release.version} failed ${MAX_ATTEMPTS} times. Keeping ${version} until a newer release or another try tomorrow.`);
        } else if (release && (!version || isNewer(release.version, version))) {
          log(`Fetching ${release.version}`);
          const installed = await installServer({ root: this.root, release, platform: platformKey(), fetchImpl, signal });
          for (const name of [`${RUNTIME.update}/egg.js`, `${RUNTIME.server}/bfeserver`, "resources/tools/prepare_server.py"]) {
            if (!fs.existsSync(path.join(installed.versionDir, name))) throw Error(`Release lacks ${name}`);
          }
          wanted = installed.wanted;
          version = release.version;
        }
      } catch (error) {
        if (!version || this.signal.aborted) throw error;
        log(`Keeping ${version}. Update check failed: ${error.message}`);
      }
    }
    if (!version) throw Error("No server release is available");
    const pair = { version, library: current?.library ?? "legacy" };
    let retail = this.retail;
    let families = current?.families ?? preparedFamilies(this.legacy);
    const hint = "Set Retail Directory (BFE_RETAIL_DIR) to the folder holding GameData or both installations, e.g. BFE_RETAIL_DIR=retail.";
    if (!fs.existsSync(retail)) {
      if (this.env.BFE_RETAIL_DIR || !families) {
        const message = `No retail folder at ${retail}. ${hint}`;
        if (!families) throw Error(message);
        log(message);
      }
      retail = null;
    } else {
      try { ({ families, retail } = await this.discover(pair, retail)); }
      catch (error) {
        // A mount point can exist before the host has mounted the game.
        if (error.code !== 1) throw error;
        if (!families) throw Error(`${error.message} ${hint}`, { cause: error });
        log(`Checking prepared data without the retail source: ${error.message} ${hint}`);
        retail = null;
      }
    }
    // Rebuilding without a game would silently drop its battles.
    const held = `${current?.families ?? ""},${preparedFamilies(this.files(current ?? pair).data)}`;
    const lost = [...playedFamilies(this.stateDir)].filter((name) => held.includes(name) && !families.includes(name));
    if (retail && lost.length) {
      log(`No ${lost} game files under ${retail}. Keeping the prepared data for that game.`);
      families = ["swbf1", "swbf2"].filter((name) => held.includes(name)).join(",");
      retail = null;
    }
    pair.families = families;
    pair.key = wanted ? dataKey(wanted, families) : current?.key;
    configure(this.stateDir, families, this.env);
    let rebuild = current && (current.families !== families || current.key !== pair.key);
    if (!rebuild) {
      try { await this.tool(pair, "check", retail); }
      catch (error) {
        if (error.code !== 1) throw error;
        rebuild = true;
      }
    }
    if (!rebuild && this.running?.pair.version === version && this.running.pair.library === pair.library) return null;
    if (!rebuild) {
      try { return { pair, contract: await this.validate(pair) }; }
      catch (error) {
        if (!retail) throw error;
        log(`Existing library did not pass the rotation check: ${error.message}`);
      }
    }
    if (current && this.setAside(version)) {
      log(`Repairing the game data failed ${MAX_ATTEMPTS} times. Trying again tomorrow.`);
      return this.running ? null : { pair: current, contract: await this.validate(current) };
    }
    if (!retail) throw Error(`Stale or missing data. Supply the owned installation under ${this.retail}.`);
    return { pair, retail };
  }

  async prepare(pair, retail) {
    const folder = fs.mkdtempSync(path.join(this.root, "library-"));
    pair.library = path.basename(folder);
    const { dir } = this.files(pair);
    log(`Preparing ${pair.families} from ${retail} with ${pair.version}`);
    try {
      await runPreparation({ version: dir, retail, out: folder, jobs: 1, signal: this.signal });
      await this.tool(pair, "check", retail);
      const mods = path.join(this.legacy, "mods");
      mkdir(mods);
      fs.symlinkSync(path.relative(folder, mods), path.join(folder, "mods"), "dir");
      return await this.validate(pair);
    } catch (error) {
      const logFile = path.join(this.root, "failed-prepare.log");
      if (fs.existsSync(path.join(folder, "prepare.log"))) fs.renameSync(path.join(folder, "prepare.log"), logFile);
      await fs.promises.rm(folder, { recursive: true, force: true });
      throw Error(error.message.replace(path.join(folder, "prepare.log"), logFile));
    }
  }

  async cleanup() {
    const keep = [this.pairs.current, this.pairs.previous, this.running?.pair].filter(Boolean);
    const remove = (dir) => fs.promises.rm(dir, { recursive: true, force: true });
    for (const name of fs.readdirSync(this.root)) {
      if (/^library-[a-zA-Z0-9]{6}$/.test(name) && !keep.some((pair) => pair.library === name)) await remove(path.join(this.root, name));
    }
    const versions = versionsDir(this.root);
    if (!fs.existsSync(versions)) return;
    for (const name of fs.readdirSync(versions)) {
      if (/^\.staging-[\d.~-]+(?:preview\.\d+)?-\d+-[0-9a-f]{8}$/.test(name)) await remove(path.join(versions, name));
    }
    if (!this.pairs.current) return;
    for (const item of installedVersions(this.root)) {
      if (!keep.some((pair) => pair.version === item.version)) await remove(item.dir);
    }
  }

  activate(pair, previous) {
    const changed = pair.version !== this.pairs.current?.version || pair.library !== this.pairs.current?.library;
    if (changed) {
      const pairs = { current: pair, previous };
      fs.rmSync(this.record + ".tmp", { force: true });
      fs.writeFileSync(this.record + ".tmp", JSON.stringify(pairs) + "\n", { flag: "wx" });
      fs.renameSync(this.record + ".tmp", this.record);
      this.pairs = pairs;
    }
    // The panel picks up the updater of the last healthy release at boot.
    const launcher = path.join(this.root, "launcher.js");
    const target = path.join("versions", pair.version, RUNTIME.update, "egg.js");
    fs.rmSync(launcher + ".tmp", { force: true });
    fs.symlinkSync(target, launcher + ".tmp");
    fs.renameSync(launcher + ".tmp", launcher);
    return changed;
  }

  async maintain() {
    const { current, previous } = this.pairs;
    if (this.running && !await this.idle(false)) return "busy";
    const before = this.attempt;
    if (!this.running && current && before) {
      // The last attempt was cut off or failed. Players get the working
      // server back now, and the next check tries again.
      try {
        await this.launch(current, await this.validate(current));
        return "started";
      } catch (error) {
        if (this.signal.aborted) throw error;
        log(`Could not start ${current.version}: ${error.message}`);
      }
    }
    let starting;
    try {
      const next = await this.candidate(current);
      if (!next) return "current";
      const { pair } = next;
      const replaces = current && (next.retail || pair.version !== current.version);
      if (replaces) {
        const count = before?.version === pair.version && before.count < MAX_ATTEMPTS ? before.count : 0;
        this.attempt = { version: pair.version, count: count + 1, at: Date.now() };
      }
      // Someone may have joined during the download. Only the native server
      // can close admission atomically with an empty connection list.
      let stopped = !this.running;
      try { stopped ||= await this.idle(true); }
      finally { if (!stopped && replaces) this.attempt = before; }
      if (!stopped) return "busy";
      const contract = next.contract ?? await this.prepare(pair, next.retail);
      starting = pair;
      await this.launch(pair, contract);
      const changed = this.activate(pair, current);
      if (replaces) this.attempt = null;
      await this.cleanup().catch((error) => log(`Cleanup deferred: ${error.message}`));
      return changed ? "updated" : "started";
    } catch (error) {
      // A panel stop is not the release's failure.
      const attempt = this.attempt;
      if (this.signal.aborted && attempt && attempt.at !== before?.at) this.attempt = { ...attempt, count: attempt.count - 1 };
      if (!this.running && !this.signal.aborted) {
        for (const fallback of [current, previous].filter(Boolean)) {
          if (starting?.version === fallback.version && starting.library === fallback.library) continue;
          try {
            log(`Restoring ${fallback.version}`);
            await this.launch(fallback, await this.validate(fallback));
            if (fallback === previous) this.activate(fallback);
            break;
          } catch (failure) { log(`Could not restore ${fallback.version}: ${failure.message}`); }
        }
      }
      if (!this.signal.aborted) await this.cleanup().catch((e) => log(`Cleanup deferred: ${e.message}`));
      throw error;
    }
  }

  stop() {
    this.abort.abort();
    this.running?.child.kill("SIGTERM");
  }

  async run() {
    let failures = 0;
    // The panel holds server.lock, so staged work came from an interrupted run.
    await this.cleanup().catch((error) => log(`Cleanup deferred: ${error.message}`));
    while (!this.signal.aborted) {
      try {
        const result = await this.maintain();
        if (result === "busy") log("Waiting for an empty, ready server.");
        failures = 0;
      } catch (error) {
        if (this.signal.aborted) break;
        if (!this.running) throw error;
        log(`Maintenance deferred: ${error.message}`);
        failures = Math.min(4, failures + 1);
      }
      const running = this.running;
      const signal = AbortSignal.any([this.signal, running.ended.signal]);
      await sleep(this.intervalMs * 2 ** failures, undefined, { signal }).catch(() => {});
      if (running.ended.signal.aborted) return running.exited;
    }
    return this.running?.exited ?? 0;
  }
}

if (process.argv[1] && fs.realpathSync(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const egg = new Egg();
  for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) process.on(signal, () => egg.stop());
  try { process.exitCode = await egg.run(); }
  catch (error) { console.error(`bfeserver-egg: ${error.message}`); process.exitCode = 1; }
}
