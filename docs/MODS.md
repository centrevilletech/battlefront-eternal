# Mods

Battlefront Eternal includes a built-in mod manager for *Star Wars:
Battlefront* (2004) and *Star Wars: Battlefront II* (2005). Community maps
and replacement mods are managed directly from **MODS** on the main menu,
played in Classic or Enhanced mode, and kept completely separate from your
base game library.

Website overview: <https://battlefronteternal.com/mods/>

## What mods are supported

The manager inspects every archive or folder and detects the game and kind of
mod automatically:

- **Add-on maps (2004 and 2005):** folders containing `addme.script` beside a
  `data/_lvl_pc` (or `Data/_LVL_PC`) tree at any depth. Compiled script
  headers tell the 2004 game (Lua 4.0) and the 2005 game (Lua 5.0) apart
  automatically. Mod maps appear in Instant Action after the game's own maps
  with a **MOD** badge and author credit.
- **Replacement mods (2004 and 2005):** replacement files for `side/`, `fpm/`,
  `sound/`, `movies/`, `load/`, `shell/`, world folders or shared archives
  (`common.lvl`, `ingame.lvl`, `mission.lvl`, extra `Locl` localization
  archives), whether under `_lvl_pc`, in a bare tree or as loose files.
  Loose stock archives (such as `cis.lvl`, `tat2.lvl`, `cw.lvl`, `common.bnk`
  or `*.mvs`) normalize to their tree targets so conflicts and load order are
  tracked accurately.
- **Lua mission scripts:** for Battlefront II (2005) add-on maps and
  replacement `mission.lvl` mods, compiled Lua 5.0 mission scripts run at
  runtime inside `rust/bfe-script`, the engine's pure-Rust, sandboxed,
  deterministic Lua 5.0.3 virtual machine (`#![forbid(unsafe_code)]`; see
  [docs/scripts.md](scripts.md)). Preparation also runs each add-on's
  `addme.script` to discover its missions. For Battlefront (2004) add-on maps,
  compiled Lua 4.0 scripts (`addme.script` and `mission.lvl`) are read during
  preparation and played on the engine's Conquest rules.
- **Classic is never touched:** mods prepare beside your prepared library,
  never inside it and never inside your Steam or GOG folder. Flipping
  **CLASSIC ONLY** at the top of Installed or in the Instant Action footer
  turns every mod off at once so both games play bit for bit as released,
  while keeping every mod installed.
- **Audio and menus:** a mod's own sound banks play in Classic sound (no
  Enhanced bank is generated for mod audio). When a replacement mod overrides
  a stock sound bank or stream, the stock Enhanced override for that bank or
  stream is skipped so the mod's own audio plays. Replacements of `shell.lvl`
  menus install with a notice that they have no effect, because Battlefront
  Eternal draws its own menus.

### Not built yet / refused by design

- **Refused by design:** mods that replace the game's executable
  (`Battlefront.exe`, `BattlefrontII.exe`) or inject a library (`.dll`,
  `.asi`, such as shader hooks or memory launchers) are never supported and
  are refused with a plain reason.
- **Installers not executed:** Windows installer programs (`.exe`, `.msi`)
  and self-extracting `.exe` archives are never run. If a mod is distributed
  only as an installer, add the unpacked mod folder once you have its data
  files.
- **Still in progress:** custom eras and extra game modes provided by the
  Unofficial v1.3 Patch for dependent mods are not yet wired into the mission
  list.

## Getting and managing mods

Open **MODS** from the main menu (between **MULTIPLAYER** and **REPLAYS**).
The screen has three tabs (**FEATURED**, **INSTALLED**, **ADD A MOD**) and a
game switch (**BATTLEFRONT II** / **BATTLEFRONT**), and works with mouse,
keyboard (`Tab`/`Shift+Tab`, arrows, `Enter`, `Space`, `Escape`) or a
controller (`LB`/`RB`, D-pad, `A`, `X`, `B`) in all three menu looks
(Eternal, Battlefront 2004 and Battlefront II 2005).

### Featured

The Featured tab loads a curated list of community mods for each game over
HTTPS from `https://battlefronteternal.com/mods/catalog.json` and keeps a local
cache for offline use. Card pictures load lazily over HTTPS from the mod's own
page and cache locally (WebP pictures are converted to PNG in safe Rust; no mod
images are bundled with the app).

- **One-click install:** where the author's host permits direct HTTPS
  downloads and the catalogue pins a SHA-256 checksum (currently GameBanana
  and GitHub releases), click **INSTALL**. The manager downloads over HTTPS,
  verifies the SHA-256, unpacks and prepares the mod automatically.
