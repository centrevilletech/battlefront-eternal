# Dedicated server updates

A dedicated game server can update itself the way the desktop client does
([desktop-updates.md](desktop-updates.md)): it follows the same signed
release channel, so it runs the `bfeserver` of the newest release, on game
data that release's own tools prepared, which is what every player's client of
that release has. A server set up without the updater is updated with the
server archive's `install-server.sh` instead (below).

## Pelican and Pterodactyl

Use the [Pelican egg](../build/native/eggs/egg-battlefront-eternal.yaml) or
the [Pterodactyl egg](../build/native/eggs/egg-pterodactyl-battlefront-eternal.json).
The panel runs the updater in the server container. It needs a Linux release
that includes `resources/host-runtime/update/egg.js` and the native server's
`stop-if-empty` command. Preview 502 predates both. The installer checks
for the launcher and reports when it is missing.

1. Import the egg, select its Node.js 24 image and allocate the game port for
   UDP and TCP. Keep the loopback operator port private. Reserve space for
   your games, the current and previous libraries and a new preparation.
2. For an existing server, back up its files, stop it when empty, update the
   egg and the startup command, then run the panel installer once on the
   existing volume. Keep `bfe-state/`, the game installations and prepared
   data in place. The installer verifies the release signature and package
   checksum. Subsequent engine updates run without a panel reinstall.
3. Supply your own game files. With SFTP, leave the Steam fields blank and
   upload the full `GameData` folder under `game/`. For both games, use
   `game/swbf1/GameData` and `game/swbf2/GameData`. The egg also recognises
   `retail/` and checks it first when **Retail Directory** is blank.
   For `retail/<game name>/GameData`, set **Retail Directory** to `retail`
   (`BFE_RETAIL_DIR=retail`). A value that selects the server root itself
   (`.` or its full path) checks the server root and its
   immediate children first. Only if no game is found there does the
   updater also check the folders in `retail/`. Other explicit paths
   select just that installation or the folder containing both. Alternatively, on
   x86_64 select **Steam Games** and supply the credentials of an account
   that owns those games for installation. Clear the Steam fields afterwards.
4. Start the server. Preparation runs automatically, one job at a time.
   Watch the console for `bfeserver-egg: Ready on`. Allow enough time for
   the first preparation in the panel's startup timeout. The game port
   follows the allocation. Server Name and Max Players initialise a new
   [configuration](native-server.md). Edit the existing `bfe-state/config.json`
   to change settings or the rotation. The egg keeps the server identity,
   moderation database and online listing choice in that directory.

The panel volume must be writable. Paths are relative to the server's working
directory. The launcher can use an existing library at `prepared/` or
`bfe-data/`, including its `mods/` directory. If your setup script uses
different paths, set **Existing Prepared Data** and **Server State** to the
corresponding folders before starting. The launcher puts new releases, working
files and replacement libraries under `bfe-managed/`. Leave that folder to
the updater. It never rebuilds a library in place or downloads games from
Steam during automatic maintenance.

Every five minutes the launcher asks the running server whether it is empty.
Players, spectators, connecting clients or an unavailable answer defer the
check. Bots can stay. When an update is ready, the server checks again and
closes admission in the same operation. This protects a player who joined
during the download. The launcher waits for a clean stop before preparing
new data so the match and the preparation workers do not compete for memory.
It checks data even if the release is unchanged. Set **Automatic Updates**
to `0` to keep the installed release while retaining automatic data repair.

The launcher verifies the playlist, network contract and advancing server
ticks before keeping the new version. If preparation or startup fails, it
tries the last working server and library and retries later while empty.
After three failed attempts it leaves that release alone for a day or until
a newer one. Delete `bfe-managed/attempt.json` to try again sooner. After an
interrupted attempt, the next start runs the working version first. If the
rotation plays a game whose original files are missing, the launcher keeps
its prepared data instead of rebuilding without it.
Check the panel console and `bfe-managed/failed-prepare.log` for missing
retail files or storage problems. A panel stop during preparation leaves
the last working pair intact. The next start discards unfinished work.

To change the panel imports, edit [the generator](../build/native/eggs/generate.py)
or [the installer](../build/native/eggs/install.sh) and run
`python3 build/native/eggs/generate.py`. Test both with
`python3 -B tests/test_server_eggs.py` on Linux with Node.js 24.

## The updater

The updater is a small Node.js program (Node 22.13 or later, at
`<root>/node`), the one servers have run since before `bfeserver`. Every
Linux release carries it in `resources/host-runtime/update/`, beside what it
installs, so each release brings the updater that installs the next one. A
systemd timer (`bfeserver-update.timer`) runs it five minutes after the last
run ended, at idle CPU and disk priority:

1. **Check** the channel (`development-preview`). Nothing happens unless a
   release is newer than the one running and has not failed here.
2. **Install** it into `<root>/versions/<version>/`: of the release's Linux
   build only `resources/host-runtime/`, `resources/tools/` and
   `resources/toolchain/`, each file checked against the signed manifest.
   Files an installed version already has are hard-linked, so a typical
   release downloads a few megabytes.
