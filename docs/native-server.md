# Native dedicated server (`bfeserver`)

`bfeserver` (`rust/bfe-server`) is the standalone Rust dedicated server binary.
It drives the authoritative simulation (`bfe-sim`), content loaders
(`bfe-content` and `bfe-content-admission`), and `BFE-UDP/1` transport
(`bfe-transport`) in a single native binary.

See [Dedicated server fair play](dedicated-fair-play.md) for private player
reports, recording limits, compatibility and a staged rollout of view checks.

Build with `cargo build --manifest-path rust/Cargo.toml -p bfe-server --release`
and run `bfeserver --serve`, `bfeserver --admin '{"action":"status"}'`,
`bfeserver --version`, `bfeserver --contract` (the network contract as JSON, as
`/healthz` reports it), or `bfeserver` for the interactive setup and
administration menu. `bfeserver --help` prints every flag and environment
variable; an unknown flag prints the same text and exits with status 2.

## State directory and configuration

`--dir <state dir>` (or `BFE_STATE_DIR`) selects the server state directory
(defaulting to `$XDG_DATA_HOME/bfeserver` or `$HOME/.local/share/bfeserver`
with mode `0700`). When `--serve` cannot host a match it says why on stderr
and in the `error` field of `/healthz`: status `setup` while no game data is
configured, `fault` when `config.json` cannot be read or admission fails.
After Preview 508, `--serve` and `--check-content` also warn on stderr when
the prepared data of a game in the rotation, or a mod that is on, was made by
an older version. Each warning names the game or mod and the command that
updates it, and `warnings` in `/healthz` and in the `/admin` `status` answer
lists them. The server keeps running,
and the exit status of `--check-content` does not change. Players with current
data sit out only on the maps that changed. Data copied without its preparation
record cannot be judged and gives no warning.
`bfeserver` reads and writes `config.json` with the following keys and defaults:

