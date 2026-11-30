# Mods

Battlefront Eternal installs mods made for the two games beside the player's
prepared library and never changes the library itself. With every mod off,
or with "Classic only" on, the game is the unmodded game. Mods are data: no
program, library or command script from a mod is ever run or installed, and
a mod's mission scripts run only in the game's own script host.

This page describes what is implemented. The code is in
`rust/bfe-desktop/src/mods/` (detection and installation) and
`rust/content/src/mods.rs` (the records shared by the client and the server).

## What a mod can be

The game works out what a mod is from its files; the player picks an archive
or a folder and nothing more.

| Kind | How it is recognised |
| --- | --- |
| Add-on map, 2005 game | A folder holding `addme.script` with a `data/_lvl_pc` tree beside it (its `mission.lvl`, world folder, own sides and sounds), at any depth of the archive or folder |
| Add-on map, 2004 game | The same layout with `Data/_LVL_PC`; told apart by its compiled scripts |
| Replacement | Files laid out like the game's own `data/_lvl_pc`: `side/`, `fpm/`, `sound/`, `movies/`, `load/`, `shell/`, a map folder, or a shared archive such as `common.lvl` or `ingame.lvl`, under a `_lvl_pc` folder, in a bare tree, or loose |

Names are matched without regard to case, as the games' own loader does.
Which game a mod is for comes first from its compiled scripts (the 2004
game's are Lua 4.0 chunks, the 2005 game's Lua 5.0), then from file names
only one game has (`ingame.lvl`, `fpm/` for the 2005 game; the language
folders of `common/` and `shell/` for the 2004 game), then from the
archive's own name. A mod whose files say neither is treated as a 2005 mod
and the player is told so.

An add-on's own sides, sounds and loading pictures belong to its own
missions and replace nothing. A replacement of the menus (`shell.lvl`) is
installed but has no effect, because Battlefront Eternal draws its own menus;
the mod says so.

### Refused, with the reason

- A mod that replaces the game's own program (`BattlefrontII.exe`,
  `Battlefront.exe`) or works by loading a library into it (`.dll`, `.asi`,
  for example a `d3d9.dll`).
- A mod published only as an installer program (`.exe`, `.msi`): the player
  is asked for the `.zip` or `.7z`, or the folder the installer fills.
- An archive that fails the content-pack rules: a path that leaves the
  archive (`..`, an absolute path, a drive letter), a Windows device name, a
  link or special file, an encrypted entry, two paths that differ only in
  case, more than 100,000 files or more than 16 GB unpacked.
- A mod for a game the player has not prepared yet (prepare the game first).
- An archive or folder holding no file either game reads. When it holds
  another archive, the player is asked to unpack that first.

Any other program file in a mod (an installer, a launcher, a batch file) is
left out of the install, and the player is told how many were left out.

## Archive formats

