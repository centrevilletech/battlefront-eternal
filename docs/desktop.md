# Desktop client

The desktop client ships as an installable native application for Windows (`x64`),
Linux (`x64` and `arm64`) and macOS (Apple silicon, `arm64`), bundling the game runtime (`bfe-client`), the
dedicated server (`bfeserver`), the content preparation tools and their
standalone Python, FFmpeg and KTX-Software toolchain. [MULTIPLAYER.md](../MULTIPLAYER.md)
covers the release plan; this note covers what ships, where it installs and how
it prepares game data.

## What ships in the desktop package

Native packages built by `.github/workflows/release.yml` and staged by
`build/native/stage.py` lay out the unpacked application folder as follows:

- `bfe-client` (`bfe-client.exe` on Windows): the native desktop client
  executable (windowing, menus, loader, renderer, audio and UDP client). On
  Linux, a relative `battlefront-eternal` symlink points to `bfe-client` so
  existing desktop entries and CLI launchers continue to work across updates.
- `bfeserver` (`bfeserver.exe` on Windows): the standalone native dedicated
  server executable, used both when hosting a match from the desktop client
  and in the headless Linux server archive
  (`battlefront-eternal-server_<version>_linux-<amd64|arm64>.tar.xz`).
- `resources/bfe-tree.json`: the SHA-256, byte size, file mode and symlink
  index of the packaged tree, used by the in-app updater to reuse unchanged
  files on disk.
- `resources/bfe-release.json`: the build's version, release tag, commit, date
  and update channel (`development-preview`).
- `resources/tools/`: the Python extraction and preparation scripts
  (`tools/*.py`) and `tools/content-version.json`.
- `resources/toolchain/`: the target platform's standalone CPython 3.13
  distribution (with Pillow, numpy, scipy, soundfile and soxr), static
  `ffmpeg`, and KTX-Software's `ktx`.
- `resources/legal/`: `LICENSE`, `THIRD-PARTY-NOTICES.md` and the full license
  texts from `licenses/`.
- `resources/assets/`: the application and Steam icons (`icon.png`,
  `icon-512.png`, `icon-256.png`, `icon.svg`, `steam/`, and the freedesktop
  `icons/hicolor/` theme tree).

## Where packages install

| Package | Default install location | Launchers and shortcuts |
| --- | --- | --- |
| Windows NSIS (`Battlefront-Eternal-<version>-win-x64.exe`) | `%LOCALAPPDATA%\Programs\Battlefront Eternal` (per-user, directory selectable in the installer) | Start Menu and Desktop shortcuts to `bfe-client.exe`; per-user uninstall entry in `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Battlefront Eternal` |
| Linux Debian (`Battlefront-Eternal-<version>-linux-<amd64\|arm64>.deb`) | `/opt/Battlefront Eternal` | `/usr/bin/battlefront-eternal`, `/usr/bin/bfe-client` and `/usr/bin/bfeserver` symlinks; `/usr/share/applications/battlefront-eternal.desktop`; `/usr/share/icons/hicolor/` icons |
| Linux AppImage (`Battlefront-Eternal-<version>-linux-<x86_64\|arm64>.AppImage`) | Runs in place from any folder | Registers `~/.local/share/applications/battlefront-eternal.desktop`, hicolor icons and `~/.local/bin/battlefront` on launch |
| macOS disk image (`Battlefront-Eternal-<version>-macos-arm64.dmg`) | `/Applications/Battlefront Eternal.app` (Apple silicon, macOS 12.3+, signed and notarized) | `Battlefront Eternal.app` bundle in Applications; self-updates in place |
| Linux dedicated server (`battlefront-eternal-server_<version>_linux-<amd64\|arm64>.tar.xz`) | Extracted by the operator (`versions/<version>/` under the server root) | `bfeserver` at the archive root beside `tools/`, `toolchain/`, `legal/` and `bfe-tree.json` |

On Windows, running `Uninstall Battlefront Eternal.exe` removes the installed
application folder, shortcuts, and the in-app update sidecars in
`%LOCALAPPDATA%\Battlefront Eternal` (`versions`, `launches`, `state.json` and
`update.log`), unless the uninstaller is invoked with `/updated` during an
upgrade (`build/native/installer.nsi`, `build/installer.nsh`). Player settings,
identities, saves, prepared game data and hosted server state in
`%APPDATA%\Battlefront Eternal` are never removed by uninstalling.

## Updates

On Windows, Linux and macOS the client updates itself at every launch: the
client binary, the dedicated server binary, the interface, the engine and the
preparation tools, without administrator rights. On macOS the app in
Applications is replaced by the new version once that version has started
properly. Prepared game data is refreshed only when a release changes what
preparation produces. See [desktop-updates.md](desktop-updates.md).

## Installing through Quiver Launcher