- **From its page:** where a host requires a browser check, short-lived
  mirror token or account (such as ModDB or Nexus Mods), click
  **GET IT FROM ITS PAGE**. Your system browser opens the author's page while
  the manager watches your Downloads folder once a second for a settled
  archive matching the mod's file name or expected size (within 2%). As soon
  as the download completes, **FOUND IN YOUR DOWNLOADS: INSTALL THIS?**
  appears with the author's credits. (Linux watches the XDG downloads folder;
  Windows watches your profile's `Downloads` folder; macOS watches
  `~/Downloads`, asking permission once. Drag-and-drop and **CHOOSE AN
  ARCHIVE** always work as well.)

### Add a Mod

Drag and drop any supported archive or unpacked folder onto the main menu or
the MODS screen, pick one with **CHOOSE AN ARCHIVE** or **CHOOSE A FOLDER**,
or paste a direct `https://` link. Every source is inspected before anything
installs: **ABOUT TO INSTALL** shows which game it targets, what maps or
files it adds or replaces, file count, size and how it behaves online.

### Installed, load order and conflicts

On the **INSTALLED** tab you can:

- toggle **CLASSIC ONLY** on or off;
- enable or disable individual mods;
- move replacement mods earlier or later in the load order (a later mod wins
  when two enabled mods replace the same file);
- view conflicts explicitly in a mod's detail pane (showing each shared
  target and which mod wins);
- inspect problems, sizes, added missions, version, licence notes and a link
  to the mod's page;
- run **PREPARE** if a mod needs preparation or re-preparation.

## Supported archive formats