| Format | Support |
| --- | --- |
| Folder | Read in place |
| ZIP | Stored, Deflate and LZMA entries, ZIP64 |
| 7z | Read with `sevenz-rust2` (Apache-2.0, pure Rust): LZMA, LZMA2, Deflate, PPMd |
| RAR | RAR 1.5 to 4.x and RAR 5, solid archives and multi-part sets (every part in one folder; any part can be added), read with `rar-reader` (BSD-2-Clause, safe Rust, a port of libarchive's readers). A password-protected archive, and a link inside one, are refused in plain words |

## On disk

Under the user data folder (a server's data folder for `bfeserver`):

- `mods/<id>/source/`: the mod's files as its author published them, less any
  program file.
- `mods/<id>/bfe-mod.json`: the record: id, name, version, authors, game,
  kinds, source and page addresses, the archive's SHA-256 and size, licence,
  description, the add-on folders and replacement roots found, the missions
  it adds, the files it replaces and the problems found.
- `mods/state.json`: which mods are on, in which order (a later mod wins a
  file two mods replace), and "Classic only", for the default profile and
  per profile where one differs. It is not written while no mod is
  installed, so a profile at its defaults stays byte for byte as it was.

An install unpacks into a staging folder and moves it into place at the end:
a cancel or a failure leaves nothing behind and keeps an earlier install of
the same mod. Installing the same archive again reuses its folder; another
mod with the same name gets a numbered id. Removing a mod removes its folder
and its place in `mods/state.json`, nothing else.

Two enabled mods that replace the same file are listed as a conflict with
the order that decides it; nothing is guessed.

## Preparation beside the library

A 2005 add-on map is prepared by the same tools that prepare the game, into
`mods/<id>/prepared/<generation>/`; the prepared library is read and never
written. `tools/prepare.py --mod` (`tools/zero_mod2.py`) is given the mod's
add-on folders (`BFE_MOD_ADDONS`), the mod's folder to write
(`BFE_CONTENT_DIR`) and the prepared library (`BFE_BASE_CONTENT`), and:

1. runs each add-on's `addme` script as the game's shell does (the script
   recorder's `addon` command) and keeps the missions it lists for Instant
   Action or multiplayer that its own `mission.lvl` holds and that it declares
   with `AddDownloadableContent`. The map, era and mode names come from the
   game's mission list and the add-on's own text, as the game shows them;
2. leaves out, with the reason, a mission whose map has the name of one of the
   game's own maps, and one its `mission.lvl` does not hold;
3. records each mission's setup from the add-on's `mission.lvl` (add-ons carry
   their own copies of the shared mode scripts) and runs the game's own map,
   effects and army steps for them. A mission's `dc:` files are the add-on's;
   an army it reads with `dc:` is the add-on's own even when one of the game's
   has the same name. An army of the game's that the library already holds
   with every class the mod's missions ask for is not prepared again;
4. removes the files it wrote that the library holds byte for byte at the same
   place (the game's own voice-over streams, for example): a battle reads the
   mod's folder over the library, so the same bytes are read either way. A
   typical add-on map comes to 50 to 100 MB.

Each step's products land in a working folder of its own and are moved into
the mod's folder when the step ends; `.prepare-mod.json` records the finished
steps, the missions and the problems found. The client runs the tools into
`<generation>.work` and renames it to `<generation>` once the run is complete,
so a stopped or failed run is taken up where it was by the next one, and only a
complete folder is ever played. A new generation of the tools prepares the mod
again. Progress is reported per step with the time left from the steps the run
has finished; a cancel stops the tools and every program they started.
Installing an add-on map prepares it straight away; a failed preparation
keeps the install and its reason, and a cancelled first install leaves nothing.

A 2004 add-on map is prepared the same way by `tools/zero_mod1.py` (the same
`prepare.py --mod`, with the 2004 game's profile and its prepared library as
`BFE_BASE_CONTENT`). The run sees the game and the mod's add-ons only: add-ons
the player installed in the game's folder are left out of it. It lists the maps
each `addme` script appends, leaves out with the reason one that has the name of
one of the game's own maps or needs a file neither the add-on nor the game has,
and runs the game's own catalog, army, map and effects steps for the rest. An
army its missions read with `dc:` is prepared from the add-on, and so is one
the library lacks; an army no team plays (an add-on's air traffic, its locals)
may come out without soldiers. The mod's folder then gets the library's menu
catalog (`common/shell/shell.json`) listing only the mod's maps, a flyover only
when its movie is listed, and the library's sound index with the mod's entries.

Replacement mods (sides, sounds, interface, loading screens, loose worlds,
scripts and extra localization archives) are prepared the same way beside the
library. `prepare.py --mod` receives a JSON map of normalized replacement
targets to extracted source files (`BFE_MOD_REPLACES`), builds a temporary
virtual `GameData` tree that overlays those files onto the game's archives
without touching the game folder or the library, runs only the affected steps
into the mod's folder, merges any extra localization (`Locl`) archives, drops
byte-identical library copies, and for pure replacement mods prunes shared
manifests (`audio/index.json`, `firstperson/manifest.json`,
`common/hud/presentation.json`, `common/shell/load2.json`,
`common/common.json`, `common/shell/shell.json`, `missions.json`) down to
their changed entries so multiple mods compose cleanly. Archives that do not
take effect in this engine (for example 2005 `shell.lvl` menus) are recorded
in the mod's problems list without failing the rest of the mod.

### What a mod run does that the game's own run does not

An add-on's missions use the game the way the game loads them, so the run
gives the steps what the game would have loaded:

- An army a mission reads both from the game (`SIDE\tur.lvl`) and from its
  add-on (`dc:SIDE\tur.lvl`) is handed to every step as one archive of the
  two, the add-on's last, as a later definition of a class replaces an
  earlier one in the game.
- The add-on's armies take their parent classes, and the animation banks
  their soldiers name, from the game's armies the missions read: the game
  keeps one table of loaded classes and banks.
- Their classes are written in lower case, as the engine names a mission's
  classes (the game matches them without regard to case).
- A vehicle the add-on's map places whose model no archive the missions read
  holds is left out: the game creates no object of a class it has not loaded.
- A surface whose texture no archive the missions read holds (Ancient Research
  Facility borrows two of the game's Kamino and Hoth textures without loading
  those worlds) is drawn untextured by the game; the run gives it a plain white
  texture (`bfe_untextured`), which draws the same, since the renderer's surface
  shaders are those the game's own maps need.
- A soldier model rooted at another dummy than DummyRoot (an older export's
  GroundDummy, in the place the game's soldier skeletons keep DummyRoot) has
  that root named DummyRoot, so it is built and animated as the game's own.

## Playing a mod's missions

A finished prepared folder is a complete content root in the library's own
shape (`prepared/<generation>/swbf2/.content` for the 2005 game, the folder
itself for the 2004 game): the mod's own files and hard links to the library's
other files its missions read (everything but the other maps and the Enhanced
sound; copies where the mod's folder and the library are on different drives).
A 2005 root carries its own `missions.json` listing the mod's missions, a 2004
root its own menu catalog listing the mod's maps.

- Instant Action lists the maps of every enabled, prepared mod with the game's
  own, each under its mod's name with its authors, its missions playable as the
  mod's record says. The game's own list is unchanged.
- A battle on a mod's map is played from that mod's content root (the last
  enabled mod in the load order when two offer the same map); every other
  battle is played from the library when no replacement mod is enabled.
- When one or more replacement mods are enabled for the game (and "Classic
  only" is off), `battle_content_root` composes a cached content root under
  `mods/.overlay/` by hard-linking the base root's files for that battle's
  map and applying each enabled replacement mod in load order (a later mod
  wins a file two mods replace). Shared manifests are merged into new files,
  replaced PNG textures drop stale `ktx2.json` entries for those images, and
  replaced sound banks or streams drop their stock Enhanced audio overrides
  so the mod's own audio plays. The base library is never modified.
- With no mod installed, every mod off or "Classic only" on, nothing in
  `mods/.overlay/` is read and the unmodded library is returned directly.
- A mod's own sound banks have no Enhanced version, so its missions play the
  Classic sound.

## The catalogue and downloads

The featured mods come from a catalogue served at
`https://battlefronteternal.com/mods/catalog.json` (JSON, snake_case keys), so
it can change without a release; the client caches the last copy under
`mods/cache/catalogue.json` and falls back to it, or to the bundled copy built
into the client, when it is offline. Per mod it gives the id, game, name,
version, authors, kinds, page address, download addresses, SHA-256 and size of
the archive, licence or permission note, picture address, description, what it
adds, the build it was tested with and the result (`works`,
`works-with-gaps`, `not-yet`) with its gaps, and optionally the MD5 its host
lists, the archive's format and the ids of the mods it `requires`.

- An entry installs in one click only when it has at least one `https://`
  download address with no credentials in it and a SHA-256. Every address,
  and every address a redirect leads to, must be `https://`.
- A download streams into a temporary file under `mods/`, is checked against
  its SHA-256 and size cap as it arrives, and is installed from there; a
  mismatch, a failure or a cancel removes it and installs nothing. Installing
  the same catalogue entry again updates the mod in place.
- The catalogue's response is capped at 4 MB, a picture at 8 MB and 4,096
  pixels a side, an archive at its listed size (8 GB when none is listed).
- Card pictures are cached under `mods/cache/images/` as PNG or JPEG; a WebP
  picture is decoded with `image-webp` (safe Rust) and kept as PNG.
- A mod's record keeps the catalogue's `requires`.

## Online

A server without mods, and a player without mods, behave exactly as before:
no reply gains a field, and the protocol is unchanged (5).

- A server's mods live in `modsDir` (in `config.json`; `<data>/mods` when it
  is absent), laid out as a player's. A rotation entry on a map an enabled,
  prepared mod there adds is played from that mod's prepared root; enabled
  replacement mods in `modsDir` are layered onto the server's battles in load
  order and declared in the server's `mods` list.
- Its `/info` reply, its directory entry and its LAN reply list the mods its
  rotation plays (`mods`: id, name, version, authors, `contentHash`,
  `sizeBytes`, `sourceUrl` and the `maps` it adds; a LAN reply keeps the id,
  name, version, hash and size, as it is one datagram). `contentHash` is the
  SHA-256 of the archive the mod was installed from, else of its prepared
  files. A mod's map is listed under the title its mod gives it.
- `"allowClientMods": false` in `config.json` forbids players' own mods on
  the server; the replies then say `"allowClientMods": false`.
- A player who joins plays a battle from their own copy of the server's mods
  (maps and server replacement mods) when their hashes match, whether they
  have them switched on or not. When the server allows client mods, the
  player's own enabled cosmetic-only replacement mods (`audio/`,
  `common/shell/`, `common/hud/`) may also overlay; simulation-affecting mods
  the server does not play are never read in the session.
- A player without the mod, or with another version of it, sits that battle
  out in the spectator seats, as for any map they have not prepared; the line
  on the screen names the mod ("SITTING OUT: needs mod Coruscant: City.
  Joining next."), and they join the next battle by themselves.
- A player whose copy has the server's hash but whose prepared files differ is
  refused with the mod's name, version and authors.
- `ModContext::effective_session_mods` gives the manager what a server needs:
  its mods the player lacks (with the catalogue's entry and whether it pins
  the very archive the server declared), their size, the player's own mods off
  for the session (all of them where the server forbids client mods, else
  every one but the cosmetic ones), and the roots the session plays from.