[Quiver Launcher](https://quiverlauncher.com) lists the game in its catalog
as [Battlefront Eternal](https://quiverlauncher.com/apps/star-wars-battlefront-battlefront-eternal),
under Star Wars: Battlefront. Searching it for Battlefront Eternal or
Battlefront II finds that listing. One installation plays both games, and
either original PC game on its own is enough: players supply their own
copies, as with a direct download, and no game files come with the app.

**Get** installs one file of a GitHub release. It should be the one for the
computer in this table (0.1.0-preview.N stands for that release's version):

| Computer | File Quiver should install | What Play starts |
| --- | --- | --- |
| Windows x64 | `Battlefront-Eternal-0.1.0-preview.N-win-x64.exe` | The installer puts the game in Quiver's folder for it; Play starts `bfe-client.exe` there |
| Linux x64 | `Battlefront-Eternal-0.1.0-preview.N-linux-x86_64.AppImage` | That AppImage |
| Linux ARM64 | `Battlefront-Eternal-0.1.0-preview.N-linux-arm64.AppImage` | That AppImage |
| macOS, Apple silicon | `Battlefront-Eternal-0.1.0-preview.N-macos-arm64.dmg` | `Battlefront Eternal.app`, copied out of the disk image |

Every release also carries files for other programs and other jobs: the
dedicated server archives (`battlefront-eternal-server_...tar.xz`), the
in-app updater's payloads (`update-...tar`), the unsigned Mac build the
signing Mac takes (`macos-arm64-unsigned-build-input.tar.zst`), Debian
packages and source archives. None of those is the game to install. If
Quiver offers one of them, do not install it: open the app's Releases tab
in Quiver and pick the file for your computer from the table instead, and
tell us (a server archive would start the headless server, not the game;
the updater payloads hold no program at all; the unsigned Mac build is not
the signed and notarized one).

The first **Play** reaches the normal game setup, as a direct install
does: the game looks for each original game in Steam, GOG and the other
places it knows, says what it found and prepares it (below, "First
launch"). Settings, prepared game data, identities and mods are shared
with a direct installation, because they live in the user folders every
install uses ([desktop-updates.md](desktop-updates.md), "Where updates
live"), never in the folder Quiver keeps the program in. An installation
that is already there is reused as it is.

Updates work as they do for a Debian package once Quiver's catalog has the
game's `recomplauncher.json`, which is how Quiver tells the game that it
keeps it. Started that way, the game still checks for new versions and says
when one is out, in the menus and in Options, UPDATES, but Quiver installs
it: the game's own updater does not also download a copy into the user
folder, so the two never install over each other or take the game back a
version. Until then the game updates itself as usual when Quiver starts it.
Quiver offers a release after its 48 hour wait, unless the player chose to
get updates right away in Quiver, so the newest version can reach a Quiver
library days after it reaches a direct installation. Starting the same
installation without Quiver, by running the AppImage, the installed program
or the Mac app itself, updates it in the usual way again. Quiver has no
build for Intel Macs or for Windows on ARM, because the game has none; on
Linux it installs the AppImage, not the Debian package.

## Installing on macOS

The Mac build is `Battlefront Eternal.app` in a disk image: open the image and
drag the app to Applications. It needs Apple silicon and macOS 12.3 or later
(the newest minimum among the programs it bundles, read from them when the app
is built; the client itself starts on macOS 11). It
holds the client, the dedicated server and the preparation tools, and keeps
its settings, prepared game data and updates in
`~/Library/Application Support/Battlefront Eternal`. Removing the app is
dragging it to the Trash; that folder stays until it is deleted by hand.

The published Mac build is signed with a Developer ID certificate, uses the
hardened runtime with no entitlements, and is notarized by Apple with the
ticket stapled to the app and to the disk image
(`build/native/sign-macos.py`), so macOS opens it without a warning. The app
that the workflows build is signed ad hoc: it runs on the Mac that built it,
and on another Mac Gatekeeper refuses it until the player allows it in System
Settings, Privacy & Security.

## Player control settings

In **Options > Control Options > Utilities**, choose a game and bind a keyboard
shortcut for all its seats. **F12** saves the battle view, including the
HUD, without opening the pause menu. A short message reports success,
cancellation or failure. Look for PNG files in the `screenshots` folder next to
`player-settings.json` (on Windows, `%APPDATA%\Battlefront Eternal\screenshots`).
**Esc** always opens the pause menu. You can add a second pause key.
The backquote key toggles the stats line by default. Replay and spectator
controls take priority while those modes are active. In a binding prompt,
press **Backspace** to clear the shortcut or **Esc** to cancel.

Utilities stores only changes to screenshot and pause keys in
`values.utilityBindings`. The 2004 keys are `screenshot` and `pause`,
and the 2005 keys are `screenshotSwbf2` and `pauseSwbf2`. The stats line
uses the existing `presses.stats` bindings. Different 2005 seat bindings
stay in effect until you change that row or reset the Utilities tab.

One player profile holds bindings for both games. In the `values` object of
`player-settings.json`, `keyBindings` and `flightBindings` hold the 2004
game's ground and starfighter overrides. The corresponding 2005 keys are
`keyBindingsSwbf2` and `flightBindingsSwbf2`. The ground map groups actions by
`infantry`, `vehicle`, `jedi` and `turret`. The flight map holds starfighter
actions. Each action stores its ordered list of physical input codes.
An empty list unbinds one action.
The native writer sets the top-level `swbf2ControlsVersion` to 1 when either
2005 map has overrides. Unmarked records use the released reader. Editing
a 2005 binding on a partial profile saves the effective 2004 settings in a
complete record. Opening that record in a released client preserves the 2004
bindings. Saving it there discards both 2005 maps, so the next 2005 session
uses the defaults. Instant Action uses the controls for the playlist entry
being played. Online battles use the game confirmed by the server at each
join, including when it moves to the next battle.

Clients sharing a settings folder write to separate temporary files. Each
rename publishes that client's saved settings atomically.

If the client or desktop cannot read a nonempty settings file, it keeps the
original bytes beside the replacement. For `desktop-settings.json` it checks
`desktop-settings.json.bak`, then `.bak.1`, `.bak.2` and so on. It stops at
a matching copy or an unused name. If it cannot read the original bytes or
keep a backup, the save leaves the current file in place. A client built on
its own continues to read extension keys in player settings as literal keys.

The same rule covers `player-settings.json`, standalone interface settings
files, `online-consent.json` and `prepare-timings.json`. Steam registration
keeps a copy of `shortcuts.vdf` if its binary shortcut reader cannot read it.
Linux desktop registration keeps a copy of a `battlefront` launcher command
it cannot read as text. The updater replaces its launch history in `state.json`
without a backup. Confirming **Replace** in the export dialog replaces the
chosen `.bfepack` file without a backup.

## Prepared content compatibility

Prepared content for Star Wars: Battlefront (2004) (`swbf1`) stays directly
under the content root (`<content>/{maps,sides,common,audio,.prepare.json}`),
where earlier releases keep it, so released and newer builds share one folder
in either direction without moving files (including read-only folders).
Prepared content for Star Wars: Battlefront II (2005) (`swbf2`) lives in `<content>/swbf2/.content/`: the same internal
folders, `scripts/` and whatever else its preparation writes, the record
`.prepare-swbf2.json`, and the marker `.bfe-family.json`, which is only ever in
that inner folder. Released builds skip folders whose names start with a dot
when they search for content, so builds from before Battlefront II support do
not find the 2005 tree by themselves. When the only prepared game is
Battlefront II, the main menu opens and the 2004 game can be added from there
(below, "Both games").
This build treats a folder as 2005 content when it holds a regular 2005 record,
or when it is the physical `swbf2/.content` interior and holds the marker,
unless a 2004 record the released reader accepts as current lies beside it.
Every other folder keeps its released 2004 selection, including a flat 2004
folder named `swbf2` with an obsolete marker or a missing, damaged or extended
record. Pre-change `.bfepack` archives
import directly into `<content>/` as `swbf1`; 2005 exports use format
`battlefront-eternal-swbf2-content`, which builds from before Battlefront II
support decline.

`tools/content-version.json` is shared by the Python preparer and the desktop
startup check (`rust/bfe-desktop`). Increase its map, side or common generation
when generated gameplay assets change (common: what every side shares, its clips
among them; stored in `.prepare.json` as `commonVersion`). The packaged client
reads the same external resource as Python; the installer smoke test imports it
inside the actual package archive.
After the application update check, startup checks the state, map, side and common
versions of every selected, imported, managed or discovered content folder.
Outdated or unfinished content prepares again before the menu opens, from the
installed copy: without asking when it is the copy the player confirmed before
or the one this folder was prepared from, else after the confirm screen
(below, "Asking first"). For imports, original retail archive hashes must
match before relocating and reusing checkpoints; otherwise preparation uses a
separate managed folder and leaves the import intact. Interrupted work resumes
on the next launch. Failed preparation stays on the loader with a retry action.
Current imports still work without Steam. If an outdated import has no local
source, the loader asks for the original installation or a current content
export rather than opening the menu with incompatible data. Explicit developer
`--content-dir` / `BFE_CONTENT_DIR` overrides remain unchecked.
The runtime content fingerprint check is still enforced when joining a server;
startup generation checks do not detect arbitrary edits or corruption.

Updating the executable alone cannot update a dedicated server's game data.
Refresh its prepared data from the same generation as the clients, including
map JSON, prop animation and collision binaries, common and side definitions.
Keep the previous server directory until health and a player join are verified.
Texture quality and operating system do not require different gameplay hashes.

Preparation must give the same bits on every platform, because the server's
data and each player's are prepared apart and compared to the last bit. The
tools therefore never take `sin`, `cos`, `atan2` or `x ** y` from the
platform's C library, whose last bits differ between glibc and the Windows
runtime: `tools/portable_math.py` computes them exactly, and square roots use
`math.sqrt`, which is exact everywhere. Paths the outputs record take each
name's spelling on disk (`tools/zero_addon.py` `child`), not the code's:
Windows finds `SIDE` where the disk says `Side`, and Linux does not.
`tests/test_portable_math.py` fails on a platform math call in a tool whose
output the fingerprint reads.

A tool change that alters any fingerprinted output needs a new generation,
even a small one: the clients prepare again, and so must the server. Before a
server deploy, prepare fresh and in full from the owned install with the
release's engine, and compare it with the staged data (a server's own
updater always prepares fresh data, [server-updates.md](server-updates.md)).
A stage that reuses earlier content keeps whatever an earlier tool wrote.

Map generation 15 adds the sky's flyers: a `sky/` folder beside
`map.json` on the five maps whose battles draw ships (`tools/zero_sky.py`). It
is presentation only and outside the fingerprint; `map.json` and every
fingerprinted file come out byte for byte as at 14 (all 30 battles match).
So clients and servers at 14 and 15 still play together; a client prepares its
maps again once on update (every map step, then the catalog, environment and
texture steps after them, as for any map generation) and draws the ships only
after that. A server needs nothing new; its updater prepares a fresh data folder
for the release anyway, as it does whenever the tools change
([server-updates.md](server-updates.md)).

Map generation 16 adds the Enhanced sky's flyers:
`sky/flyers.json` also lists each battle's era classes (`enhanced`, with
each class's `era`), and `sky/` holds their models from the side archives,
so Bespin: Platforms gets a `sky/` folder too
([environment-effects.md](environment-effects.md), "Enhanced"). It is
presentation only and outside the fingerprint; `map.json` and every
fingerprinted file come out byte for byte as at 15 (all 30 battles match),
so clients and servers at 14, 15 and 16 play together. A client prepares its
maps again once on update and draws the Enhanced sky's ships after that; a
server needs nothing new.

Map generation 20 keeps the fish of the two maps that have them
([formats.md](formats.md), "Fish"). Updating a generation 19
library reads the missions and writes only the fish files for completed
maps. Earlier generations still need the previous map changes. Fish affect
neither content fingerprint nor play digest. Prepared Battlefront II data
stays as it is.

## Moving prepared content to another computer

Choose **EXPORT CONTENT** on the main menu to save one `.bfepack` file. With
both games prepared, the app asks first: **BOTH GAMES** in one file, or
**BATTLEFRONT (2004) ONLY** or **BATTLEFRONT II (2005) ONLY**. With one game
prepared it saves that game. The file includes the prepared maps, textures and
their KTX2 copies, the 4x HUD, the movies' list, the Enhanced sound when it was
prepared, SHA-256 checksums, and the unchanged preparation checkpoint/version
records. It excludes the engine, player identity, settings, saves and
preparation locks. Files the prepared content shares (the 2005 game shares
sound banks, streams and scripts between its maps through hard links) are
stored once, so the file is about the size the prepared content takes on disk,
not the size of every name copied out: a 2005 collection is about 5.5 GB in the
file and on disk, against about 40 GB as plain copies, and a file of both
games is about 9.6 GB. Identical filename case
variants work on Windows as well as Linux. Export is unavailable while
preparation runs.

On the other computer, install the desktop client and choose **COPY FROM
ANOTHER COMPUTER** on first launch, or **IMPORT CONTENT** on the main menu.
Select the file and wait: the screen names the game it is copying, one row per
game, and the time left. Then choose **MAIN MENU**. That computer needs neither
a Steam directory nor the preparation toolchain. Imports stage in a new folder
and become active only after every checksum passes. Cancellation or a damaged
archive leaves the previous content selected. Importing one game keeps the
other game this computer has prepared: it is brought into the new folder too,
as hard links when both are on one drive, so it takes no extra space. A file
holding a game this version cannot play, or 2005 content prepared by another
version of the tools, is refused before anything is written. An import that
was interrupted (the window closed, the computer stopped) leaves nothing in
use; its unfinished folder is removed the next time the app starts or imports,
and the import is simply run again.

Shared files become hard links on NTFS (Windows), APFS (macOS) and the usual
Linux file systems. exFAT and FAT drives have no hard links: there each shared
file is copied, so the 2005 game needs its full plain size, and the import
checks the free space for that first and says so. Allow about 5.5 GB free for
the 2005 game and about 4 GB for the 2004 game on an ordinary drive, plus space
for the file itself.

How the file is laid out: a pack of one game is the archive earlier versions
write and read (a stored ZIP whose first entry, `bfe-content-manifest.json`,
lists every file with its size and SHA-256, and lists each file that shares
another's bytes as an alias of the first path). A pack of both games keeps each
game's archive whole under a folder named after the game (`swbf1/`, `swbf2/`),
behind a small index (format `battlefront-eternal-content-pack`, version 2)
that names the games and their sizes. Versions before this one decline a pack
of both games without writing anything; a one-game file from this version
still imports into them. Reading and writing stream in 64 KiB pieces, so even
the 2005 game never needs more than a few hundred MB of memory.

For later world updates, prepare and export a refreshed collection on the
computer with the original game. An export also records original `.lvl` hashes
when the source is available. If an imported collection is later attached to a
matching Steam installation through Choose Game Folder, those hashes verify
the source and relocate its preparation checkpoint. Current pipeline versions
still decide which stages must rerun. A changed source falls back to normal
preparation. Re-exporting on a computer without Steam retains the provenance.

Online browsing and public hosting share an accessible, scrollable privacy
dialog. Buttons occupy their own row; keyboard input stays in the modal.
Accept waits for an atomic local save, prevents duplicate submissions, and
shows a retryable error on failure. A failed save never enables online access.

## First launch: finding and preparing the game

Retail data is never packaged. On launch the app shows its loader
and decides, in order (`rust/bfe-desktop/src/discover.rs`):

1. `--content-dir=<folder>` or `BFE_CONTENT_DIR`, or a data folder the player
   chose: used as it is.
2. The Steam copy of Star Wars: Battlefront (2004), app `1058020` (and
   Star Wars: Battlefront II (2005), app `6060`, beside it), found by
   discovering the platform's Steam roots (the registry on
   Windows; native, Flatpak and Snap installs on Linux; on macOS also the
   Windows Steam client's folder inside Wine bottles, see "macOS" below), every library in
   `libraryfolders.vdf` (`steamapps/` and `config/`), and the folder the app
   manifest names in any of them. A `steamapps/common` folder that only looks
   like the game counts only after the GOG copy (below, "Asking first").
   When Steam's records name no library holding it, every drive is looked at
   where libraries usually are (`SteamLibrary`, `Steam`, `Games\Steam` and
   the like), each look bounded so an absent network drive cannot stall
   startup: a library on another drive is found either way. Each family's
   validator checks its own positive markers: 2004 requires
   `GameData/Data/_LVL_PC/SIDE` and `Common/<language>/common.lvl` (so a pure
   2005 tree is never accepted as 2004), while 2005 requires
   `GameData/BattlefrontII.exe` and `common.lvl`, `core.lvl`, `mission.lvl`,
   `ingame.lvl`, `shell.lvl` directly under `GameData/data/_lvl_pc/` beside
   `side/` (no `AddOn` folder required). The desktop UI runs startup and
   folder-picker checks for the 2004 game, and for the 2005 game beside it
   where the build plays that game (below, "Both games"); when the app's own `game-data`
   folder (in its user data folder) was completely prepared from that copy,
   with the add-ons it has now, the main menu opens; otherwise the app asks
   before preparing (below, "Asking first").
3. Without a Steam copy, the GOG copy, prepared the same
   way: it has the Steam copy's layout (`GameData/Battlefront.exe`,
   `GameData/Data/_LVL_PC`). Found where GOG's records say: each game's key
   under `HKLM\SOFTWARE\WOW6432Node\GOG.com\Games` (GOG Galaxy and the
   offline installers write one, with its `gameName` and `path`), and Heroic
   Games Launcher's `gog_store/installed.json` (native and Flatpak on Linux,
   macOS, Windows). Then, after any folder that only looks like Steam's copy,
   a folder whose name says Battlefront where GOG games usually go:
   `GOG Games` and `GOG Galaxy\Games` on each Windows drive,
   `~/Games/Heroic`, and those Windows folders inside Wine prefixes
   (`~/.wine`, Lutris's in `~/Games`, CrossOver's and Whisky's bottles,
   Bottles prefixes, the prefixes Heroic gives its games). After Steam and
   GOG, discovery also checks Heroic's Amazon Games (`nile`) library,
   Windows and Wine registry records for retail disc (LucasArts), Origin /
   EA App, and Amazon Games installs, and the standard `LucasArts`,
   `Origin Games`, `EA Games`, and `Amazon Games/Library` folders on Windows
   drives, in the home folder, and inside Wine prefixes. Steam's copy wins
   when there are both, as the project's reference edition.
4. With no copy to prepare from: the app's `game-data` folder if it has data,
   then extracted data elsewhere (a checkout's `public/`, a `game-data`
   folder beside the executable or AppImage, `battlefront-eternal/public` in
   the usual code folders, then a bounded home folder search).
5. Nothing: the loader offers CHOOSE GAME FOLDER, COPY FROM ANOTHER
   COMPUTER, SEARCH AGAIN, STEAM STORE and GOG STORE (the stores open both
   games' pages where the build plays both; GET IT ON STEAM and GET IT ON GOG
   for the 2004 game otherwise). The copy accepts a `.bfepack` export; the
   folder picker accepts a game installation from any store or disc (the
   folder holding `GameData`, any nested subfolder down to `_LVL_PC`, or a
   mounted disc or direct folder whose readable `Data/_LVL_PC` or `_LVL_PC`
   archives sit at its root) or prepared data. Choosing an unrecognized folder
   explains what is missing (or why an installer disc, console disc, or
   unsupported layout cannot be read). An installation chosen there is
   shown on the confirm screen
   first. The 2004 installation the player prepares from is kept in top-level
   `gameDir` (and preparation records in top-level `preparations`) in
   `desktop-settings.json`, unchanged from earlier releases, and looked at
   before Steam's and GOG's. Non-2004 game families store their own entries
   under `games.<family>` (such as `games.swbf2`) when used.

### Both games

Where the build plays the 2005 game, startup looks for it beside the 2004
game (`rust/bfe-client/src/app/games.rs`; the 2004 search is unchanged) and
looks at the 2005 tree of the content folder. Either game prepared opens the
main menu; the other is added from there (`add_game`), without a restart. The
first-run screens say in words what was found and where ("Battlefront (2004)
found in your Steam library. Battlefront II (2005) not found: that is fine, you
can add it later from the main menu."), what happens next,
and keep the folders behind SHOW FOLDERS. One PREPARE prepares every copy whose
check passed, the 2004 game first, in one run: the preparing screen names the
game, the games before and after it, what the player can do meanwhile and what
closing the window does, a bar of the expected work with its named steps, and
the time left for this game and in all. The time left blends the expected step
times (corrected by this computer's measured speed) with the time the work done
took; the shown value counts down with the clock, eases to a lower estimate
within seconds and holds still while a higher one stands: it never rises. A
step that runs past its expected time is said to be taking longer than
expected. The found card gives no time: the plan does not know a slow drive or
what else the computer is doing.

The time comes from this computer (`rust/bfe-client/src/app/pace.rs`). The
client measures one core (a short integer loop) and counts the cores while it
looks for the games. Each kind of step (an army, a map, a battle's sound, ...)
has a pace: the seconds a step takes and how many run at once, the steps of a
kind's first wave apart from the rest where they differ. A kind's reference
time follows the threads its steps get on this computer. The first 2005 battle
sounds make the sound every bank shares: their time is that work (from the
sound still to make, which the plan's step sizes give) spread over the threads
the first wave gets; the rest of the game's first twelve banks are paced apart
on a computer that runs fewer at once. A kind's pace is what this run
measured, else what this computer measured in its earlier preparations
(`prepare-pace.json` in the user data folder, written after every game), else a
reference computer's measured pace scaled by the one-core speed and by how
this run compares with it. The time left is the remaining steps run through the
tools' own order: as many at once as there are cores, each kind's own limit,
and the kinds each kind waits for (both games' tools run maps and armies as
many at once as their memory allows, at most six). A 2005 map runs about twice as long while the effects
packs run beside it, so the simulation slows it while they run and a map
measured beside them counts by its time alone. The 2005 tools report a finished
step without its time, so the client times it from its start. A long step can say
how far it is: `prepare.py` asks the tools a step runs for progress
(`BFE_STEP_PROGRESS`) and passes their `@@` progress lines on as that step's
progress; the battle sound tool counts the sound it has made by length. The
estimate trusts a step's own rate more as it comes along, and reads progress
as time gone where few steps run at once; where many queue for the same files
a tool's progress runs behind its time, and the estimate allows for that.

The installation check names an archive that is shorter than its header
declares (cut off, as an unfinished download leaves it; every archive of both
games is exactly as long as it declares) and a preparation refuses to start on
one: the archive readers stop at the cut, so a cut army would otherwise be
prepared in part without a word. For the 2005 game the check records every
mission of the game's own list, so its counts (and the first screen's time and
space) are the whole game's.

A 2005 preparation needs the mission recorder: the client is that recorder
(`bfe-client --mission-recorder`, the same commands as `bfe-script-tool`) and
passes itself to the tools (`BFE_SCRIPT_TOOL`, `BFE_SCRIPT_TOOL_ARG`) unless one
is named already.

Before a fresh preparation the app checks that it can write its `game-data`
folder and that the drive has room for the expected output (the check's map,
army and battle-sound counts times the measured bytes of each); a full drive met
during preparation is recognised from the tools' own words. Each stop says what
happened, what was kept and the one thing to do. A preparation that did not
finish, or content an update made out of date for the same copy, continues by
itself on the next start once the copy is checked. The first start of a new
release that has prepared sound files shows UPDATING SOUND FILES before the
menu (recorded in `sound-maintenance.json` in the user data folder); later
starts go straight to the menu. While the app looks for the games (under 0.7 s)
and while the menu loads, the page shows its logo alone. The log names when the
window, the first frame, the first screen to act on and the menu appeared, and
the longest wait between two frames (`startup:` lines), and the preparation's
progress every half minute (`preparation:` lines).

### Asking first

Discovery collects every copy it can find, each once (`rust/bfe-desktop/src/discover.rs`),
in the order the confirm screen offers them: the folder the player chose,
Steam's own copy (the one its app manifest names) in any library, then GOG's
(where GOG's records say), and only then folders that merely look like the
game: another folder in a library's `steamapps/common` (a copy placed there
by hand, perhaps modded), a Battlefront folder where GOG games usually go, or
one found on a drive. So a hand-made copy in one library no longer wins over
Steam's own copy in another.

Before anything is converted, the app runs `tools/prepare.py --check` on the
copy (`tools/prepare_check.py`, about a second; it only reads, and writes
nothing). It goes through the tools' own paths, so it reports what a
run would trip over, in plain words, with paths from `GameData` on:

- a folder or archive the tools read that is missing, empty, or isn't a
  game archive (every one starts `ucfb`): the shell's archives, every stock
  map's world, every army its battles field and every battle's sound. Folder
  and archive names match without regard to letter case on Linux as well,
  checking the exact canonical spelling first;
- a `Common` or `Shell` folder in which no language folder (`ENG`, `FRE`,
  whatever its name) holds the archive, or a front end archive with no list
  of the game's maps (a copy left with only the one-picture language
  folders described below);
- a `Battlefront.exe` the maps' painted foliage can't be placed from
  (`tools/zero_foliage.py` reads its placement table): missing, or modified
  or replaced.

The check can't tell an edited archive from the original: that would take
the original files' checksums, which this project doesn't keep. A copy whose
stock archives were replaced by a mod passes it, and then fails (or prepares
as modded) in the steps that read them; online it is spectator-only, as the
content fingerprint differs from the server's.

A copy in any language prepares as it is; nothing has to be renamed. The
game keeps two archives per language, `Common/<language>/common.lvl` and
`Shell/<language>/shell.lvl`, and `tools/zero_language.py` chooses the folder
every tool reads:

- English (`ENG`) where the copy has it, as the Steam and GOG copies do.
  Nothing changes for such a copy.
- Otherwise the copy's own language. Where a copy has several folders and no
  English one, the folder whose archive is the largest is read (the Steam
  copy's other folders hold one picture each, not a whole archive), the first
  by name among equals.
- `Common` and `Shell` are chosen each by itself, so a copy with one folder
  renamed to `ENG` and the other not prepares too. Language folders and their
  archives match without regard to case, on Linux as well.
- The prepared files record the shared archive by one name whatever its
  folder is called, with its checksum. So a copy whose archives are the same
  as an English copy's prepares the same content, with the same content
  fingerprint.

The text (menus, names, messages) comes from `core.lvl`, which holds a table
per language. It is read in English where `core.lvl` has English, so that
every player prepares the same text: the bots' names and the labels are part
of the content fingerprint, and a different text would keep a player off the
servers. A `core.lvl` without English text is read in the copy's own
language. Voices, sounds and movies are whatever the copy's `Sound` and
`Movies` archives hold. The check's report names the language found
(`language`), the confirm screen shows it (LANGUAGE), and a run's log starts
with it, for example "This copy's game files are in French (Common/FRE and
Shell/FRE). Menus and messages are shown in English."

The confirm screen shows the folder, where it was found ("your Steam library",
"your GOG library", "the folder you chose", "a copy in ... that Steam didn't
install"), the check's result, the language the copy is in, the add-on maps
the copy has (and any that will
be left out, with why), and why the app prepares at all: it converts the game's
maps, armies and sound into formats it can read, once, taking about as
long as the estimate says (from the check's counts of maps, armies and sound
sub-levels, and this machine's measured step times), and the installation is
only read, never changed.
PREPARE starts; CHOOSE ANOTHER FOLDER opens the folder picker; IMPORT
CONTENT EXPORT takes an export from another computer instead of preparing
here; with more than one copy found, each other one has USE THIS COPY, which
checks it in turn.
When the check fails, the screen says exactly what is wrong and what to do
(use another copy; repair this one with Steam's Verify integrity of game
files, in the game's Properties > Installed Files, or GOG Galaxy's
Verify / Repair, then CHECK AGAIN), and offers no PREPARE. A check that
couldn't run at all (no Python, the tool failing, a drive too slow to answer
in time) says nothing about the copy: the screen says so and offers CHECK
AGAIN and PREPARE ANYWAY, so a fault in the check never keeps a working copy
from being prepared.

The copy the player prepares from becomes `gameDir`. Preparing that copy
again, after an update whose content generations differ or a run cut short,
goes ahead without asking, with the choices made then. Its check runs first
all the same, and a copy that no longer passes it shows the confirm screen
with the problem instead. A check that couldn't run doesn't stop it: the
copy prepares as it did before there was a check.

The installation check only reads the game copy. At every launch, after the
menu opens, the client starts `prepare.py --maintain-sound`. The tools compare
file metadata with a per-user verification record. They can update original
2004 battle sound, repair Enhanced Sound and migrate older sample treatments.
On an existing installation the launch after an update can show 10 to 60
seconds of progress in the window title. The menu remains available, and
`logs/sound-maintenance.log` records the work. Closing the client stops
maintenance. It resumes unfinished work at the next launch. Read-only
content remains playable.

A file added to prepared content by a later release, where one quick tool
makes it from the game copy, is added without preparing again: in the menus,
once a launch, the client runs `prepare.py --additions`, which runs no
preparation step and leaves `.prepare.json` as it is
(`logs/additions.log`). The one such file is the 2004 end of battle's
picture ([scoreboard.md](scoreboard.md#the-battles-end)).

**Enhanced sound** is a choice on the confirm screen, on unless the player
turns it off (`enhancedSound` in `desktop-settings.json`). It is the
original sound resampled and sharpened for modern speakers
(`tools/enhance_audio.py`), by far the longest optional part (about 40 s per
sound sub-level, 30 of them, on an 8-core laptop). Off, `prepare.py
--no-enhanced-sound` leaves the `audio:<sublevel>` steps out (shown as off,
not skipped) and records in `.prepare.json` that the folder lacks them
(`extras.enhancedSound` false, and `soundSteps`, how many), so the folder
is complete without them. The game then plays the original sound;
OPTIONS > AUDIO > SOUND still offers ENHANCED, the 2026 sound stage over the
original recordings, and its note says the Enhanced sound isn't prepared.
Multiplayer is unaffected: the content fingerprint leaves sound out. To add
it later, the loader's YOUR GAME CONTENT screen has ADD ENHANCED SOUND, which
prepares only those steps from the copy the folder was prepared from.

The preparation's tools plan with at most a ceiling of private memory (256 MB
a core, at least 1.5 GB: 2 GB on an 8-core computer), less when less is free
(`tools/zero_memory.py`: the system's available memory, or the room under the
app's own cgroup limit where that is less, less a reserve of 1 GB or an
eighth of the computer's memory), never swap. The game's archives are mapped
from their files rather than read into memory, the Enhanced sound's spectra
are worked out a block of frames at a time (`tools/zero_stft.py`, the same
numbers as whole spectra) and the surround layouts go to the encoder a few
seconds at a time, so the longest item (a 191 s four-channel stream) needs
about 1.1 GB and a map's extraction 300 to 650 MB.

Maps and armies are extracted side by side as that memory allows (planned at
500 MB a 2004 extraction and 350 MB a 2005 one, at most six), each with its
share of texture encoders. The battles' Enhanced sound is made by one process
for the whole stage (`enhance_audio.py --serve`): one pool of workers, a
worker per core, within that memory less what is held beside it (the
preparation's own memory, once the garbage its planning left is given back,
and the sound process's own). Each sound step hands its battle over and waits
for it, so a battle's progress, failure and resume stay its own; up to four
battles are in its hands at once, so the next battles' first items run beside
the last ones of the battle before. An item starts only while the estimated
memory of the running items and its own fit and the memory free still leaves
the reserve; one item always runs. While the first waiting item does not fit
(a long stream beside another), later ones that do run beside it, within the
room it will leave, so it starts as soon as the items before it end. A stream
segment two battles share is made once, the second battle taking what the
first makes, and a job moves on past an item another process is making and
comes back to it at the end. The shared streams' treatments are decided once,
in the plan's order, before any battle's sound starts, so the battles run in
any order and side by side. The process ends a few seconds after its last
battle, so its workers give their memory back. A battle the system ended for
memory (a worker lost, the process killed) runs again in a new process at
half the workers and memory, then a quarter, once the old one has ended,
keeping what it finished. The
stream session lives in the content folder's `.locks`, not the system's
temporary folder (which is memory on many Linux systems). If the system ends
the app itself during the sound stage (a memory daemon ends the whole app),
the client finds the `sound-stage.json` it keeps while the stage runs in the
user data folder and runs the stage at half that width next time
(`BFE_SOUND_WIDTH`); after three such runs, or when only sound steps failed,
it turns the Enhanced sound off, says so on the preparing screen, and the
game plays the original sound until ADD ENHANCED SOUND. Which items run
beside which changes nothing in what each one makes.


When the copy to prepare from is a different one from the one the app's own
`game-data` folder was prepared from (or the folder records none), what is
there goes first: only preparation's outputs (`maps`, `sides`, `common`,
`audio` and `.prepare.json`), and never in a folder the player picked or
imported. A modded copy's maps can't linger in a clean copy's game data.

### Add-on maps that can't be prepared

An add-on's map that can't be prepared is left out, and the rest of the
game is prepared and playable. Every run starts with the check's look at
each add-on: one whose own files (`addme.script`, its `mission.lvl` or
`core.lvl`) can't be read is left out whole, and none of the tools read it
(`BFE_SKIP_ADDONS`, `tools/zero_addon.py`); a map that needs a file neither
the add-on nor the game has (its world, an army, its sound) is left out by
itself. During the run, a failed step of an add-on's map, or of an army only
add-on maps field, leaves those maps out, and so does a map or army that
comes out empty (no world or command posts, no units): the tools read what
they can of an archive, so a broken one can "succeed" with nothing in it.
What a left-out map wrote is removed and its step runs again next time, so
the catalog marks it not prepared and the menus don't offer it. An add-on's
failed sound (`audio:`) or effects (environment) leave only that part out.

`.prepare.json` lists each in `addOnFailures` (`addOn`, `map`, `name`,
`part`: "add-on", "map", "sound" or "effects", `step`, `reason`), apart
from `failed`, so the run is complete once the game's own content is. The
finished screen and YOUR GAME CONTENT list them, and the finished screen
waits for PLAY rather than opening the menu. A left-out map is tried again
whenever the folder is next prepared (choosing the game folder again does
it). `common`, which scans every map archive for effects, passes over an
add-on's archive it can't read.

The game's own content failing still stops: the loader's SOMETHING WENT
WRONG names each failed step and the line its tool ended with (`failures`
in `.prepare.json`), says a game file is probably missing, changed or
damaged, and points to Steam's and GOG Galaxy's repair, TRY AGAIN and
CHOOSE FOLDER.

### Playing before everything is finished

A first preparation opens the menus as soon as the first game's maps,
armies and menus are made (the core steps). The menus then prepare the
second game's core, and after it the optional steps of both: Enhanced
sound, the compressed textures, the scenery extras of Battlefront II. The
main menu's update line shows it (PREPARING ..., ENHANCED SOUND: 12%,
FINISHING UP). Until a battle's Enhanced sound is there, that battle plays
the original sound.

- The work runs at a low priority and only in the menus. A battle, its
  loading, MODS, YOUR GAME CONTENT, a server hosted on this computer and an
  update that is starting stop its tools. Every finished step is kept and the
  menus go on from there, also after the game was closed.
- A small computer finishes everything first and opens the menus after it,
  with PLAY NOW on the preparing screen once the core is done. Small is two
  cores or fewer, or 6 GiB of memory or less (or the limit the app runs in),
  as the installation check reports it (`memory`). A computer whose memory is
  unknown counts as small.
- FINISH ENHANCED SOUND in YOUR GAME CONTENT finishes the optional work on
  the preparing screen in one go.
- An update of a finished library runs in full before the menus, as before.
  A library that still had optional work to do gets its core updated first,
  with its progress shown, and the rest in the menus. A second game that
  already played is updated before the menus too.
- A background run that fails is told once and tried again at the next
  launch. Another game's work goes on. A folder still in use by tools that
  are just closing is tried again for a minute.
- A full drive stops a preparation at the first step that finds no room, and
  the notice (or, before the menus, the stop screen) says so.
- The tools end within a second or two of the client, also when it crashed or
  was ended by the system (`BFE_CLIENT_PID`, `prepare.py follow_client`).

### Managing prepared content (YOUR GAME CONTENT)

**YOUR GAME CONTENT** is always reachable from **GAME CONTENT** on the main menu
(beside **EXPORT CONTENT** and **IMPORT CONTENT**), from **OPTIONS > GAME
CONTENT** in the front-end menu, and from any preparation stop screen. It works
with keyboard, mouse and controller in all three menu styles.

If a battle cannot read its prepared files, try **Classic Only** in **Mods**
first if you use mods. If that works, or the map comes from a mod, prepare
the affected mods again. Otherwise open **Game Content** and choose **Repair
Content** if it is offered. The check compares the names and sizes of the
2005 files (only the main files of each 2004 step), so it can miss a file
damaged without changing size. If it finds nothing and the battle still
fails, prepare that game again from your original copy. If that does not help,
include the latest entry from `battle-errors.log` in your report. It names
the map, era and mode for Instant Action, the round in a multi-battle
playlist and the loader's reason. The in-game bug report includes the newest
entries automatically.

If a Battlefront II mission file is missing from an Instant Action playlist,
the game skips that entry for this run and logs the reason. The saved list
stays as it was. If no other entry remains, the game shows the error.

Opening **YOUR GAME CONTENT** inspects both prepared families on a background
thread (`rust/bfe-desktop/src/reprepare.rs`):

- **CHECK MY CONTENT** checks each game's receipt (`.prepare.json` for 2004,
  `swbf2/.content/.prepare-swbf2.json` and `.bfe-family.json` for 2005) against
  the expected tool generations in `tools/content-version.json` and against the
  files on disk (every recorded step's outputs for 2004, every output entry and
  Enhanced sound manifest for 2005). It writes nothing.
- **REPAIR CONTENT** appears whenever a game has missing or empty prepared
  files, an older generation or an interrupted run. It runs `prepare.py` in
  place, re-running only steps that are missing, out of date or failed.
- **ADD ENHANCED SOUND** appears whenever a playable game was prepared without
  Enhanced sound (turned off on first run or left out after repeated memory
  stops). It clears any saved `sound-stage.json` width record, enables
  `enhancedSound` and runs only the missing sound steps in place. While the
  menus are still making that sound it reads **FINISH ENHANCED SOUND**.
- **PREPARE 2004 AGAIN**, **PREPARE 2005 AGAIN** and **PREPARE BOTH AGAIN**
  show a confirmation screen before writing anything: what will be rebuilt, the
  pace-adjusted time estimate, the peak disk space needed alongside the drive's
  free space, and the live **ENHANCED SOUND** option. If the drive cannot fit
  the peak space required, the client refuses to start and states both numbers
  in plain words, with **CHECK SPACE AGAIN** once room is freed.
- Full rebuilds stage into a temporary sibling folder beside the live content
  root, verify the freshly prepared receipt and outputs, and swap the finished
  game into place atomically while leaving the other game untouched. The old
  copy is removed immediately after the swap succeeds. The tools' record of
  verified Enhanced sound follows the new copy to its final folder, so the next
  launch does not read every stream again. A note kept with the copy's Enhanced
  sound names that record before the swap. The desktop keeps a matching
  receipt in the local cache for the destination folder. If the program stops
  before it moves the record, the tools use the note and receipt to finish
  the move. A copy without the matching receipt is checked again. Ordinary
  startup reads the record without waiting for a writer. If the record is
  temporarily unreadable, startup defers Enhanced sound verification. A rebuild waits
  up to three seconds for the record lock before leaving the library in place
  for another try. When preparing both
  games, 2004 swaps and frees its backup before 2005 stages, so peak extra disk
  space is the larger single game rather than both at once.
- While preparation runs, **CANCEL** (or Escape / B on a controller) stops the
  tools and removes any staging folder, leaving the existing playable library
  unchanged. An interrupted staging folder is also cleaned up automatically on
  the next launch.

| Content state | What the player sees | Ways forward |
| --- | --- | --- |
| Both games complete and current | Main menu opens (`ADD A GAME` hidden) | **GAME CONTENT** on Main Menu or **OPTIONS > GAME CONTENT** -> **CHECK MY CONTENT**, **PREPARE 2004 / 2005 / BOTH AGAIN**, **CHOOSE GAME FOLDER** |
| One game complete, other absent | Main menu opens with **ADD A GAME** and **GAME CONTENT** | **ADD A GAME** or **GAME CONTENT** -> prepare the missing game or rebuild the existing one |
| Enhanced sound turned off or left out for memory | Game plays Classic sound; **YOUR GAME CONTENT** notes Enhanced sound is off | **ADD ENHANCED SOUND** on **YOUR GAME CONTENT** (resets `sound-stage.json` and builds sound steps) |
| Receipt says complete, prepared files missing or empty | **CHECK MY CONTENT** flags the missing files and shows **Needs repair** | **REPAIR CONTENT** (in-place repair of only missing steps) or **PREPARE ... AGAIN** (beside-and-swap rebuild) |
| Older tool generation (`Outdated` / `Upgradable`) | Auto-continues from saved copy at startup; legacy gen-14 2005 libraries normalize in place automatically (even without a game copy); if copy moved or imported and needs archives, shows **Update available** | **REPAIR CONTENT** (in-library with no game copy when applicable), **CHOOSE GAME FOLDER**, **IMPORT CONTENT EXPORT**, or **BACK TO MENU** (when playable) |
| Server content mismatch while joining (`OtherData` / `ContentMismatch`) | Sit-out screen names the mismatch (`[C] Fix content`) instead of looping silently. For Battlefront II it also names the parts that differ and whose copy is out of date, if that is known. When the panel shows only **Esc**, the content shortcuts do nothing and the screen keeps waiting | When the panel offers **My content** or **Fix content**, press **C** / **Enter**, click or use controller **A** to open **YOUR GAME CONTENT** and see the available actions. **Esc** / **B** returns to Multiplayer with a plain notice |
| Interrupted preparation (`Resumable` / incomplete) | Resumes on next start; **YOUR GAME CONTENT** shows incomplete state | **REPAIR CONTENT** / **PREPARE ... AGAIN** / **CANCEL** while running |
| Unidentified files in `swbf2/.content` (`Foreign`) or unreadable receipt (`Stale`) | **YOUR GAME CONTENT** flags the folder instead of hiding it | **PREPARE BATTLEFRONT II (2005)** (stages fresh tree beside, verifies, then replaces the broken tree) |
| Install copy moved or missing | **YOUR GAME CONTENT** / setup notes no copy found | **CHOOSE GAME FOLDER**, **IMPORT CONTENT EXPORT**, or **BACK TO MENU** when playable |
| Install check failed or unavailable | Setup names the failing archive or unavailable check | **CHECK AGAIN**, **PREPARE ANYWAY** (when check unavailable), **USE THIS COPY**, **CHOOSE GAME FOLDER** |
| Not enough disk space or read-only folder | Stop screen names exact bytes needed vs free or folder error | **TRY AGAIN** / **CHECK SPACE AGAIN**, **GAME CONTENT**, **CHOOSE FOLDER**, **BACK TO MENU** (when playable) |
| Active preparation | Progress bar, phase list, time left, **CANCEL** | **CANCEL** (Escape / B) stops safely without touching the existing library |

A GOG copy (game 1668107107, version 1.3.7.4) matches the Steam copy: 164 of
its 166 `GameData` files are byte for byte the Steam copy's, spelled the same,
among them every `.lvl`, Jabba's Palace (`AddOn/Tat3`) and the movies. On
Windows the registry finds a GOG Galaxy install, whatever drive its library is
on, in about 30 ms. GOG has no `steam_api.dll`, and its `Battlefront.exe` is its
own build, which keeps the foliage random table (the same 1024 bytes) at another
position: `tools/zero_foliage.py` finds the table by its bytes, so every map
with painted foliage prepares from either copy.

Preparing both copies (`prepare.py --core-only`, the same tools and Python)
gives the same fingerprint for all 30 battles, so a GOG player joins servers
prepared from Steam. The prepared files are identical apart from `.prepare.json`,
which records the game folder, and six menu music `.opus` files, which differ
only in the Ogg stream serial number ffmpeg picks at random on every encode
(and the page CRCs over it), as two Steam preparations would.

On Windows, `tools/enhance_audio.py` renames a sample's record over the shared
`audio/enhanced/samples/<id>.json`, which Windows refuses while another
battle's run has that file open. A refused rename is retried briefly and
counted as done when a current record is already there, and a battle reuses the
samples an earlier battle finished instead of remaking and rewriting them.

Preparation runs `tools/prepare.py` with the bundled toolchain, into the app's
`game-data` folder. On a 2011 quad-core (i5-2400, four jobs, Enhanced sound
off) the whole run takes about 9 minutes and the game is playable after about
5; the longest steps are a map (80 to 130 s each, several at once), what every
side shares (about 130 s) and the interface (about 115 s). Movies are only
listed, never converted: with the earlier build's movie conversion the same
PC took 48 minutes.

| Step (key) | Tool | After | Needs |
| --- | --- | --- | --- |
| Galaxy: the map catalog, loading pictures and movie list (`catalog`) | `zero_shell.py --catalog` | | |
| Each army and local force's units (`side:<side>`) | `extract.py --only side` | the catalog | |
| What every side shares: clips, effects, HUD art (`common`) | `extract.py --only common` | every side | |
| Interface: menus, music and sounds (`shell`) | `zero_shell.py` | common | ffmpeg |
| Each map with all its battles' sides (`map:<map>`) | `extract.py <map> --side ... --skip-shared` | the catalog | |
| The catalog again, marking the maps ready (`catalog-update`) | `zero_shell.py --catalog` | every map and army | |
| Theed's fountains, Cloud City's steam (`environment`) | `zero_environment.py` | every map and army | |
| HUD and font atlases at 4x (`hud`) | `upscale_hud.py` | the shell | Pillow |
| Enhanced sound per battle (`audio:<sublevel>`) | `enhance_audio.py` | its map, and the era's first | numpy, scipy, soundfile, soxr, ffmpeg |
| KTX2 textures (`textures`) | `ktx2.py` | everything that writes textures | KTX-Software `ktx` |

The movies are not converted. The client plays the original Bink files
straight from the 2004 game folder (`GameData/Data/_LVL_PC/Movies/shell.mvs`,
and each add-on's `Movies/*.mvs`) with its own decoder, so the catalog step
only lists them in `common/shell/movies/manifest.json`, reading each Bink
header and nothing more (`bfe-video` also supports indexing 2005 archives
under `GameData/data/_lvl_pc/movies/*.mvs` and `swbf2/.content/common/shell/movies/manifest.json`
for upcoming 2005 front-end support).
The client finds the game folder through the one the player chose, the
preparation records, or `BFE_GAME_DIR`; when none holds the movies, the
menus play without them.

Steps run as soon as what they are after is done and the cores allow: the
sides and maps several at once (one process each, as many as memory
allows at about 0.5 GB each within the tools' memory ceiling), then the
battles' sound enhancement as the memory allows.
Shared work is done once: a side's units, what every side shares, and
an era's voice-over and the sample bank in the Enhanced sound
(`audio/enhanced/streams/`, played from there, and `samples/`,
hard-linked into each sub-level's folder). A map is one step whatever its eras; the map's
mission, vehicles and AI mission follow its last listed side, as before.

Add-on maps are prepared like the stock ones. An add-on is a folder in
`GameData/AddOn` with an `addme.script`, as the Steam copy installs Jabba's
Palace in `AddOn/Tat3` (docs/formats.md, Add-ons). `tools/zero_addon.py`
finds every one. The catalog lists its map after the game's, and its map,
its own armies (the Gamorreans) and its battles' sound become steps like
any other (`map:tat3`, `side:gam`, `audio:tat3cw`, `audio:tat3gcw`).
`.prepare.json` records the add-ons a run read (`addOns`). When the
installed ones differ, the app prepares again. That happens when an add-on
is installed or removed, and when the folder was prepared before add-ons
were read, which is how Jabba's Palace went missing. Only what lists or
shares their content runs again: the catalog, `common` (their armies'
clips and their maps' effects), the movies' list (their flyovers) and
`catalog-update`. Their new steps run beside these, and everything else is
kept. For Jabba's Palace that run took 34 s with four jobs on one development
machine.

The loader stays up until every step is done: the game and preparation
compete badly for CPU and memory, so there is no playing early. Since nothing
else runs meanwhile, the tools get every core (`--jobs` is the core count) at
normal priority; the pipeline sizes what runs side by side (armies, map
extractions, Enhanced sound jobs) to the memory available. Finished steps are recorded in
`game-data/.prepare.json`, so a run stopped by quitting resumes on the next
launch; quitting stops the whole tool process tree. A step whose tool is
missing is skipped and recorded (`skipped`), which leaves the run
incomplete: the loader says which tools are missing instead of opening the
menu (the packaged app bundles them all), and a phase whose steps are all
skipped is marked in the look's note colour. A map or army prepared again
(one that failed before), or an add-on map left out, runs `catalog-update`
and `environment` again so the catalog and the effects match. The loader
shows its look's backdrop, then the game's own loading pictures for the map
being prepared once the catalog is in. The log is in the app's user data
folder, `logs/prepare.log`.

`logs/client.log` there holds the client's own lines of the running session,
written as they are printed, with a panic's words and place. It is what is
left when a graphics driver's fault ends the program. The session before is
`logs/client.1.log`. Folder names, addresses and tokens are taken out first,
as for a bug report.

The bar and the time left are by expected time, not step count
(`rust/bfe-desktop/src/prepare/`): each step kind has a measured duration
(a side 1 to 17 s, common 10 to 35 s, a map 3 to 30 s with six running side
by side, a sub-level's sound enhancement 25 to 60 s with four jobs, the
textures a few seconds (the extraction steps compress their own as they
go), the movies' list a second, on an 8-core laptop), replaced by this machine's own measurements as steps finish
(`prepare-timings.json` in the user data folder keeps the last eight of
each kind). Steps that run side by side are divided by how many do, and
once three steps have finished the remainder is scaled by how they compared
with their expectations. The readout shows elapsed and about how long is
left.

For 2004 (`swbf1`), the desktop host passes `BFE_FAMILY=swbf1`, `BFE_GAME_DIR`
(the folder holding `GameData`) and `BFE_CONTENT_DIR` (the flat `<content>` root)
to `tools/prepare.py` (`tools/zero_paths.py`), overriding any inherited
`BFE_FAMILY`. A 2005 (`swbf2`) preparation is described below. Never point a
released 2004 build at `<content>/swbf2/.content` by hand. From a checkout,
naming the game explicitly so an inherited `BFE_FAMILY` cannot choose another:

```bash
BFE_FAMILY=swbf1 \
  BFE_GAME_DIR="$HOME/.local/share/Steam/steamapps/common/Star Wars Battlefront (Classic 2004)" \
  BFE_CONTENT_DIR="public" \
  python3 tools/prepare.py
```

### Preparing the 2005 game

A 2005 preparation writes under `<content>/swbf2/.content`. The released 2004
game continues to use the flat `<content>` folder. A dedicated regular receipt
or a marker in the physical 2005 interior keeps that tree out of 2004
discovery. A flat folder with an obsolete marker still uses the released 2004
reader, including its handling of extra receipt fields.

**Choosing a destination.** The desktop may begin in a missing or empty
folder. Every nonempty preparation folder needs a regular
`.prepare-swbf2.json` containing the family `swbf2` and a supported positive
integer `swbf2Version`, or a genuine early 2005 `.prepare.json`. The early
record also identifies the preparation format, source installation, completion
state and finished steps. If both names exist, both records must qualify.
A record that the released 2004 reader accepts as current, a receipt or marker
naming the other family, or recognizable 2004 payload prevents the write.
The immediate entries in `maps/` and `sides/` must be map and side folders.
A marker on its own can identify the interior for discovery. A start there
reports the missing proof and preserves its contents, including temporary
files. Malformed optional metadata on a 2004 receipt cannot weaken this write
protection. A new preparation publishes an unfinished receipt before creating
its lock, so subsequent starts can recognize it even after an interruption.

**Starting a preparation.**

1. The desktop reads `tools/content-version.json`. A writing start requires
   the generation `swbf2`, lock protocol `swbf2Lock: "stdin"` and inventory
   format `swbf2Outputs: 1`.
2. For a writing start and a read-only check, the desktop resolves the game
   installation to an absolute path and checks the executable, side folder and
   five required level archives. It passes the same absolute root to the
   child. The preparation receipt identifies that copy by its physical
   `_lvl_pc` folder.
3. It resolves the content destination physically, including links and
   `..`, and checks that it can pass the exact spelling to the child. A
   2005 interior, a folder inside prepared content, or a `swbf2` container
   with its own prepared content cannot be used as the outer folder. The
   container and interior must be plain folders.
4. A writing start checks the destination's origin before opening even an
   existing lock. A 2004 folder keeps its lock available to its own writer.
   In an identified 2005 tree, a live writer returns busy. The desktop also
   checks for links or nested prepared trees and reports failed lookups.
5. Holding the lock, it checks the origin again and publishes the marker.
   When an owned tree needs clearing, it publishes an unfinished receipt
   before removing payload. The receipt persists throughout a clear so that a
   subsequent start can finish it. The tools can resume an interrupted
   extraction whose private work folder remains under `.locks`.
6. It starts the tools with `BFE_FAMILY=swbf2`, the physical game and
   content paths, and `BFE_PREPARE_LOCK=stdin`. It holds the lock until the
   tools exit.

An older client can hand over a new interior containing only its held
`.prepare.lock` and a canonical marker with family `swbf2` and format
`1`. Only the active transaction, with that same lock passed as standard
input, authorizes initialization. An ordinary start that discovers those
two files on disk preserves both.

**The handover.** On Linux and macOS the client's lock and the tools' standard
input are one open lock: the tools check that standard input is the file at
`<BFE_CONTENT_DIR>/.prepare.lock` and lock it through a duplicate, and the
lock stays held while either of them runs. Windows keeps a byte-range lock with
the handle and process that took it, so the lock is two bytes of the file: the
client takes bytes 0 and 1, lets go of byte 1 just before it starts the tools,
and keeps byte 0; the tools take byte 1 by name, after checking that standard
input is that same file, and keep it if the client ends first. A 2005 run
started by hand takes both bytes, so a start that finds either held is busy.
Standard input that cannot be identified stops the tools with an error. The
Windows path follows the system's documented locking rules and has not been run
on Windows. After the handover the tools' standard input is the null device and
the programs they start get none, so no helper keeps the lock after the run. A
2004 run ignores `BFE_PREPARE_LOCK`; its lock is the released one.

**A check** (`--check`, the estimate before a preparation) takes no lock and
makes, marks, clears or repairs nothing, in the client and in the tools.

**Verification and repair.** The 2005 receipt is `.prepare-swbf2.json`. It
records the family, versions, source installation, planned and finished steps,
and an `outputs` inventory for each step. The `*` list holds products shared
by several steps. Each entry records a relative path and its expected size.
Compiled scripts also carry a SHA-256 hash. See the 2005 receipt format in
`docs/formats.md`.

A complete preparation has the current versions, a finished plan with a map
and common data, and no failed, skipped or add-on steps. Each core step needs
a nonempty inventory. Each map must list its map record and geometry, each
side its unit record, and common data its common record, all with positive
sizes. The verifier enumerates the tree and matches paths under each step in both directions.
Listed files must match their expected sizes and any recorded hashes.
Stock audio streams must cover the byte spans in their indexes. Some optional
buffers are legitimately empty. Completed Enhanced Sound steps keep empty
lists because their own sound maintenance checks those files. Switching sound
off omits those steps from the current plan and keeps a healthy tree usable
and exportable. A leftover in-progress
product waits for the tools to clean it under the preparation lock.

Verification, export, import and relocation use the same completion test.
Verification against an installation also checks that it is the recorded
copy. Incomplete products in an owned tree are resumable. The desktop leaves
the receipt and its expectations in place for the tools to repair the files.
An unfinished preparation of the same copy can continue automatically.
Conflicting or absent proof of origin always stops a write.

**Export and import.** Export resolves its source physically and holds the
preparation lock from verification until the archive is written. It carries
the canonical receipt and files throughout the tree, including hidden
content. Locks, bookkeeping files and alternate hardlink names for the
receipt are omitted. A link or a file named `bfe-content-manifest.json` in
the root prevents export. Save archives outside prepared game content. An
existing export destination must be an empty file or a recognized 2005
archive. Import restores into a new `content-<id>/swbf2/.content/` under
the selected backup folder. It checks the restored tree and canonical receipt
before publishing it. Relocation verifies ownership and completeness before
creating a lock and replaces the receipt under that lock.

**Writes.** The marker and a relocated record are written to a new file, flushed
and renamed over the old one; the tools replace their record the same way
without flushing. A reader therefore sees the old file or the new one, never a
half-written one. Folders are not flushed, so after a power loss an older
version can come back.

**What this does not protect against.** Another program moving or replacing
the tree, or a folder above it, while a preparation writes; a bind or nested
mount that shows 2004 data inside a 2005 tree; a kernel I/O error in the middle
of an operation, beyond stopping where it happens and changing nothing after it;
and durability across a power loss beyond the atomic replacement above.

### The loader's look

The loader is drawn in the look the player chose for the front end: Eternal,
Battlefront (2004) or Battlefront II (2005), the `menuTheme` setting in
`player-settings.json` (`rust/bfe-desktop/src/settings/` and `rust/bfe-shell`).
Without settings, as on a first run, the look is Eternal. A look changed in the
menus applies the next time the loader opens.

### The toolchain

`python3 build/native/fetch-toolchain.py [linux|mac|win] [x64|arm64 ...]` fills
`toolchain/<os>-<arch>/` (gitignored), which `build/native/stage.py` packs as
`resources/toolchain` beside `resources/tools`:

- CPython 3.13 from python-build-standalone, with Pillow, numpy, scipy,
  soundfile and soxr installed for the target by pip; the test suites, pip
  itself, Tcl/Tk, the C headers and the import libraries are left out
  (`python_exclusions` in `build/native/stage.py`);
- the project's own ffmpeg (below);
- KTX-Software's `ktx` and its library.

Every download is checked against a SHA-256 written in the script (or, for
ffmpeg, in `build/toolchain/ffmpeg.json`), and the Python packages are
installed with `pip --require-hashes` from
`build/native/toolchain-requirements.txt` (Linux, Windows) and
`build/native/macos/toolchain-requirements.txt`, so the packages ship the
same tools release after release and an update downloads none of them again.
A new version of any of them needs its new digests.

`mac arm64` and `mac x64` both fetch and run. The programs themselves start
on macOS 11 (Apple silicon) and 10.12 (Intel); the fetched tools need more
(ffmpeg macOS 11, the scipy wheel 12.3), so preparation needs macOS 12.3.

#### ffmpeg

The tools run ffmpeg to write Ogg Opus and FLAC files and to resample with
libsoxr (`tests/test_ffmpeg_invocations.py` runs each of their ffmpeg commands
and fails when a tool gains one it does not run). The packages carry a build
of exactly that: `build/toolchain/ffmpeg.py` builds `ffmpeg` and `ffprobe`
from the sources pinned in `build/toolchain/ffmpeg.json` (FFmpeg, libopus,
libsoxr), configured without `--enable-gpl` and `--enable-nonfree` (so
LGPL-2.1-or-later), with nothing detected from the build machine and only the
formats, codecs, filters and protocols the tools use. Linux x64, Linux ARM64
and Windows x64 are built in the container of `build/toolchain/Dockerfile`
(Ubuntu 22.04 by digest, packages from one day of the Ubuntu snapshot
archive), and each rebuild is the same file; the Macs are built on macOS.
About 3 MB each, where the downloaded builds were 66 to 175 MB.

`.github/workflows/toolchain.yml`, run by hand, builds all five, runs every
ffmpeg command of the tools against each on the oldest hosted systems the
packages support, and on main publishes them as the GitHub release
`ffmpeg.json` names (`toolchain-N`, never a `preview-N` tag) together with
the source archive of each library, the build script and `SHA256SUMS`: the
complete corresponding source of the published programs. To change a pin:
edit `ffmpeg.json` (a new `release` name too), run the workflow on main with
`publish=true`, then `python3 build/toolchain/ffmpeg.py pin` writes the
published checksums into `ffmpeg.json` for `fetch-toolchain.py`; until then a
package build stops at once. The release workflow copies the same source files
onto every preview release.

The pins are the sources the earlier packages' ffmpeg was built from, so the
tools' files come out the same: FLAC and raw PCM byte for byte, Opus decoding
to the same samples (a whole 2004 and 2005 preparation with Enhanced sound
compared on Linux x64). The macOS packages used another build before (FFmpeg
9.0.2, without libsoxr), so a Mac preparation after the change writes Opus
files that decode a little differently and whooshes that differ by at most one
step of 16 bits; files a player prepared before stay as they are.

Without a toolchain (a plain checkout), the system `python3` runs the tools
and steps whose dependencies are missing are skipped.

## Linux system requirements

The client needs glibc 2.35 or newer on x64 (Debian 12, Ubuntu 22.04 and newer) and 2.39 or newer
on arm64 (Debian 13, Ubuntu 24.04 and newer). The
Debian package declares everything it uses. The AppImage bundles none of the
system's libraries and takes them from the desktop, as any desktop install has
them: ALSA (`libasound.so.2`), fontconfig, OpenGL or EGL from Mesa or the GPU
vendor, and for the window either Wayland (`libwayland-client`, `-cursor`,
`-egl`, `libxkbcommon`) or X11 (`libX11`, `libX11-xcb`, `libxcb`,
`libXcursor`, `libXi`, `libxkbcommon-x11`); GTK 3 for the folder picker, and
FUSE to mount it (or run it with `--appimage-extract-and-run`). The window
system's libraries are opened by name when the window is made: when the X11
set is incomplete and the session also offers Wayland, the client uses Wayland
(and the other way round); when neither can be served it exits with the names
of the missing libraries and their Debian packages.

## Linux desktop integration

Run from the AppImage, the app registers itself on every launch: a
`battlefront-eternal.desktop` entry named Battlefront Eternal (app
launchers, Omarchy's included, list it; search "battlefront"), its icon, and
`~/.local/bin/battlefront` to start it from a terminal. Moving the AppImage
updates them on the next launch. A `battlefront` command the app did not
create is left alone. `BFE_NO_DESKTOP_INTEGRATION=1` turns this off. The
launchers start the newest installed update directly when there is one
([desktop-updates.md](desktop-updates.md)).

### SquashFS warning with AppImageLauncher

AppImageLauncher 2.2.0 can fail to register a complete AppImage. Even
**Run once** can print `This doesn't look like a squashfs image.` before
Battlefront Eternal starts. In this case the AppImage runtime tries to
extract the app from a temporary copy that contains only the runtime.

Open a terminal in the folder containing the AppImage and substitute its
actual filename below. If you chose **Integrate and run**, check
`~/Applications` for the moved file.

```sh
app="$PWD/Battlefront-Eternal-linux-x64.AppImage"
sha256sum "$app"
```

Compare the result with the `sha256:` value under **Assets** on the
[GitHub release](https://github.com/centrevilletech/battlefront-eternal/releases)
for **the same preview and architecture**. If it differs, download that
asset again. An incomplete download can also fail during extraction.

If the hash matches, try this in the same terminal. It skips the integration
dialog and tells the runtime to extract from the original file for this
launch only.

```sh
chmod +x "$app"
APPIMAGELAUNCHER_DISABLE=1 TARGET_APPIMAGE="$app" "$app" --appimage-extract-and-run
```

This reached setup with preview 499 on Ubuntu 24.04 x64 and AppImageLauncher
2.2.0. `APPIMAGELAUNCHER_DISABLE=1` alone still failed. Keep
[`TARGET_APPIMAGE`](https://github.com/AppImage/type2-runtime/blob/fedfad5/src/runtime/runtime.c#L1476-L1488)
local to this command. It selects one file and may change in future runtimes.

In the [v3.0.0-beta-3 release of AppImageLauncher](https://github.com/TheAssassin/AppImageLauncher/releases/tag/v3.0.0-beta-3),
**Run once** and **Integrate and run** both reached setup with
`--appimage-extract-and-run` alone. Debian and Ubuntu users can also use
the `.deb` package.

Thanks to **joshadams1134** for [reporting this](https://github.com/centrevilletech/battlefront-eternal/issues/181).

## macOS

The client runs on macOS with the system's OpenGL (the 4.1 core profile,
which an Apple silicon Mac draws through Metal). It is built and tested on
Apple silicon; the Intel build also runs there through Rosetta and has not
been tried on an Intel Mac. See [development.md](development.md) for
building it.

**Window, full screen and the menu bar.** The game draws at the display's own
pixels (4480 x 2520 on a 24-inch iMac). Its menu bar has the application menu
(About, Hide, Quit with Command-Q), View > Enter Full Screen (Globe-F or
Control-Command-F; F11 and the window's green button do the same) and
Window > Minimize (Command-M) and Zoom. Quit and Command-Q leave the way the
window's close button does: while this computer hosts a server, the game
first asks whether the server keeps running. Full screen is the system's
own: the window takes a Space of its own at the desktop's display mode, so
Mission Control, Command-Tab and notifications behave as in any Mac
application. VIDEO OPTIONS > RESOLUTION therefore offers AUTOMATIC only, as on
Wayland; RENDER SCALE and DYNAMIC RESOLUTION draw the scene smaller instead.

**The first start** measures the GPU as on the other systems. A Mac's own
display has two to three times the pixels of a common PC monitor, so when
the full preset is kept the first start also turns DYNAMIC RESOLUTION to
60 FPS: the scene is drawn smaller whenever the full size would miss 60
frames a second, and sharpened back up. On a 24-inch iMac (M4, 4480 x 2520)
that gave 57 to 60 frames a second on the heaviest maps, where the full size
drew 30 to 45. macOS's OpenGL has no GPU timers, so there the adaptive
resolution reads the GPU's load from whether its last frame was finished in
time.

**Where things are kept.** Settings and the prepared game data are in
`~/Library/Application Support/Battlefront Eternal` (the data in `game-data`
inside it). The preparation log is `~/Library/Logs/Battlefront
Eternal/prepare.log`, which Console lists under Log Reports.

**Sound** goes to the system's default output through CoreAudio and moves
with it: when headphones are plugged in or another output is chosen, the
game reopens its stream there within a second.

**Finding your copy.** Either classic game works on its own. Setup first
looks for usable files in Steam libraries (including connected external
drives), Windows Steam inside CrossOver, Whisky and Heroic bottles, and GOG
installations recorded by Heroic or by the installer in a bottle. If it
finds your game, choose **Prepare**. You can add the other game later with
**Add a Game** on the main menu.

**Choose Game Folder** accepts the folder holding `GameData`, or `GameData`
itself, including a copy brought over from a PC. **Copy from Another
Computer** imports a prepared `.bfepack`. Neither requires Steam.

**Downloading from Steam on your Mac.** These games are listed for Windows.
If setup finds neither, choose **Battlefront (2004)**, **Battlefront II
(2005)** or **Both Games**. On **Add a Game** the missing game is already
selected. If Steam is missing, choose **Get Steam for Mac**, install it and
sign in with the account that owns the game. Return to setup. You can also
close setup and reopen it after installing Steam.

1. Choose **Install with Steam**. Pause unrelated downloads first. The
   Windows setting can affect other downloads until Steam restarts.
2. Choose **1. Copy & Open Steam Console**. In Steam's Console tab, press
   Command-V and Return. Return to setup for each remaining numbered button
   and paste its line the same way. The first line selects Windows files.
   The following lines request only the selected games.
3. Follow progress in **Steam > Downloads**. Keep the library drive connected.
   If a download stops, check the account and free disk space, then resume
   it in Steam. Setup checks automatically. **Check Again** starts another
   check. If one game is ready, you can prepare it now or wait for both.
4. Once the downloads finish, or if you cancel, quit and reopen Steam to
   restore normal Mac downloads. Choose **Prepare** to make the files the
   engine needs, then play.

**If Console is unavailable**, choose **SteamCMD Help**. Setup checks for
SteamCMD and Homebrew and skips tools you have. On supported Apple silicon
Macs it links to [Homebrew's package installer](https://docs.brew.sh/Installation).
Run the `.pkg`, then return to setup. Use **Open Terminal** and paste the
[SteamCMD installation command](https://formulae.brew.sh/cask/steamcmd)
when offered. If macOS asks for Rosetta to run the Intel tool, allow it.
Copy one game command at a time into Terminal and press Return. Enter the
account name there. Only Steam or SteamCMD should ask for your password
or Steam Guard code.

**Manual SteamCMD route.** Download Valve's Mac tool in a new folder if
you do not have it. Run the following lines in order, stopping on any error.

```bash
mkdir "$HOME/steamcmd" && cd "$HOME/steamcmd"
curl -fL https://steamcdn-a.akamaihd.net/client/installer/steamcmd_osx.tar.gz -o steamcmd_osx.tar.gz
tar -xzf steamcmd_osx.tar.gz
```

For 2004, replace `YOUR_STEAM_NAME` with your account name. For 2005 use
`Battlefront2005` and `6060` in place of `Battlefront2004` and `1058020`.
The command stops if the destination already exists. Keep an existing copy
safe by choosing its folder in setup or moving it aside first.

```bash
mkdir -p "$HOME/Games" && mkdir "$HOME/Games/Battlefront2004" && \
  "$HOME/steamcmd/steamcmd.sh" +@sSteamCmdForcePlatformType windows \
  +force_install_dir "$HOME/Games/Battlefront2004" \
  +login YOUR_STEAM_NAME +app_update 1058020 validate +quit
```

**Not done on macOS yet.** Aim uses the pointer movement macOS reports, which
includes the system's pointer acceleration; unaccelerated mouse input is not
implemented.

## Field of view

Wide screens see more at the sides by default. Both games' cameras are drawn
at the angle of their 4:3 picture and keep that picture's height on a wider
window, so a 16:9 or 21:9 window shows the whole 4:3 picture with more of the
battlefield to the left and right; a 4:3 window shows exactly the original
picture. **Options > Video** holds four settings:

- **FIELD OF VIEW**: the degrees a 16:9 screen shows across on foot, 65 to
  120 (81 by default, the game's view at its 4:3 height). 65 gives the older,
  closer widescreen picture. First person and zoom follow by the same factor.
- **VEHICLE FIELD OF VIEW** and **STARFIGHTER FIELD OF VIEW**: 75% to 150% of
  each vehicle seat's, turret's and starfighter's own angle (100% by default).
  Battlefront II's starfighters already showed more at the sides on wide
  screens, so at 100% they look as before.
- **WEAPON FOLLOWS FIELD OF VIEW**: off by default, so your weapon and arms in
  first person keep their class's own angle.

**Whole weapons at every angle after Preview 508.** With a FIELD OF VIEW other
than 81, first person draws the parts of a weapon that are nearest your eye
(a rifle's stock, a launcher's rear), which the games' own picture leaves out,
and closes the arms where their models end. A launcher or a chaingun is drawn
whole at 81 too, because a wide window already cuts its rear there; every
other weapon at 81 keeps the original's picture. With WEAPON FOLLOWS FIELD OF
VIEW on, a wider angle therefore shows the whole weapon in both renderers.
Arms whose models cannot be closed keep their own angle when the view widens.

A profile that never changes them stores none of them in
`player-settings.json`.

## On-foot camera (2004)

**Options > Video > ON-FOOT CAMERA** sets how the third-person camera follows
your soldier in Battlefront (2004). It can be changed during a battle.

- **ENHANCED** (the default) keeps up with your soldier and your aim at once,
  so shots land on the reticle.
- **CLASSIC** trails him a little when he runs, turns and jumps, as in the
  original game. In a fast turn shots land beside the reticle, as they did
  there.

While you zoom, both keep up at once. First person, vehicles, turrets,
droidekas, recon droids and Battlefront II have their own cameras and are the
same with either. The option is not shown in a Battlefront II battle.

## Controllers

Connect a controller before launch or during play. Xbox, PlayStation
(DualShock 4, DualSense), Switch Pro and the Steam Deck's controls are named by
their own buttons; other pads use the community controller database that
ships with the client. Pads that Steam Input hands to games as a virtual pad
are left to Steam. The directional pad moves menu focus, the bottom face button
confirms, the right stick moves a pointer and Start pauses a battle. Text
boxes take letters from the directional pad.

On macOS, see [the controller input labels and troubleshooting steps](controllers.md#xbox-and-playstation-controllers-on-macos).

On Windows, a controller that sends no input no longer blocks the one you
use. The game searches for PlayStation controllers in the background so a slow
device scan cannot hold up drawing. For Flydigi controllers, see [PC mode and the XInput indicator](controllers.md#flydigi-controllers-on-windows).

Each game has its own default layout, after its console controls: for
example, in Battlefront II the left stick click sprints (a ground vehicle
boosts), the bottom face button brakes a vehicle, West reloads on foot,
the right and left shoulders cycle primary and secondary weapons in line
with the right and left triggers, and Back shows the map on a tap and
the scoreboard while held. **Options > Controller Options** sets the
stick dead zone, [movement threshold on foot](controllers.md#feel),
look sensitivity, response curve and acceleration, invert
look, vibration (`Off`, `Low`, `Medium`, `High`), aim assist and menu
confirm button (bottom or right face button, for Nintendo-style menu
confirmation), and **Button Layout** changes any button per
game and seat: choose a row and press the new button (the two buttons swap).
Existing custom rebinds stay preserved across updates; untouched defaults
follow the current layout.
The default player saves changes in `controller-settings.json` in the user
data directory; additional named players keep separate files under
`controllers/`. Nothing is written until a setting changes. In Battlefront II
the control hints name the controller's buttons while it is in use.

Aim assist is on by default. In Instant Action it slows the right stick
over a visible enemy on foot, gently follows the target when the left stick
leaves the dead zone and bends a primary shot toward it within a small cone.
Raising Movement Threshold leaves this behavior unchanged. Online it only slows the
stick, and only on servers whose host turned on **Controller Aim Assist** (off
by default, [optional gameplay rules](native-server.md#optional-gameplay-rules)).
The mouse uses its normal look and shot direction in every mode. Vibration
works on Linux (including Switch Pro via `hid-nintendo`) and Windows (Switch
Pro rumble on Windows uses Steam Input); every pulse is bounded and stops
on pause, death, leaving a battle, focus loss or disconnect. The default
layouts of both games are drawn in [controllers.md](controllers.md).

So far the controller support has been played with virtual Xbox and Nintendo
Switch Pro controllers on Linux (including kernel `EV_FF` rumble tests);
real physical controllers on Linux, Windows, macOS and the Steam Deck have
not been tried yet.

## Steam and Discord

Friends on Steam and Discord see the player in Battlefront Eternal. The
client offers once to add itself to the player's Steam library as a non-Steam
game, and then starts through Steam whenever Steam is open, so Steam shows
"Playing Battlefront Eternal" and counts the time. Discord Rich Presence
shows the menus or the battle (map, era, side, server, players) over
Discord's local socket. OPTIONS > STEAM & DISCORD has both. See
[presence.md](presence.md).

## Running and packaging

For native builds, see "Building native packages locally" in
[development.md](development.md). The scripts under `build/native/` stage the
unpacked folder (`build/native/stage.py`), build the Linux `.deb` and
`.AppImage` (`build/native/package-linux.py`), build the Windows NSIS installer
(`build/native/package-windows.py`), build the Mac app bundle and its disk
image (`build/native/package-macos.py`, signed by `build/native/sign-macos.py`),
pack the headless Linux server archive
(`build/native/server-archive.py`), pack the content-addressed update payload
(`build/native/update-payload.py`), and verify every artifact
(`build/native/check-packages.py`).

Targets:

| Platform | Output | Architectures |
| --- | --- | --- |
| Linux (Ubuntu, Omarchy) | AppImage, deb and server `.tar.xz` | x64, arm64 |
| Windows | NSIS installer | x64 |
| macOS | app bundle in a disk image (dmg) | arm64 |

## Continuous integration

`.github/workflows/ci.yml` runs on GitHub-hosted runners for every push to
`main`, every pull request and on demand: the generated-code check
(`cargo xtask check`), Linux `x64` and `arm64` unit and integration tests
and the Python tests of the preparation and packaging tools
(`build/ci/python-tests.py`), Windows `x64` unit tests, and the software
OpenGL `renderer-smoke-native` job.
No job in this repository uses a self-hosted runner.

A change of documentation only (`**/*.md`, `docs/**`, `LICENSE`) runs the
repository policy (`.github/workflows/policy.yml`, on every change) and
nothing else. The Linux `x64` script
`build/ci/linux.sh` runs as two jobs side by side: `lint` (formatting, policy,
Clippy and its budgets, the determinism budget, the server start, the Python
tests) and `tests` (the workspace tests). On a pull request Linux `arm64` runs
the determinism gate, the release build and the app smoke; its full test pass
runs on `main`. When every job passes, the run leaves an artifact
`ci-pass-<tree>`; the release workflow skips its own test suites for a tree a
run of this repository's own branches passed. `build/ci/quick.sh` is a short
check for a machine with many cores before pushing: the policy, the budgets
and the tests of the crates a branch changes.

`build/first-start-matrix.sh` plays the start of every kind of player with the
packaged client and the real preparation tools: owning the 2004 game, the 2005
game or both; starting fresh, from the library the previous preview prepared,
or from one a stopped preparation left unfinished; on Linux and, under Wine, on
the Windows build. It needs both games, so no hosted runner can run it: run it
by hand before a release (about 6 minutes with `--quick`, half an hour for the
whole Linux half; see its header). Wine is not Windows: the part that needs no
game, the preparation tools' own tests with the Python the installer ships,
runs on GitHub's Windows runner in every pull request (job `windows-tools`).

The macOS `arm64` checks are `build/ci/macos.sh` (the same lint, tests and
server start as Linux), then the app bundle, disk image and update payload
built and checked by `build/ci/macos-package.sh`, and a start of the packaged
app. Pull requests from forks, and manual runs, do them on GitHub-hosted
runners. For `main` and for pull requests whose branch is in this repository, a
Mac the project runs does them and posts the commit status
`macOS (project Mac)`; those runs show the hosted macOS jobs as skipped. That
Mac is not a GitHub Actions runner: it takes nothing from a workflow and
fetches only this repository's own branches.

`.github/workflows/release.yml` builds the native Windows (`windows-latest`
MSVC `x64`) and Linux (`ubuntu-24.04` `x64` and `ubuntu-24.04-arm` `arm64`)
desktop installers, dedicated server archives and update payloads with the
pinned Rust toolchain (`1.99.0`, `--locked`), runs the native Rust test
suites (unless CI already passed on the same tree) and the distribution
tests, verifies each package on its runner with
`build/native/check-packages.py`, and publishes the release through
`build/publish-distribution.py`. A Windows installer without a code-signing
certificate shows a SmartScreen warning. The same workflow builds the Mac app
on a hosted Apple silicon runner and attaches it to the release as one build
input archive; the project's signing Mac signs and notarizes it, the
release host publishes the notarized disk image on the download site, and
`.github/workflows/release-mac-files.yml` checks it against the signing Mac's
public key and attaches it to the same release
([desktop-updates.md](desktop-updates.md)). That job is not part of the
release job: it never delays or changes the Windows and Linux release of its
own run. Like any build job, a Mac job that hangs keeps its run open until
its timeout (60 minutes), and the next release run starts after that.

## Networking in the desktop client

In `bfe-client`, UDP transport (`rust/bfe-transport`), session authentication,
master directory queries, LAN discovery and rendezvous signaling
(`rust/bfe-online`) run directly in Rust on background threads so game packets
never wait behind the render thread. Master HTTPS requests use an explicit
connection timeout per address family (`rust/bfe-online`) so congested links or
hosts without an IPv6 route fall back cleanly.

## Not done yet

- The headphone decoder (`tools/make_binaural.py`) is not part of
  preparation: it downloads its HRIR set and needs heavier dependencies.
- The planned server-data import/export flow.
- Final application art, signing certificates, and Windows arm64.
- Native TURN over TCP/TLS in `rust/bfe-transport`, for networks that block
  UDP (`docs/native-udp-transport.md`).
