# Server browser data

`bfe-online::ServerBrowser` (`rust/bfe-online`) queries the master server
directory (`GET /v1/servers`) and LAN discovery (`BFE-LAN/1` on UDP port
`18452`), measuring each listed server's ping from the player's own machine. A
listing is renewed by its server's heartbeat every 20 seconds and drops 60
seconds after the last one.

| Field | What | From |
| --- | --- | --- |
| `id`, `publicKey`, `fingerprint` | The server's identity | Its key |
| `name` | Server name (80 characters) | `config.json` `name` |
| `description` | Free text (280 characters), or null | `config.json` `description` |
| `sponsor` | `{ name, url, logo }` or null; `url` is an https address or null, `logo` is always null (see `logo`) | `config.json` `sponsor` |
| `logo` | The sponsor logo's SHA-256, only for a server the directory sponsors and whose picture it holds; absent otherwise | The master |
| `location` | Free text (80), such as "Chicago, US", or null | `config.json` `location` |
| `players`, `maxPlayers` | People on it now, and room (64: 32 a side) | The game port |
| `battle` | `{ map, mapName, side, era, mode }`: the battle playing now, e.g. `bes2`, `BESPIN: CLOUD CITY`, `rep`, `cw`, `conquest`. A Battlefront II (2005) battle adds `family: "swbf2"` and names its map `swbf2/<map>` | Its rotation; the name from the prepared catalog |
| `rotation` | The playlist, the current battle first (`swbf1/<map>:<side>:<mode>` or `swbf2/<map>:<era>:<mode>`) | `config.json` `rotation` |
| `bots` | Whether bots fill the teams (`ai: "off"` fields none), or null | `config.json` `ai` |
| `autoAssignTeams` | Whether the server assigns teams (no team switch), or null | `config.json` |
| `friendlyFire` | Team damage on or off, or null | `config.json` |
| `spawnProtection` | Seconds a player's soldier takes no damage after it enters (0: none), or null | `config.json` |
| `spawnWave` | Seconds between the spawn waves of its Battlefront II battles (0: at once), or null; only a server whose playlist has one | `config.json` |
| `uptime` | Seconds since the service started (it restarts for each update), or null | The service |
| `query` | The battle parameters needed to load and join (map, side, bots, seed, match token and the [optional gameplay rules](native-server.md#optional-gameplay-rules) that are on, which GAME INFO names). A Battlefront II (2005) battle names its map first, as `swbf2/<map>`, and adds `mode` when it is not conquest | The battle |
| `mods`, `allowClientMods` | Active mods required by the server's rotation (omitted on unmodded servers), and whether client cosmetic mods are permitted ([MODS.md](MODS.md)) | `config.json` `modsDir` and `allowClientMods` |
| `simulation`, `protocol`, `content` | The release it runs and its game data fingerprint | The engine |
| `relayPolicy`, `endpoints` | `never` lists the game port at each address it heartbeats from (IPv4, IPv6); others list none | The master |
| `latencyMs` | Measured UDP round trip to a game port, relay or tunnel. A row without a reading says why ([Relay ping](#relay-ping)) | `rust/bfe-online` |

Fields a server leaves out, or that fail the master's checks, are null; a
listing from an older server has none of the newer ones. A server's text is
the operator's: show it as plain text.

The front end's server browser (`rust/bfe-shell` and `rust/bfe-client`,
[shell.md](shell.md)) displays the server list, filters, sort order and
connection details. Sponsor links open in the system browser only after
validating an `https:` URL.

### Relay ping

In **Options → Online Options**, set **Server Browser Privacy** to choose
how the native Internet list measures ping. LAN and manual Direct Connect
are separate.

| Mode | What the browser sends | What a listed host can see |
| --- | --- | --- |
| Standard (default) | A UDP version check on the listed game port, then a request through the directory if the port is silent. For other servers, a UDP probe through the offered tunnel or server relay | Your IP address can be visible to the host and tunnel provider |
| Private | A UDP probe through a separate client TURN allocation. Direct-only listings show OFF | The client relay address in place of your IP address |
| Disabled | No automatic checks. The directory still supplies the list | No ping request |

Both UDP modes use signed directory signalling. Hosts receive the player's
directory ID. The directory and connectivity services still see the player's
connection. Standard uses a version 1 offer with the public IPv4 address
obtained through STUN for TURN permissions. A tunnel can answer even without
a STUN result. Private uses a version 2 offer with the client relay's
address. If a distinct public relay address is unavailable, it skips the
check. It never retries directly.

A direct-only server answers a version check on its game socket. The reply
echoes a random number from the request. This measures the round trip
without starting a session or reserving a handshake. Only a join verifies
the server's identity.

If the port is silent, the browser sends a version 3 latency offer through
the directory. It includes public addresses only for the address families
the server lists. The server can open its router for the check and name
another port at a listed address. It limits these requests separately from
joins. Older hosts ignore this offer. They can still answer a direct check
or a real join if the game versions match.

JOIN tries the listed addresses first. If the server information or the
UDP game port fails to answer, JOIN asks the host through the directory
to open its router. A direct-only host still uses no relay. Password
requirements, identity checks and game version requirements still apply.

The selected row goes first. Up to 12 listings are checked per signalling
batch, at least 26 seconds apart. The browser sends one offer per server
in a batch, spacing offers at least 100 milliseconds apart. It can retry
a silent server in up to two more batches per refresh.

| PING shows | Meaning |
| --- | --- |
| A number | The measured round trip in milliseconds |
| `~` and a number | A previous reading for the same listing, up to five minutes old, while the browser checks again |
| `…` | The check is under way or waiting for its turn. GAME INFO says CHECKING |
| NO ANSWER | The browser received no ping reply. A join may still work |
| OFF | Server Browser Privacy does not allow this check |

Private shares one short-lived client allocation across a batch. Timing
starts when the client sends the UDP query and ends on the expected reply
from the same endpoint. The measurement includes the trip to the game
process and back, excluding signalling and setup.
The extra hop in Private can raise the reading.

**Always Use Relay** is a separate option, off by default. When enabled,
a native online join offers only the player's relay address and sends the
game through TURN. Joining, spectating and reconnecting require a working
IPv4 relay and a compatible server. Direct-only listings cannot be joined.
A failed relay never triggers a direct retry. Choose Private or Disabled
as well to keep Standard browser checks from exposing your address before
you join.

An external server may offer both its tunnel and TURN. The first valid
result fills the ping column. Actual gameplay may choose a different path.
An automatic server always offers a TURN check. If players reach it
directly, the reading includes the detour through the relay. Automatic
servers from before Preview 502 offer the check only behind a router. The browser check never requests the host's hidden game address.
Only public IPv4 destinations are eligible. Direct, LAN and Classic listings
keep their own measurements.

The game server shares at most one separate TURN allocation among 16
browser requests per 25-second window. Each query is valid once for up to
five seconds, with an equal-size reply. No player slot or game route is
created. The same browser may ask three times per window. A reply taking
over 2.5 seconds does not count. Ping results from an older
refresh cannot update the current list.

### Sponsor logos

A sponsored server shows its sponsor's logo in its row and in GAME INFO. The
online directory decides which servers are sponsored; a server that announces
a logo without being sponsored there shows none. The client fetches a logo
only from the directory it reads the list from
(`GET <directory>/v1/logos/<sha256>`, sending the online notice header and
nothing that names the player), never from the game server or the sponsor's
own site, so no third party learns who browses the list. The picture is
treated as hostile: fetched off the interface thread with a 6 second limit,
over `https:` only and never following a redirect, at most 256 KB and
1024x512 pixels, PNG only, its bytes must hash to the name the list gave, and
it is decoded by the `png` crate (safe Rust). A good logo is kept on disk under
its hash (`<cache>/sponsor-logos/<sha256>.png`, checked again on every read;
at most 64 files and 16 MB, the oldest removed first). At most 64 logos are
held and 64 waiting at once; more sponsored servers than that show no logo.
A logo that is missing, slow or broken is not drawn and the row looks as it
does without one; a failed logo is asked for again after five minutes. LAN
rows and a server's own `/info` reply never carry a logo.

Names and the other text a server lists are drawn without control
characters, line or paragraph separators or direction controls; the directory
refuses a name with one and the LAN list leaves such a server out.

## For operators

In the server's `config.json` ([native-server.md](native-server.md)):

```json
{
  "name": "Example Server | Duels",
  "description": "Bespin: Cloud City only, Clone Wars then Galactic Civil War. No bots; teams are assigned.",
  "location": "Chicago, US",
  "sponsor": {
    "name": "Example Sponsor",
    "url": "https://example.com/",
    "logo": "https://example.com/images/logo.png"
  }
}
```

The server reads it when it starts (an update restarts it).

A logo: put a PNG of at most 256 KB and 1024x512 pixels beside the server's
state (or anywhere it can read; a regular file) and name it in
`sponsor.logoFile` (relative to the state folder, or absolute). Without
`logoFile`, the server fetches `sponsor.logo` (an `https:` address) once when
it starts, never following a redirect and never from a private or loopback
address unless `"logoAllowPrivate": true` is in `sponsor`. It sends the logo
at most once a minute (ten minutes after a refusal). The server
announces the picture's SHA-256 with its listing and sends the bytes to the
directory when the directory asks, which it does only for a server it
sponsors; to be sponsored, ask the directory's operator (for the project's own,
open an issue in its repository) and give your server's ID (the `Online
server identity` line of its log, or `id` in its `/info`). The service log
says `Sponsor logo sent to the directory` or why it was not taken.

```json
  "sponsor": {
    "name": "Example Sponsor",
    "url": "https://example.com/",
    "logoFile": "sponsor-logo.png"
  }
```