| Key | Default | Description |
| --- | --- | --- |
| `name` | `"Battlefront Eternal server"` | Public server title (up to 80 characters) |
| `engine` | `""` | Accepted for compatibility with existing configs and ignored |
| `data` | `""` | Path to prepared game content root (`BFE_DATA_DIR` overrides). 2004 (`swbf1`) prepared files live directly under `data` (`maps/`, `sides/`, `common/`, `audio/`); 2005 (`swbf2`) files live under `data/swbf2/.content/` |
| `rotation` | `["swbf1/nab2:rep:conquest"]` | Map rotation entries (`swbf1/<map>:<side>:<mode>`). An entry starting with `swbf2/` names a Battlefront II (2005) battle (`swbf2/<map>:<era>:<mode>`), played from the 2005 data under `data/swbf2/.content/`. Its mode is the 2005 game's own short name, as the prepared library lists its missions: `con` for Conquest, `ctf`, `1flag`, `eli`, `ass`, `hunt`, `xl`. An entry that spells Conquest `conquest`, as a Battlefront entry does, plays the map's `con` mission. An entry may leave the era empty (`swbf2/tat2::eli`): it plays the first era, `cw` then `gcw`, with a mission of that mode, and `/info` and the online directory list it with that era; a playlist may mix entries of both games. The installer can prepare either game or both. You can also copy the app's prepared `swbf2/.content` folder there. A new server with only Battlefront II data starts with the first playable mission in its library |
| `master` | `"https://online.battlefronteternal.com"` | Online directory master URL (`BFE_MASTER_URL` overrides) |
| `onlineNoticeAccepted` | `false` | Enables master registration and global ban fetches (`BFE_ACCEPT_ONLINE=1` overrides) |
| `relayPolicy` | `"auto"` | `"auto"`, `"never"`, `"always"` or [`"external"`](#external-udp-tunnel). `BFE_RELAY_POLICY` cannot switch a saved external server to another policy. With `"never"` the server has no relay to fall back to: forward its port for **UDP and TCP**, or some players cannot join. The log says so once when a router is found in front of the server |
| `externalEndpoint` | omitted | Required only with `"external"`. The tunnel provider's public IPv4 address and UDP port |
| `honorGlobalBans` | `true` | Enforces the directory's signed official list when online |
| `moderationNetwork` | `""` | Name of the network that enrolled this server's public ID. Requires the online notice |
| `shareReports` | `false` | Allows players to share signed clips using `/report NUMBER REASON share`. Requires `moderationNetwork` and `recordPlayers` |
| `verifiedOnly` | `false` | Requires current eligibility on a verified BFE account. Requires `moderationNetwork` |
| `minimumAccountDays` | `0` | Minimum whole days since account application, 0 to 3650. Positive values require `verifiedOnly` |
| `minimumStandingDays` | `0` | Minimum whole days in good standing, 0 to 3650. Positive values require `verifiedOnly` |
| `banOutagePolicy` | `"continue"` | `"continue"` enforces valid lists. `"requireFresh"` pauses new admissions when any enabled list is unavailable. The latter requires online use and at least one feed |
| `maxPlayers` | `64` | Maximum concurrent connected players (`1..=64`) |
| `maxPlayersPerAddress` | `8` | Maximum concurrent sessions per IPv4 address or IPv6 `/64` prefix. |
| `tunnelSessionLimit` | smaller of `8` and `maxPlayersPerAddress` | External mode only. Sets the shared tunnel capacity (1 to 64) without changing the per-network limit on TURN |
| `stateBytesPerSecond` | `100000` | Per-peer outgoing state budget in bytes/s (`16384..=1048576`) |
| `autoSpawn` | `false` | Spawns newly joined players immediately |
| `padAimAssist` | `false` | [Optional gameplay rule](#optional-gameplay-rules), **Controller Aim Assist** on the Host page: slows the right stick over a visible enemy, for controller players who have Aim Assist on. Online shots always use ordinary server hit rules. `true` adds `padAimAssist=1` to the battle query |
| `autoAssignTeams` | `false` | Disables manual team selection on join |
| `friendlyFire` | `true` | Team damage: whether a hit from a soldier's own team (bullets, explosions, a thrown saber, his own grenades) hurts, as the original games' TEAM DAMAGE option. A bot never hurts a player of its own team either way. `false` adds `ff=0` to the battle query |
| `spawnProtection` | `0` | Spawn protection: whole seconds (`0..=10`) a player's soldier takes no damage after it enters a battle, as the 2004 host's SPAWN INVINCIBILITY. Bots never have it. `0` is none, both games' start value; above it adds `sp=<seconds>` to the battle query and the soldier's HUD counts the seconds down |
| `randomize` | `false` | Plays the rotation in a random order, as both original games' dedicated servers can: shuffled once each time the service starts; `config.json` keeps your order |
| `spawnWave` | `15` | Seconds between the spawn waves of a Battlefront II (2005) battle, `0..=30`. The 2005 game spawns each team of a network battle in waves 15 s apart (a player waits 0 to 15 s after choosing, the hero taken from an offer and a battle's first spawn too); a lower value spawns sooner, `0` lets a player in as soon as he is ready (bots keep the mission's own wave). The spawn page's count follows it. A 2004 battle has no wave |
| `botHold` | `"off"` | Holds a battle's first bot spawn so players can load in and choose a class: `"firstPlayer"` waits until the first player asks to spawn, `"countdown"` waits `botHoldSeconds` from the first player in who will play (not a spectator, not a player sitting the battle out), so a slow load cannot use it up. While it waits the battle's world does not advance: no bots, match clock, ticket loss, command post or flag progress, for a battle of either game and any mode, once per battle. The players in are sent the battle as it stands, so they can choose their class and command post, and a line says what the battle waits for (a client of Preview 503 or earlier shows it in the chat). A choice made while it waits is played on the first tick; a 2005 battle's `spawnWave` begins then. With `minPlayers` too, each battle waits for both. Nothing about it is in the battle query |
| `botHoldSeconds` | `10` | The `"countdown"` hold's length in seconds (`1..=60`): how long every player gets to choose a class and spawn point once the first player is in |
| `botHoldMaxSeconds` | `120` | The longest a `botHold` waits, in seconds (`10..=3600`), from the battle's load and again from the first player in: a battle nobody joins, or whose player never spawns, starts without one then, even below `minPlayers`, so an empty or bots-only server keeps rotating |
| `modeRules.heroHumansOnly` | `0` | Set to `1` with `modeRules.heroes` set to `1` to reserve each team's hero for human players in every Battlefront II battle in the rotation. `heroAssign` still selects the best (`0`), worst (`1`) or a random (`2`) eligible player on the team. If all decline or time out, the team gets another offer after `modeRules.heroReturn` seconds from the last refusal (default `90`, `0` disables retries). Newly eligible players can get an unclaimed hero immediately either way. Omit `heroHumansOnly` or use `0` to allow the usual bot fallback. |
| `recordPlayers` | `true` | Records who plays: a journal line for each join and leave (the player's name cleaned of control characters and cut to 32 characters, 8 leading characters of the key id, the battle, how long he stayed; never an address) and for each battle end (the human player count), and a row per player per battle in `operator.sqlite`'s `scores` table (`match`, `id`, `name`, `kills`, `deaths`, `points`, `updated`, plus `battle`, `game`, `map`, `joined`, `left` in seconds and `kind`: `player`, `spectator` or `sitout`; bots are never recorded). Written by a thread of its own that starts after the server has opened `operator.sqlite` (owner-only), so a slow disk never holds a battle; a file that cannot be written, is locked or is damaged costs a log line only, and the server runs on without local bans, scores or player rows. A config file with an error never records, whatever this says. Rows older than a year and beyond the newest 200000 are dropped. `bfeserver --players [--since YYYY-MM-DD]` lists the distinct players with first and last seen and their battles (read only). `false` records nothing |
| `ai` | `"enhanced"` | Bots: `"enhanced"` (the Enhanced AI), `"classic"` (the original game's AI) or `"off"` (no bots). A new config gets `"enhanced"`; a `config.json` written by an older server has no `ai` key and keeps the Classic bots it had. The setup menu sets it (`a  Bots`) |
| `gamePort` | `18451` | UDP game port and TCP `/info` port (`BFE_GAME_PORT` overrides) |
| `bind` | `null` | Optional bind address for the UDP game socket and TCP `/info` listener (`BFE_BIND` overrides) |
| `discovery` | `true` | Enables the `BFE-LAN/1` UDP discovery responder |
| `discoveryPort` | `18452` | UDP port for `BFE-LAN/1` discovery (`BFE_DISCOVERY_PORT` overrides) |
| `stun` | `["stun.cloudflare.com:3478"]` | STUN servers for reflexive address discovery |
| `rotationScenarios` | omitted | Optional names, labels and rules for individual [playlist entries](#playlist-scenarios) |
| `mapVote` | `"off"` | [End-of-round voting](#voting-for-the-next-map) with `"maps"`, `"playAgain"`, `"random"` or `"both"` |
| `rotationDelayMs` | `10000` | The longest wait for the next rotation entry after a battle of either game (`300..=60000`). Everyone pressing NEXT on the results ends it sooner ([The next battle](#the-next-battle)). With a wait under 20 s a Battlefront II battle shows its result for 3.5 s instead of 8.6 s, so its statistics can be read |
| `description`, `sponsor`, `location` | omitted | Sanitized metadata for the server list. `sponsor`: `{ name, url, logo, logoFile }`; `logoFile` (a PNG, at most 256 KB and 1024x512, relative to the state folder or absolute) or else `logo` (an `https:` address fetched once at start) is the logo a sponsored server shows ([server-browser.md](server-browser.md#sponsor-logos)) |

The battle rules can also be given on the command line with `--serve`, over
`config.json` for that run (the file keeps its own values): `--team-damage on|off`,
`--spawn-protection SECONDS`, `--spawn-wave SECONDS`, `--randomize [on|off]`
(`off` plays a `config.json` with `"randomize": true` in its own order),
`--bot-hold off|firstPlayer|countdown`, `--bot-hold-seconds SECONDS` and
`--controller-aim-assist on|off`. Each
also takes `--flag=value`. A key in `config.json` that is not a setting (a
misspelling) is named on stderr at start; the file keeps it.

| Additional setting | Default | Effect |
| --- | --- | --- |
| `localModeration` | `{}` | [Local roles, voting, chat, spectator keys, slot limits and temporary address blocks](dedicated-fair-play.md#moderating-a-match-locally). |
| `worldSpectators` | `false` | Allow a live view of both teams. Set `localModeration.worldSpectatorKeys` to an explicit list of trusted public IDs before enabling. |
| `recordReplays` | `false` | Save the server's full battle recording locally. |
| `manageReplays` | `false` | Use the bounded `server-review` archive when recording. Enables automatic expiry of recordings there. |
| `enforceViewLimits` | `false` | Apply the measured view and infantry aim limits. With the default, collect counters only for those limits. |
| `distancePilot` | `false` | Withhold selected distant enemies on 2004 maps. Qualify each map first. |

## Optional gameplay rules

Some changes to the original games' play are the host's to choose. Each is one
switch of its own, off until the host turns it on, and does not depend on the
bots' setting (`ai`).

| Rule | On the Host page | `config.json` | Command line |
| --- | --- | --- | --- |
| Slowdown of a controller's right stick over a visible enemy, both games | Controller Aim Assist | `"padAimAssist": true` | `--controller-aim-assist on` |

- The server decides for everyone. A rule that is on is part of the battle
  query, so the host, the players who join and those who join late all have it.
  Each battle reads its own query: a server without the rule, joined
  afterwards, plays without it.
- A player's own settings cannot turn a rule on where the server has it off.
  Controller Aim Assist allows a player's own Aim Assist option online; with
  that option off, nothing changes for that player.
- The choice is saved with the host's settings or in `config.json`, and holds
  for the whole rotation. A [playlist entry](#playlist-scenarios) can choose
  for its own battle.
- Players see the rules that are on in the server browser's GAME INFO and on
  the loading screen.
- Leaving the switches off and playlist entries at their defaults keeps the
  file and the battle query unchanged. An explicit Off for a playlist entry
  is saved so it stays off if the host changes the server default later.

Going prone in Battlefront II is not among them. The 2005 game has no prone
animations, so its soldiers would have no pose to lie down in. Battlefront
keeps its own prone.

Thanks to DregSmoker Dixie for suggesting optional gameplay rules.

## Playlist scenarios

On **Host a Server**, select a playlist row and choose **Edit Scenario** or
press Enter. Preview the battle with its map name, label and rule. **Save**
edits this entry. **Save Copy** adds another version after it. Tab moves
between fields, Left and Right step the rule, and Escape cancels. A blank
name uses the map title. Clearing both fields and returning to the host rules
removes the customization. An older editor can read the playlist, but
saving it there can discard the custom names, labels and rules.

For a dedicated server, keep the usual `rotation` strings. Here is a
`config.json` example using a fictional map called `yard`. Substitute
missions installed on the server in both places.

```json
{
  "rotation": ["swbf2/yard:gcw:con", "swbf2/yard:gcw:con", "swbf2/yard:gcw:1flag"],
  "rotationScenarios": {
    "swbf2/yard:gcw:con": [
      { "id": 1, "displayName": "Freight yard", "heroes": true },
      { "id": 2, "displayName": "Freight yard", "label": "Infantry only", "heroes": false }
    ],
    "swbf2/yard:gcw:1flag": [{ "id": 3, "ctfScore": 5 }]
  }
}
```

- Each key is an exact battle string. Give one item per occurrence in
  rotation order, using `null` for a plain occurrence. Omit keys with no
  custom entries. When reordering repeats of the same battle, move the
  objects in its list. Give each object its own positive 32-bit `id`
  and keep it with that entry.
- `displayName` and `label` take up to 40 and 28 characters respectively,
  each on one line. Both are optional. Battlefront II Conquest accepts
  `heroes` and Battlefront II CTF accepts `ctfScore` from 1 to 20. Omit
  either setting to keep the usual host or mission rule.
- `gameplayRules` turns [optional gameplay rules](#optional-gameplay-rules) on
  or off for this battle only, in either game: `{ "padAimAssist": true }`. A
  rule left out follows the host's setting. Preview 506 servers know scenarios
  but refuse this field even when its values are all `false`. Remove the
  `gameplayRules` field from each scenario before going back to Preview 506.
- If any entry is customized, the results screen shows the next scheduled
  battle, including its game, era, mode and any configured Conquest hero
  setting or CTF score limit. The order and delay still follow the server
  settings. Clients that share the server's simulation revision but lack
  this feature ignore the extra text. Older servers ignore the entire
  setting, including the rule overrides.

## Voting for the next map

On **Host a Server**, choose **Host** and set **Next Map Vote**. On a
dedicated server, add `"mapVote": "both"` alongside `rotation` in
`config.json` to enable all choices. The setting belongs to that server.

| Host option | Server value | Choices |
| --- | --- | --- |
| Off | `"off"` or omitted | Normal rotation and delay |
| Maps | `"maps"` | Playable battles after the current one, in scheduled order |
| Maps + Play Again | `"playAgain"` | Also offer the exact current battle |
| Maps + Random | `"random"` | Also let the server draw one of the displayed cards |
| Maps + Both | `"both"` | Offer both extra choices |

The server skips voting if there are fewer than two distinct battles,
counting Play Again when enabled. Repeating a battle under a different
name doesn't add a choice. Different hero settings or score limits do.
Entries without saved IDs get temporary IDs. Voting leaves the saved
playlist untouched.

An empty server skips the vote. Each set has up to six cards and a
six-second clock. Once every player who was in the battle has answered, at
most two seconds remain to change your mind. **Abstain** counts as an
answer. Joining or changing a vote never extends the clock. Battlefront II
shows its short result and fade (3.5 s) first. **Other Scenarios** appears
when there are unseen choices. If it wins, everyone gets a fresh clock and
an empty tally. Unseen battles come first, then earlier cards fill any
spare places. There can be at most two refreshes.

Every human who was there at the end can vote, including spectators and
players sitting out. You can change or withdraw your vote. Disconnecting
withdraws it.
Someone who joins or comes back during a vote waits for its winner and goes
straight there; only players sitting out get the cards. Bots never vote.
Press **V** or the left face button (**X** on Xbox, **Square** on
PlayStation) to switch between the ballot and the results. The top face
button still opens Details on the Battlefront (2004) results table.

The most votes wins.
Ties go to a displayed battle in scheduled order, then Play Again,
Other Scenarios and Random, in that order. No votes means the scheduled
next battle, even after a refresh.

The winner is announced three seconds before it starts and loads during that
time, like any [next battle](#the-next-battle). If loading takes longer, the
results stay up and say so. If the winner cannot start, the server announces
the next scheduled entry that does, with its saved rules, and rotation goes
on from there. A vote replaces `rotationDelayMs` and NEXT: answering is how
players say they are ready. Without another vote set, the next battle comes
at most nine seconds after a Battlefront battle and 12.5 seconds after a
Battlefront II battle, plus any loading that is left. **Skip** closes an open
vote with the choice so far. A battle the operator queued comes without a
vote, and an admin restart overrides an open one.

Valzhar suggested playlist labels and voting for the next map.

### Checking a vote

From `rust/`, run `cargo test --locked -p bfe-client --test rotation_drive vote`
for a loopback server with one playing client and one sitting out.
It uses invented data and separate test identities. It checks the live
counts, a withdrawal, a reconnect, a new set, a delayed vote and the
handover on the same port. Run `cargo test --locked -p bfe-server vote`
for selection and timing, `cargo test --locked -p bfe-server --test next_battle vote`
for the whole sequence, refused and missing winners included, and
`cargo test --locked -p bfe-ui --features game --test ui_suite -- map_vote::` for
offscreen input at different sizes.

To check both hosting paths in play, use the same playlist on a player
host and on a dedicated server. Include two Conquest variants with opposite
hero settings and seven more battles across both games. Join with two
players and enable bots. Switch votes between variants and compare the
totals on both screens. Split the votes and check the earlier scheduled
variant wins. On the next round vote together for **Other Scenarios**.
Choose a new card and check that its rules load once. During another vote,
request an admin restart and check both clients follow the restart.

## Identity and bans across servers

`identity.json` stores the server's long-term Ed25519 keypair: `publicKey` is
base64 SPKI DER (`44` bytes) and `privateKey` is PKCS#8 PEM (`48` bytes). The
server ID is the lowercase SHA-256 hex digest of `publicKey`. Both `BFE-UDP/1`
handshakes and online master requests sign with this key.

Local bans stay in `operator.sqlite`. For servers that accept the online
notice, `honorGlobalBans` enables `GET /v1/bans`. Enrolled servers can use
`POST /v1/moderation/feed` for a network list independently. A signed
player key identifies the player on both direct and relay paths. An
operator's local decision never becomes an official or network decision
by itself.

On first use the server gets the directory public key from `/v1/info`
and pins it in `master-ban-key` after checking a signed response. Protect
that first HTTPS connection and the state directory. The server verifies
Ed25519 over the exact signed payload. Cache files use a suffix derived
from the directory and policy, and are checked again after restart. Keep
the system clock accurate. The directory issues five-minute lists, refreshed
about every two minutes. A failed refresh preserves a valid list only until
it expires. Directory registration retries independently.

Check `localStoreOpen`, `network.listed`, `network.globalBans` and
`network.networkBans` in operator status. Even with `continue` a verified
match always needs a valid membership list for new joins. Outages alone
leave current players connected. See the [enrollment, account, report and
outage guide](dedicated-fair-play.md) for examples.

## Game port, LAN discovery, and online directory

The game port (default `18451`) serves both `BFE-UDP/1` and HTTP `GET /info`.
By default the server listens on all interfaces. External mode binds both
listeners to IPv4 loopback and disables LAN discovery.

- **Battle changes**: at a rotation the port goes from one battle to the next
  (`GamePort`): a join arriving in between waits in the UDP queue, and `GET
  /info` keeps answering through the next battle's load (a map load can take
  ten seconds or more). Until the next battle runs, the answer is the battle
  before's last one with `"state": "loading"`, `next` naming the battle that
  loads (as at the end table) and `loadingMap` its map; a client joining waits
  for that battle instead of loading the one before. `/healthz` on the admin
  port says not ready meanwhile. A running battle's answer has no `state`.

  <a id="the-next-battle"></a>
- **The next battle**: when a battle ends, the next one is announced for
  `rotationDelayMs` later. Each player who played it to the end can press NEXT
  on the results; once all of them have, it comes 3 s later. Bots, spectators,
  players sitting the battle out, players who left and players who came in
  during the results are not waited for. The host's SKIP TO NEXT MAP during
  the results does the same at once. Meanwhile the server loads the next
  battle beside the finished one, whose results stay up until it is ready, and
  says so if the wait ends first. It loads after the old battle instead, as
  every other battle change does, when no one is connected or when the
  computer (or its container) has less memory free than the server uses; on
  Windows and macOS the server cannot tell, and loads it beside. A next
  battle that fails to load during the results gives way to the one after it,
  which is announced in its place; with no other to play it is tried once more
  after the old one closes.

- **Admission and sessions**: `ServerEndpoint` validates `INITIATION` and
  `CONFIRM` handshakes, issues stateless HMAC-SHA256 `RETRY` cookies under load,
  enforces per-prefix handshake rate limits and session caps, and hands admitted
  peers to `GameSession` (`reconnectGraceMs = 15000`).
- **State lane policing**: `UdpPeerState` validates incoming `BNI1` (entity
  input) and `BNA1` (snapshot ack keepalive) datagrams (`10..=1100` bytes),
  tracks congestion hysteresis (`CONGESTED_MS = 120`, `CLEAR_MS = 50` above
  `32768` bytes backlog), drops state publications older than `100` ms, and
  polices outgoing `BNS1`/`BNO1` datagrams with a token bucket at
  `stateBytesPerSecond` (`burst = max(4096, rate * 0.25)`). Reliable `events`
  messages are bounded to `262144` bytes so full mission `entity-registry`
  descriptors transmit without truncation.
- **Inbound limit** applies to both games, directly and through the relay.
  Every source address may send `32000` bytes a second (burst `8000`) and `120`
  datagrams a second (burst `30`), checked before any byte of a datagram is
  decoded (`bfe-server/src/inbound.rs`). A datagram over either is dropped and
  counted (`inboundDropped`, `inboundDroppedBytes` in the transport metrics); a
  source with a dropped datagram in each of five seconds in a row is closed
  (`KICKED`, "inbound rate over the limit"). A seated pilot sends about 21.5 kB
  in its worst measured second. The source includes its UDP port.
- **LAN discovery**: `LanDiscoveryResponder` listens on UDP `discoveryPort`
  (default `18452`) over IPv4 broadcast and IPv6 link-local multicast
  (`ff02::bf:1`), rate-limits per-address probes to one every `250` ms, and
  replies with sanitized server metadata (`description` and `sponsor` stripped).
- **Online master and signaling**: `OnlineServer` registers `/v1/servers`
  (`POST`/`PUT`/`DELETE`) with requests signed by the server identity
  (an Ed25519 signature over the method,
  path, time, nonce and body hash, sent as `x-bfe-key`, `x-bfe-time`,
  `x-bfe-nonce` and `x-bfe-signature`), refreshes heartbeats every `20`
  seconds across IPv4 and IPv6 address families, and connects to `/v1/signal`
  over WebSocket (`tungstenite` + `rustls`) to answer `offer`, `candidate`, and
  `matchProbe` messages. Policies that allow direct connections also probe
  reflexive addresses via STUN and schedule UDP hole-punch bursts
  (`0, 40, 100, 200, 400, 800, 1500` ms).

### External UDP tunnel

Use `external` to offer a third-party tunnel through the Battlefront Eternal
server browser. Players use the standard client. The directory sees
`relayPolicy: "always"` with no direct endpoints. During a join the server
offers the tunnel first, then a TURN address if available. The first
successful handshake wins, regardless of latency. When the tunnel is
already at its session limit, new players receive only TURN if available.
Concurrent joins still compete for the remaining slots.
This setting applies only to dedicated BFE servers. It does not change
Classic or GameSpy connections.

1. Arrange a fixed public IPv4 address and UDP port with a tunnel provider.
   Configure its agent on the server machine to forward **UDP only** to
   `127.0.0.1:18451` or the effective `gamePort` (`BFE_GAME_PORT` overrides).
   The agent must give each player a distinct loopback source address or
   port and route replies to that player. Keep TCP `/info` and the operator
   port local. Manual address joins need `/info` and cannot use this UDP
   tunnel alone.
2. Run `bfeserver`, choose **5  Relay policy**, enter `external` and give
   the provider's public `IPv4:port`. **Never enter your home IP.** The
   server gives this value to browsers and joining clients. Check the
   displayed address against your provider dashboard before typing `yes`.
   The menu sets loopback
   binding and turns off LAN discovery. Alternatively, merge these keys
   into your existing `config.json`, replacing the placeholder with the
   provider's numeric address and port. Hostnames and documentation
   addresses are rejected.

   ```json
   {
     "relayPolicy": "external",
     "externalEndpoint": "<provider IPv4>:<provider UDP port>",
     "bind": "127.0.0.1",
     "gamePort": 18451,
     "discovery": false
   }
   ```

3. Review the online processing notice in option **4** before enabling
   listing there or setting `BFE_ACCEPT_ONLINE=1`. The directory, TURN
   service and tunnel provider can see connection metadata. Other local
   processes can also reach the loopback listener. To require a password,
   set `BFE_SERVER_PASSWORD` to 1–64 characters in the service environment.
   For an open game, unset it and omit `password` from the file.
4. Run `bfeserver --check-content` with the same environment as the
   service. It checks settings and prepared content. It cannot verify
   ownership or reachability of the endpoint. Start the agent and
   `bfeserver --serve`, then join from another network through the browser.
   Run `bfeserver --admin '{"action":"status"}'` in the same state directory.
   In the authenticated `/admin` response, check `network.listed` and
   `network.relayPolicy` (`external`). The field `players[].net.path.kind`
   shows `tunnel` for local forwarding or `relay` for TURN. A TURN join
   alone leaves the tunnel unverified. Check again after a battle change.
   If the provider goes offline, affected players may need to rejoin.
   Update `externalEndpoint` and restart if the provider changes the address.

**Provider downtime.** In live administration (menu **9**), choose **t**
and type `pause`. This stops sending the tunnel address in new browser
and join responses. The command line equivalent is

```sh
bfeserver --admin '{"action":"tunnel-offers","enabled":false}'
```

Use `resume` or set `enabled` to `true` to offer the tunnel again.
Check `network.tunnelOffersEnabled`, `network.tunnelSessions` and
`network.turnSessions` in admin status. Pausing preserves active sessions
and previously issued addresses. It does not shut down the agent.
Existing players on a failed route may have to rejoin through TURN.
If TURN is unavailable too, new joins cannot connect. A process restart
restores the configured policy. For a permanent change, switch back as
described below.

**Moderation.** The forwarder hides original addresses. All tunnel players
share one password retry cooldown and one network for kick votes.
Operator status shows their shared cap in `network.tunnelSessionLimit`.
For example, set `tunnelSessionLimit` to 24 to allow up to 24 tunnel
sessions while keeping `maxPlayersPerAddress` at 8 for TURN networks.
The server's player and spectator limits still apply.
Active `localModeration.blockedNetworks` entries
prevent external startup. Use another policy if you need those blocks.
Identity bans, passwords and the overall player limit still apply.

**Switching back.** Stop the server and agent, clear conflicting environment
overrides and select another policy in option **5**. Confirm the change.
`always` keeps loopback binding. `auto` and `never` listen on all interfaces
and may expose your host address. Discovery stays off. If editing by hand,
remove `externalEndpoint` and `tunnelSessionLimit` and review `bind` and `discovery` before restarting.

Thanks to Moreau / SERVEUR-FRANCE for the original tunnel patch and tests.

## Authoritative world host

`NativeWorldHost` loads mission content through `bfe_content` and
`bfe_content_admission`, computes the canonical content fingerprint, builds the
`entity-registry` descriptor from `bfe_content::defs::Defs`, and steps
`bfe_sim::abi::context::Context` at `60` Hz (`world_step_init`, `world_step`,
`world_publish_into`, `run_operation_into`, `read_bank`, `players_*`). Each tick
decodes `WirePublicationOutput` into shared `BNS1` entity snapshot groups,
per-client `BNO1` own-state datagrams, `input-ack`, `entity-edge-results`, and
`gameplay-events`, and fans them out to connected peers without steady-state
heap allocations on the transport packet path.

## Operator HTTP and SQLite persistence

`OperatorHttpServer` binds loopback TCP port `PORT` (default `18450`):

- `GET /healthz`: unauthenticated JSON readiness probe reporting `ok`,
  `service` (`"bfeserver"`), `status` (`"setup"`, `"loading"`, `"running"`,
  `"fault"`, or `"stopping"`), `multiplayerReady`, `waitingForPlayers`, `tick`,
  `error`, `warnings` and `networkContract`. `ok` is false only in a fault. `tick` advances
  with the 60 Hz battle loop even while the server waits for Min Players to
  Start (while `/admin` `status` `tick` stays at the battle's simulation tick),
  and stops advancing if the loop hangs or refuses ticks. The counter starts
  over for each battle and wraps at 2^32. After a reset or a loading interval,
  compare two fresh running, ready samples. `waitingForPlayers` covers both
  Min Players to Start and Hold Bots at Start. `"stopping"` holds from a
  stop request (`stop` below, or `SIGINT`/`SIGTERM`) until the operator
  endpoint closes, last, after the server has left the online directory and
  closed its sessions; the desktop host counts a stopping server as not running
  and starts a new one on the same ports only once the endpoint has closed.
  (Servers up to Preview 395 answer `"running"` until the endpoint closes; the
  host waits for the endpoint to close either way.)
- `POST /admin`: bearer-authenticated (`operator-token`, mode `0600`) JSON
  actions (`status`, `kick`, `ban`, `unban`, `stats`, `metrics`, `message`, `restart`, `change-battle`,
  `idle`, `stop-if-empty`, `stop`, `reports`, `resolve-report`, `tunnel-offers`) backed by `operator.sqlite` (`bans`, `scores`, `reports` and `audit` tables in
  WAL mode).

`status` carries `battle`: `match` (names this run of the battle), `entry`,
`next`, `previous` (the battle last played, also in a shuffled rotation),
`once` and `resume` (a battle chosen once and where the rotation goes on after
it) and `pending` (the next battle has been announced). For named playlist
entries, `scenario`, `nextScenario`, `previousScenario` and `resumeScenario`
give the corresponding ID, name, label and applicable hero or capture rule.
Each player has a `connectionNumber` for this run of the server. While the
operator checks the list, it updates each player's `team`, `teamName`,
`kills`, `deaths` and `points`.

`change-battle` takes a `step` and the `match` the host saw. The server
refuses changes to an ended battle or one already changing. `skip`,
`restart` and `previous` keep the selected playlist entry's rules.
`play` and `queue` take a map, era and mode in `entry` and use the server's
global rules for one battle. The server loads a temporary world to check
the choice before accepting it. A queued battle still needs its files
when it starts. The saved rotation stays intact. Immediate
changes announce the destination and start the transition after three
seconds. A queued choice replaces any earlier choice for the next round.

The pause menu also sends `match` with `stop` and `kick` so a request from a
previous battle cannot affect a new server on the same port.

`kick` with `connection` (a `connectionNumber`) closes that connection only and
is refused once it has gone, even if the same player has come back.

The [hosting eggs](server-updates.md#pelican-and-pterodactyl) supply the
child process ID as `pid` with both `idle` and `stop-if-empty`. The former
checks readiness and occupancy. The latter repeats that check, closes
admission and requests a graceful stop only on success. Both return
`"idle": false` during loading, rotation or an active client session,
including a spectator. A different process ID is an error.