| Format | Support | How it is handled |
| --- | --- | --- |
| Folder | Unpacked folder at any depth | Read in place; stray program files skipped |
| ZIP (`.zip`) | Stored, Deflate, LZMA and ZIP64 | Built-in pure-Rust reader with path, link and size checks |
| 7z (`.7z`) | LZMA, LZMA2, Deflate and PPMd | Pure-Rust reader (`sevenz-rust2`, Apache-2.0) under the same checks |
| RAR (`.rar`) | RAR 1.5 to 4.x and RAR 5, solid archives and multi-part sets (`.partN.rar` or `.rar`/`.r00`) | Read with [rar-reader](https://github.com/centrevilletech/rar-reader) (BSD-2-Clause, safe Rust, ported from libarchive). Place every part of a multi-part set in one folder and add any part. Password-protected archives and links are refused plainly. |

## Where mods live on disk, and how to remove one

Mods live inside a `mods/` folder under your Battlefront Eternal user data
folder (for `bfeserver`, under the server's data folder or `modsDir`):

- **Windows:** `%APPDATA%\Battlefront Eternal\mods\`
- **Linux:** `~/.config/Battlefront Eternal/mods/`
- **macOS:** `~/Library/Application Support/Battlefront Eternal/mods/`

Inside `mods/`:

- `mods/<id>/source/`: the mod's extracted files as its author published
  them, minus any omitted program files.
- `mods/<id>/bfe-mod.json`: the mod record (id, name, version, authors, game,
  kinds, source and page URLs, archive SHA-256 and size, licence note,
  description, added missions, replaced files and problems).
- `mods/<id>/prepared/<generation>/`: prepared mod content kept beside your
  base library (`swbf2/.content/` for Battlefront II; the folder itself for
  Battlefront 2004). Map mods hard-link unchanged library files (or copy
  across drives) and drop byte-identical duplicates, so a typical add-on map
  takes about 50 to 100 MB on disk. Pure replacement mods keep only changed
  files and pruned manifest deltas. Rebuilt automatically when the
  preparation tools' generation changes.
- `mods/.overlay/<family>-<map>-<hash>/`: cached composed content roots built
  on demand when one or more replacement mods are enabled (at most 8 cached
  roots are kept, pruned on prepare or remove; never created or read when all
  mods are off or **CLASSIC ONLY** is on).
- `mods/state.json`: enabled mods, load order, `classicOnly` and optional
  per-profile overrides. Never written while no mod is installed, and removed
  when the last mod is removed.
- `mods/cache/catalogue.json` and `mods/cache/images/<sha256>.<ext>`: cached
  remote catalogue and card pictures.

### Removing a mod

1. Open **MODS > INSTALLED**.
2. Select the mod and choose its remove (`x`) button.
3. Confirm removal (**KEEP IT** is selected by default so an accidental press
   never deletes a mod).

Removing a mod deletes only `mods/<id>/`, removes its entry from
`mods/state.json` (removing `state.json` entirely when the last mod is
deleted) and prunes the overlay cache. Your base prepared library and your
Steam or GOG installation are never touched.

## Safety

Mods are treated strictly as data, never as native programs:

- **No executables or libraries:** no `.exe`, `.msi`, `.dll`, `.asi` or shell
  or batch script from a mod is ever run or installed. Stray program files
  inside a data archive are skipped with a notice.
- **Sandboxed scripts:** compiled mission scripts run only inside the game's
  existing Lua script host with its existing limits.
- **Archive safety rules:** every ZIP, 7z and RAR archive enforces the same
  checks as `.bfepack`: refuses `..` path traversal, absolute paths, drive
  letters, Windows device names (`CON`, `NUL`, `COM1`, etc.), symbolic links,
  hard links and special files, encrypted entries, case-collision duplicates,
  more than 100,000 files or more than 16 GiB unpacked.
- **Verified HTTPS downloads:** every catalogue download and every redirect
  hop must use `https://` with no embedded credentials, streams within a size
  cap (the listed size, or 8 GiB when unlisted) and checks its pinned SHA-256
  before unpacking. Catalogue responses are capped at 4 MB; card pictures at
  8 MB and 4,096 pixels per side.
- **Atomic staging:** installs unpack into a staging folder and rename into
  place only when complete. A mismatch, error or cancel removes the temporary
  download and staging folder and leaves your library and existing mods
  untouched.

## Online play

Unmodded servers and players without mods behave exactly as before: protocol
5 is unchanged, unmodded servers send no new fields and older clients and
servers keep working.

- **Server browser:** servers running mods display a **MODS** badge, and a
  Mods filter (**ALL SERVERS** / **NO MODS** / **WITH MODS**) appears when
  any listed server runs mods.
- **Get and join:** joining a modded server whose mods you lack (or have in a
  different version) opens one confirmation sheet naming each required mod,
  its author, total download size, host domain and whether its SHA-256 is
  verified in the featured catalogue. Nothing is downloaded until you choose
  **GET AND JOIN**. Verified catalogue mods download, verify, unpack, prepare
  and join automatically; unverified mods are marked plainly and offer their
  `https://` page to open instead. Declining returns to the server browser.
- **Unmodded servers:** joining a server that plays the game as released
  automatically turns off your simulation-affecting mods for that session (or
  all of your mods if the server sets `"allowClientMods": false`), shows a
  one-time notice on the loading screen (`YOUR MODS: <name> is off for this
  server: it plays the game as released. Back when you leave.`) and turns
  them back on when you leave. Cosmetic-only client overlays (`audio/`,
  `common/shell/`, `common/hud/`, which stay outside simulation admission
  fingerprints) may still play locally when the server allows client mods.
- **Mixed rotations and sitting out:** on a server whose rotation mixes stock
  and mod maps, a player without a mod map (or with a different version)
  stays connected and sits that battle out in the spectator seats (`SITTING
  OUT: needs mod <name>. Joining next.`), then joins the next battle
  automatically. A client whose archive hash matches the server's but whose
  prepared files differ on a 2004 mod map is refused with a message naming
  the mod, its version and its authors.

## For server operators

Dedicated servers (`bfeserver`) use the exact same `mods/` layout as the
desktop app. Prepare your mods and place them in `modsDir` (default
`<data>/mods`), enable them in `mods/state.json`, and list their maps in
`rotation` in `config.json`:

```json
{
  "modsDir": "/var/lib/bfeserver/mods",
  "allowClientMods": true,
  "rotation": [
    "swbf1/corus1:rep:conquest",
    "swbf1/nab2:rep:conquest"
  ]
}
```

- **Rotations and overlays:** rotation entries keep the standard
  `swbf1/<map>:<side|era>:<mode>` and `swbf2/<map>:<era>:<mode>` syntax.
  Enabled, prepared map mods play from their prepared root; enabled
  replacement mods in `modsDir` layer onto the server's battles in load order
  and are declared automatically.
- **Server advertisement:** when a server's rotation uses mods, `bfeserver`
  adds `mods` to its `/info` reply, directory registration (up to 32 entries:
  `id`, `name`, `version`, `authors`, `contentHash`, `sizeBytes`, `sourceUrl`
  and `maps`) and LAN reply (up to 4 compact entries: `id`, `name`,
  `version`, `contentHash` and `sizeBytes`). `contentHash` is the SHA-256 of
  the installed archive, or of its prepared files when installed from a
  folder.
- **Client cosmetic policy:** set `"allowClientMods": false` in `config.json`
  to forbid players' own cosmetic mods on the server. Servers without mods
  send neither `mods` nor `allowClientMods`.

## Credit and the featured list

Every mod carries its author's name and a link to its page everywhere it
appears: Featured cards, detail views, Installed rows, Instant Action, the
loading screen (`A MOD: <name> by <authors>`) and **CREDITS** (**MODS**
section).

Every mod listed below is the work of its respective authors. Battlefront
Eternal does not copy, host or redistribute any mod's files: downloads come
from the authors' own published hosts where direct HTTPS downloads are
allowed, or through your browser on the author's page. Listing a mod in the
catalogue does not imply endorsement by its author.

### Star Wars: Battlefront II (2005)

| Mod | Author | Kind | Delivery | Page |
| --- | --- | --- | --- | --- |
| "STAR WARS Battlefront 2 Remaster" | Harrisonfog | Total conversion, Map, Side, Sound | From its page, ZIP (installer inside) | [ModDB](https://www.moddb.com/mods/hd-graphics-mod) |
| Star Wars Battlefront Conversion Pack | Gametoast Conversion Pack Team | Map, Side, Total conversion | From its page, Installer (.exe) | [ModDB](https://www.moddb.com/mods/star-wars-battlefront-conversion-pack) |
| "Star Wars Battlefront III Legacy" | Battlefront III Legacy Mod Team, El_Fabricio, iamastupid (Shaymin), Ryan Hank, Surestsafe, Lomiada1, S1thK3nny, River, bk2-modder, [GT]Anakin, jedimoose32 | Total conversion, Map, Side | From its page, RAR | [ModDB](https://www.moddb.com/mods/star-wars-battlefront-iii-legacy) |
| Dark Times II: Rising Son | Maveritchell | Total conversion, Map, Side | From its page, ZIP (installer inside) | [ModDB](https://www.moddb.com/mods/the-dark-times) |
| Ultimate Battlefront: The Clone Wars | Xavious | Side, Map | From its page, ZIP | [ModDB](https://www.moddb.com/mods/ultimate-battlefront-the-clone-wars) |
| Star Wars Battlefront 2: Battles of the Storm | Lorul1 | Map | From its page, RAR | [ModDB](https://www.moddb.com/mods/star-wars-battlefront-2-battles-of-the-storm) |
| Tatooine At War | El_Fabricio | Map | From its page, 7z | [ModDB](https://www.moddb.com/mods/tatooine-at-war) |
| Star Wars Battlefront 2 - Xbox DLC Content for PC | iamastupid (iamashaymin) | Map, Side | From its page, RAR | [ModDB](https://www.moddb.com/mods/xbox-dlc-content-for-pc) |
| Unofficial v1.3 Patch | [RDH]Zerted | Interface, Other | One-click, ZIP | [GitHub](https://github.com/Gametoast/un-official-patch) |
| Coruscant: Streets | Rends | Map | One-click, ZIP | [GameBanana](https://gamebanana.com/mods/402813) |

### Star Wars: Battlefront (2004)

| Mod | Author | Kind | Delivery | Page |
| --- | --- | --- | --- | --- |
| Star Wars: Battlefront - Anniversary Edition | Giftheck | Total conversion, Map, Side | From its page, ZIP | [ModDB](https://www.moddb.com/mods/star-wars-battlefront-anniversary) |
| Scarif: Beach | Giftheck | Map, Side | From its page, ZIP | [ModDB](https://www.moddb.com/mods/scarif-beach) |
| TCW Battles | wsa30h | Side, Map | From its page, RAR | [ModDB](https://www.moddb.com/mods/tcw-battles) |
| Sereja's Umbara: Shadow Forest | Sereja | Map, Side | From its page, RAR | [ModDB](https://www.moddb.com/games/star-wars-battlefront/addons/serejas-umbara-shadow-forest) |
| Sereja's Naboo: Otoh Gunga | Sereja | Map, Side | From its page, RAR | [ModDB](https://www.moddb.com/games/star-wars-battlefront/addons/serejas-naboo-otoh-gunga) |
| Naboo: City of Theed | Sereja | Map, Side, Sound | From its page, RAR | [ModDB](https://www.moddb.com/games/star-wars-battlefront/addons/naboo-city-of-theed) |
| Visually-Improved Sides Mod | Giftheck (Gistech) | Side, Sound | From its page, ZIP | [ModDB](https://www.moddb.com/mods/visually-improved-sides-mod) |
| SWBF1 and 2 Mixed | Cade29 | Map, Side | From its page, ZIP | [ModDB](https://www.moddb.com/mods/swbf1-and-2-mod) |
| Coruscant: City | Rends | Map, Side | One-click, ZIP | [GameBanana](https://gamebanana.com/mods/144817) |

## For mod authors

Want your mod added to Featured, your credit or page link updated, direct
one-click download enabled or switched to page-only, or your mod removed from
the featured list? Open an issue on the
[Battlefront Eternal GitHub repository](https://github.com/centrevilletech/battlefront-eternal/issues)
with your mod's name and page link.