3. **Prepare its game data** from the installation selected by `retail`.
   Set it to one installation or a folder holding both. The release's tools
   run under the server's user and write to a new `<root>/data/<key>`.
   Releases can share the same prepared library when its inputs match.
   The existing server keeps playing during preparation.
4. **Check** the release: its network contract (`bfeserver --contract`) and
   that every map of each server's rotation is prepared.
5. **Swap, once nobody plays.** The player count comes from the game port's
   `/info`; a server that is down or in a fault has nobody on it. With nobody
   on, the updater stops the service, points `<root>/server`, `<root>/engine`
   and `<root>/game-data` at the new release and its data, starts it and waits
   up to three minutes for health on `/healthz`: running, multiplayer ready,
   the release's network contract, ticks advancing. If it fails, every link
   goes back, the old release starts again, and the new one is set aside until
   a newer one arrives. With players on, the next run looks again; the work of
   steps 2 to 4 is kept. After a swap the timer runs the new release's
   updater (`<root>/update`).
6. **Clean up**: versions and game data neither the running release nor
   the one before it uses are deleted.

The server's unit starts `<root>/node/bin/node <root>/server/src/main.js
--serve`: in a release, `server/src/main.js` is a launcher that runs the
`bfeserver` beside it (`server/bfeserver`) with the same arguments and
environment and passes the stop signal on. Units and updaters set up for
the earlier Node.js server therefore run `bfeserver` from their first update
to a release that has it, with their configuration, identity, operator
token, bans and ports.

`<root>/update-state.json` records the running and previous versions, a
release waiting for an empty server, set-aside versions, preparation
failures and the last error. Everything a run does is logged to the journal:
`journalctl -u bfeserver-update`; `<root>/node/bin/node <root>/update/server.js
--status` prints the state.

## The server archive

Hosts that run the server without the updater get the server's files on
their own: every release publishes
`battlefront-eternal-server_<version>_linux-amd64.tar.xz` and
`_linux-arm64.tar.xz` beside the `.deb` in
`https://get.battlefronteternal.com/downloads/latest/`, listed in that
folder's `SHA256SUMS` (signed, `SHA256SUMS.asc`). The `<version>` is the
package version, `0.1.0~preview.N`. `build/native/server-archive.py` packs it
from the staged Linux build the `.deb` is made of, so an archive and its
package hold the same files, and the release host refuses a release whose
archive reaches outside this layout:

```
bfeserver   install-server.sh   tools/   toolchain/   legal/   bfe-tree.json
```

`sudo ./install-server.sh [--game DIR]` in the unpacked archive installs it:

- it copies the archive to `/opt/bfeserver/rust/<version>/` and points
  `/opt/bfeserver/rust/current` at it;
- every systemd unit `bfeserver*.service` that runs a dedicated server (the
  earlier Node.js server's `src/main.js --serve`, or `bfeserver --serve`) gets
  a drop-in, `50-bfeserver.conf`, that starts `rust/current/bfeserver` instead:
  the unit keeps its name, user, state folder and limits, and the server its
  configuration, identity, operator token, bans and ports;
- a server whose game data is not in the release's content format gets data
  prepared from `--game` (the folder holding `GameData`) in
  `/opt/bfeserver/data/<version>`, named by `BFE_DATA_DIR` in the drop-in;
- each server nobody plays on restarts at once; a busy one moves at its next
  restart (`--now` restarts it anyway);
- without any server unit it sets up `bfeserver.service` (user `bfeserver`,
  state in `/var/lib/bfeserver`, or `--state DIR`) and says how to configure
  it with `bfeserver`'s setup menu.

For Battlefront (2004), the generation 20 installer accepts existing
generation 19 data. The only addition is fish, which the client draws.

A machine whose servers follow the channel with the updater needs none of it:
the script says so and stops. Running it again with a newer archive updates
the servers it set up. Removing a drop-in and restarting the unit puts that
server back on what its unit names.

The archive can also run without systemd (a container, LinuxGSM): with it
unpacked into `<bfe>`, run the bundled preparation tool on your installation,
then start the server. For both games, use the folder that holds both
installation folders as `<retail>`. You can also reuse the app's prepared
Battlefront II data by copying its `swbf2/.content` folder to
`<data>/swbf2/.content`.

```sh
<bfe>/toolchain/python/bin/python3 <bfe>/tools/prepare_server.py prepare --game <retail> --data <data> --server <bfe>/bfeserver
BFE_DATA_DIR=<data> BFE_STATE_DIR=<state> <bfe>/bfeserver --serve
```

If an existing Battlefront II server has `.prepare-swbf2.json` directly in
`<data>`, use that same folder for `--data` and the Battlefront II installation
for `--game`. The tool updates the standalone library in place and leaves
`<data>/mods` alone. To prepare both games, choose a separate library folder.

After Preview 508 the server warns at start, and in `--check-content`, when its
data or an enabled mod was prepared by an older version, and prints the command
above filled in for that server. Stop the server before running it. A server
kept up to date by the updater or a hosting egg gets new data by itself.

After a change to the Battlefront II preparation tools, finish preparing
the library before rebuilding each installed mod. Run
`bfeserver mods prepare <id> --game <path-to-Battlefront-II>` with the
server's usual data and state settings. For mod preparation, `--game`
must point to an installation that includes the original
`GameData/BattlefrontII.exe`. Rebuilding keeps the load order and saved choices.

The updater identifies prepared data by its tools and toolchain. For
Battlefront II it also checks the games selected and the executable that
records its mission scripts. Existing server identity, ports, playlist and
operator settings carry over when a release changes.

## Layout

| Path | What |
| --- | --- |
| `<root>/server`, `<root>/engine` | Links into the running version's `resources/host-runtime/` |
| `<root>/update` | Link to the updater the timer runs (a version's `resources/host-runtime/update`) |
| `<root>/game-data` | Link to `<root>/data/<key>` |
| `<root>/instances/<name>/` | Another server's `server`, `engine` and `game-data` links |
| `<root>/versions/<version>/` | Installed releases (`.bfe-install.json` written last) |
| `<root>/data/<key>/` | Prepared game data (flat root for `swbf1`, `swbf2/.content/` subfolder for `swbf2`), owned by root, readable by the server |
| `<root>/retail/` | One owned game installation or a folder holding both, read only by the preparation |
| `<root>/node/` | Node.js, which runs the updater and the launcher |
| `/etc/bfeserver-update.json` | Configuration |

The server's own configuration (`/var/lib/bfeserver/config.json`) keeps
naming `<root>/game-data`; the links move under it.

## Configuration

`/etc/bfeserver-update.json` overrides any of these defaults:

```json
{
  "channel": "development-preview",
  "root": "/opt/bfeserver",
  "stateDir": "/var/lib/bfeserver",
  "service": "bfeserver",
  "user": "bfeserver",
  "retail": "/opt/bfeserver/retail",
  "jobs": 2,
  "health": "http://127.0.0.1:18450/healthz",
  "info": "http://127.0.0.1:18451/info",
  "hold": false
}
```

`hold: true` pauses updates (to keep a hand-deployed build running, say).
`jobs` is how many maps prepare at once, about 0.6 GB each; the unit caps
the updater and its preparation at 1.8 GB so the game servers are never
starved.

`rebootWhenRequired: true` restarts the machine when its own updates ask
for it (`/var/run/reboot-required`: unattended upgrades installed a kernel
or a C library), once every server is empty and at most once in six hours.
The servers' units and the timer are enabled, so all of it comes back by
itself. Exempt the servers from needrestart
(`/etc/needrestart/conf.d/bfeserver.conf`:
`$nrconf{override_rc}->{qr(^bfeserver)} = 0;`), or an upgrade restarts
them while people play.

## More than one server

A machine can run several servers on one installation, each with its own
name, playlist, rules, ports and identity, all on the same release.
`instances` lists them; the default, `main`, is the one the defaults above
describe:

```json
"instances": [
  { "name": "main" },
  { "name": "duels", "healthPort": 18453, "gamePort": 18452 }
]
```

Every other server gets `bfeserver-<name>.service`, its state in
`/var/lib/bfeserver-<name>` (its `config.json`, naming
`<root>/instances/<name>/game-data`, and the identity it creates) and its links
in `<root>/instances/<name>/`. `service`, `stateDir`, `links`, `health`, `info`
and `memoryMax` (1.5 GB) override those. Each server moves to a new release on
its own, once nobody plays on it, so one busy server never holds another back;
the data and the version folders are shared, and a version stays installed
while any server runs it. A server's game port (`gamePort`, UDP and TCP) must
be open to players. LAN discovery (`discoveryPort`, 18452 by default) must be
off (`"discovery": false`) on servers whose game ports include 18452.

## Setting up a server with automatic updates

On a Linux server with systemd, as root, with `<root>` = `/opt/bfeserver`:

1. Copy the owned game to `<root>/retail` (the folder that holds
   `GameData`), readable by the server's user: `chmod -R a+rX`.
2. Unpack Node.js 22.13 or later into `<root>/node`.
3. Copy `resources/host-runtime/update/` of a release (its Linux `.deb`,
   AppImage or installed client) to `<root>/update-bootstrap`, and link
   `<root>/update` to it.
4. Write the main server's unit, `bfeserver.service` (user `bfeserver`,
   `Environment=BFE_STATE_DIR=/var/lib/bfeserver`, `ExecStart=<root>/node/bin/node
   <root>/server/src/main.js --serve`), and its `config.json` naming
   `<root>/game-data` (`bfeserver`'s setup menu writes one).
5. `<root>/node/bin/node <root>/update/server.js --install-units` writes
   `bfeserver-update.service` and `.timer`, the units of further servers, a
   configuration if there is none, and enables the timer.

The first run installs the newest release, prepares its data, and starts the
servers once it is done.
