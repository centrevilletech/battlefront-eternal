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
| Replacement | Files laid out like the game's own `data/_lvl_pc`: `side/`, `fpm/`, `sound/`, `movies/`, `load/`, `shell/`, a map's own folder (`tat/tat2.lvl`), or a shared archive such as `common.lvl` or `ingame.lvl`, under a `_lvl_pc` folder, in a bare tree, or loose (a loose world of a stock planet, such as `spa_sky.lvl` or `tat2_prop.lvl`, goes to its planet's folder) |
| Companion add-on script | A folder holding `addme.script` with no game data of its own. The script stays with the mod. A replacement `shell.lvl` can supply the mission list. A script alone has no maps to prepare. |
| Shader Patch, or its effects presets | Its `shader patch.yml`, its `data/shaderpatch/` folder or `.spfx` presets, alone or with a mod: kept for the look they give (the renderer carries it); its programs are left out |

Names are matched without regard to case, as the games' own loader does.
Which game a mod is for comes first from its compiled scripts (the 2004
game's are Lua 4.0 chunks, the 2005 game's Lua 5.0), then from file names
only one game has (`ingame.lvl` and the first-person models the 2004 game
lacks for the 2005 game; the language
folders of `common/` and `shell/` for the 2004 game; the Shader Patch for
the 2005 game), then from its smallest game archives' compiled scripts when
its layout says neither, then from the archive's own name (a year first,
then `BF2`, `Battlefront II` and the like). When nothing says, the install
sheet asks the player which game it is for (`gameUnknown` in the
inspection; a catalogue mod's game is the catalogue's); until then it is
taken as the game that is prepared.

An archive may hold several folders laid out like `data/_lvl_pc` giving the
same files: a main set beside an optional, alternative or backup copy
(`Optional/`, `Backup/`, `Original/` and the like). One set is used, never a
mix: the main one (a `_lvl_pc` folder before a bare tree, then the shallowest,
then the one with the most files). A folder named as an optional or backup
set is left aside whenever a main one is there, and so is any folder giving
files a kept one already gives, unless both are numbered parts of one
package. The record's `dataRoots` name the folders used, preparation reads
only those, and the mod's notes name the others.

When a main add-on or replacement is present, folders marked with the
word `Optional` (such as `z-OPTIONAL FILES-`) are skipped before looking for
scripts, add-ons or replacements. This keeps a substitute add-on script or
an overlay for a particular map from changing the whole game. The install
sheet names the skipped choices. Files needed by an explicit options
manifest remain available. A standalone mod still works inside a folder
marked `Optional`.

An add-on's own sides, sounds and loading pictures belong to its own
missions and replace nothing. Battlefront Eternal draws its own menus.
For the 2005 game it reads `shell.lvl` for the mission list, including the
Unofficial v1.3 Patch era and mode tables. A replacement shell can expose
missions from the game's own `mission.lvl` without adding a map folder.
Preparation writes those missions to both the mod receipt and the
`missions.json` overlay after recording their setup. An add-on can supply
its own era and mode names through its mission list's `change` table.

### Refused, with the reason

- A mod that replaces the game's own program (`BattlefrontII.exe`,
  `Battlefront.exe`) or works by loading a library into it: any `.asi`; a
  library under a name the game loads in place of a system one (`d3d8`,
  `d3d9`, `d3d10`, `d3d11`, `dxgi`, `ddraw`, `dinput`, `dinput8`, `dsound`,
  `winmm`, `version`, `xinput1_3`, `msacm32`, `wininet`, `opengl32`, and the
  game's own `binkw32`, `eax`, `unicows`, `steam_api`, `galaxy`,
  `galaxypeer`, `mss32`) anywhere in the mod; or any library (`.dll`, `.so`,
  `.dylib`) in a folder where the game's program would be: the top of the
  mod (unless it holds a `GameData` folder, where the program is), a
  `GameData` folder, or the folder holding a `data/_lvl_pc` tree or an
  `addon` folder. The Shader Patch's own library, in the folder holding its
  `shader patch.yml`, is left out instead: it is never loaded.
- An installer program of a kind not read here (other Inno Setup packages, NSIS,
  InstallShield, WiX, a Windows Installer `.msi`), named when the program
  says what it is: the player is asked for the `.zip` or `.7z`, or to run the
  installer into an empty folder (not the game's) and add that folder; for an
  NSIS installer, to unpack it with 7-Zip into an empty folder. A damaged
  installer (a number that does not fit the file) is refused as damaged.
- An archive that fails the content-pack rules: a path that leaves the
  archive (`..`, an absolute path, a drive letter), a Windows device name, a
  link or special file, an encrypted entry, two paths that differ only in
  case, more than 100,000 files or more than 64 GB unpacked (a package's
  parts together, checked before anything is unpacked).
- A mod for a game the player has not prepared yet (prepare the game first).
- An archive or folder holding no file either game reads. When it holds
  another archive, the player is asked to unpack that first.

An Inno Setup program with numbered data files beside it (`Setup.exe` with
`Setup-1.bin`, `Setup-2.bin` and so on) is read by `package/inno_set.rs`, in an
archive, a folder or by itself. The program's own list must give every file one
place, in order, in runs packed with LZMA or LZMA2 across the data files. A file
that depends on a component, task, language or check, a path outside the game's
folder, a password, or another layout refuses the package. Only the program is
read to inspect it. At install the data files are taken out of the archive into
the staging folder, and each file written must match the package's SHA-1. The
memory rule below for 7z blocks applies to its window too.

The [inno-data reader](https://github.com/centrevilletech/inno-data) handles
legacy Inno packages with a single unconditional application tree. The
desktop checks the full file list, rejects alternative destinations, and
checks the extracted tree against the inventory in a private staging folder.
Cancelling during extraction removes partial output. A Dark Times II ZIP
uses `RisingSon.exe` alone. Its separate r129 installer is skipped with a
notice so it cannot overwrite the current patch.

Any other program file in a mod (a separate tool's own folder with its
program and libraries, a launcher, a batch file) is left out of the install,
and the player is told how many were left out.

## Installers are opened, never run

`installer.rs` reads a Windows program's headers as data (nothing in it is
run, under any system) to find the archive an installer carries:

- A Paquet Builder package: after the raw data of the program's last section
  come `PB`, the length of the 7z archive that follows (8 bytes, little
  endian), the length of the whole file less any signature, then the 7z
  archive and a small second 7z of the installer's own window files. Every
  number must fit the file and the 7z start header's CRC must hold, or the
  installer is refused as damaged.
- A 7-Zip self-extractor: a 7z signature with a valid start header within
  64 KiB after the program.
- A WinRAR self-extractor: a RAR signature within 64 KiB after the program;
  the RAR archive is read as any other (`rar.rs`, which looks up to 32 MiB
  into the file for it).
- A ZIP self-extractor: a ZIP local header within 64 KiB after the program
  and an end record ending the file. Its offsets may count from the program's
  start or from the archive's: when the directory is not where the end record
  says, it is taken to end where the end record starts, as Info-ZIP's reader
  does.
- An installer whose files come beside it: a program ending with its own
  tools' zip, an 8-byte length and `BF2RPAK1`. It holds no mod files; its
  parts are plain 7z archives in the same download (`.bin` files that end
  with a `BF2RBIN1` description: title, version and optional extras packed
  after the archive). A part is known by that description whether it comes
  beside its installer or alone.

An extra packed after a part is installed only when it is the Shader Patch
(a 7z holding `shader patch.yml` at its top): its settings file, any effects
preset beside it (`*.spfx`) and its `data/shaderpatch/` folder join the
part's files, for the renderer to carry the look they give. Its programs
(`d3d9.dll`, `d3dcompiler_47.dll`, its own installer and redistributables)
are never installed or loaded; the block holding them is skipped unread.
Files in `data/shaderpatch/` are never taken as replacements of the game's
own. Any other extra is not installed, with a note.

The archive is read through a window over the program file, so nothing is
copied. Its paths are the game folder's (`GameData`): `addon/...`,
`data/_lvl_pc/...`. The mod is named by the installer's own title (its
version resource's product name, or the part's description).

A download holding installers or part archives and no game files of its own
(a zip of several installers with a manual, say) is a package: each installer
or part is a layer, ordered by the part number in its name (`Part 2`,
`part_3`), else by name. A part may be a 7z, ZIP or RAR archive or any
installer read here; a ZIP is listed from the end of its bytes, a RAR (or a
WinRAR self-extractor) from a copy in the system's temporary folder, removed
right after. A RAR in several volumes inside a download is refused: the
player unpacks the download first. An installer inside an archive is first read without
writing it (its first 8 MB and last 16 MB, plus a 7z archive's header
wherever it lies and the 32 MB after the archive, where a part's extras are,
kept while the archive streams past), and at install it is copied out once
into the staging folder, unpacked and deleted.

Each layer unpacks into `mods/<id>/parts/<part>-<order>/`. `source/` is laid
out from the layers by hard links (copies on a drive without them): a later
layer's file replaces an earlier one and each folder and file keeps the
spelling it was first given, as running the installers in order on Windows
would leave the game folder. Shortcuts, a screen size setting or other
changes an installer makes outside its files are not copied; the mod's notes
say so.

7z archives unpack one block at a time on one thread (the multi-thread LZMA2
reader would hold whole chunks in memory), straight to disk. Before a block
is decoded, its memory need is worked out: for each LZMA or LZMA2 coder the
smaller of its dictionary and its block's unpacked size (the decoder's window
only grows as far as its output), plus a PPMd coder's model size. A need over
4 GB is refused, and the memory is reserved first so a machine that cannot
spare it gets a plain message instead of failing midway. A block whose files
are all left out (a separate tool's programs, often packed with the `BCJ2`
filter) is never decoded.

### Packages in several downloads

A catalogue entry may list `parts`, each with a name and the file names it
is published under (the installer, or a part archive's own name inside a
download), and optionally an `identify` block (below). The entry's own
`file_names` may name a download that holds several parts.

- A file found in Downloads installs as its entry's mod with every other
  download of it found beside it whose parts are known, the latest release to
  arrive first (a release arrives with the latest of its files, a download
  that says none on its own; a file arrives at the later of when it was made
  there and last written); a download whose parts are all given already is
  not opened, and one of another release than the chosen file's (when both
  say theirs) is passed over. Release numbers are never ordered: they follow
  no one format (the November 2026 parts say `231126`, day first).
- A part is known by its identities, not by a number: the part number its
  package gives it (its title, an installer's product name, or its name),
  its archive's name in the package, and, for an add-on its package does
  not number (a DLC), the catalogue part that knows it (a listed name, its
  title's words, a name pattern). The record keeps the catalogue's name for
  each part it knows (`listedAs`). A part two downloads both give (one
  identity in common) is taken from the one the player chose.
- Parts are laid out in package order: at the part number the package gives,
  else at the place of the catalogue part the part is listed as. A part the
  catalogue does not list installs too, and an add-on whose place a
  package's own part takes goes after it: a later package with a part 4 of
  its own keeps the DLC listed fourth as part 5, so the catalogue never needs
  renumbering. The catalogue's part names only word the note on parts still
  missing.
- A package's parts say their release (`Version` in a part's description).
  The record keeps each part's release and archive name, and as
  `package_version` the release the given parts say (the chosen download's
  first, else the one the kept parts say). When main parts disagree, the
  manager and server wait for matching parts before preparing the update.
  Optional add-ons can carry their own versions.
- Parts installed before stay unless a new part replaces them (an identity
  in common): their `parts/` folders are linked into the new install and the
  whole is laid out again, whatever order the parts arrived in. So a new
  release of the main package, given alone, keeps an installed DLC, and the
  record says so ("Kept from your installed copy: Umbara DLC.").
- The record keeps each part (number, order, file, kind, title, size,
  SHA-256, release, archive, catalogue name) and the entry's part names; the
  manager lists the parts still missing and the mod's notes name them. The
  mod prepares on its own once no part is missing, else when the player
  chooses PREPARE.

## Archive formats

| Format | Support |
| --- | --- |
| Folder | Read in place |
| ZIP | Stored, Deflate, Deflate64 and LZMA entries, ZIP64 |
| 7z | Read with `sevenz-rust2` (Apache-2.0, pure Rust): LZMA, LZMA2, Deflate, PPMd, BCJ and BCJ2 filters |
| Split 7z or ZIP | Pieces named `name.7z.001`, `name.7z.002`, ... (or `.zip.001`), read joined in order without writing them out (`volumes.rs`); every piece in one folder, and any piece can be added |
| RAR | RAR 1.5 to 4.x and RAR 5, solid archives and multi-part sets (every part in one folder; any part can be added), read with `rar-reader` (BSD-2-Clause, safe Rust, a port of libarchive's readers). A password-protected archive, and a link inside one, are refused in plain words |
| Installer | Paquet Builder packages and 7-Zip, WinRAR and ZIP self-extractors, alone or inside a ZIP, 7z or RAR (above) |
| Part archive | A plain 7z under any name inside a download, known by its contents |

## On disk

Under the user data folder (a server's data folder for `bfeserver`):

- `mods/<id>/source/`: the mod's files as its author published them, less any
  program file. For an installer package, the files are hard links into
  `mods/<id>/parts/<part>-<order>/` (one folder per installer or part), and
  `source/` is laid out again when a part is added: a file in it is never
  written in place.
- `mods/<id>/bfe-mod.json`: the record: id, name, version, authors, game,
  kinds, source and page addresses, the archive's SHA-256 and size, licence,
  description, the add-on folders and replacement roots found, the missions
  it adds, the files it replaces, detected or declared option groups
  (`options`) and the problems found.
- `mods/state.json`: which mods are on, in which order (a later mod wins a
  file two mods replace), non-default per-mod option choices (`options`), and
  "Classic only", for the default profile and per profile where one differs.
  It is not written while no mod is installed, so a profile at its defaults
  stays byte for byte as it was.

An install unpacks into a staging folder and moves it into place at the end:
a cancel or a failure leaves nothing behind and keeps an earlier install of
the same mod. An update (the same mod installed again) moves the earlier
install's prepared files into the new one, with what they hold (`missions`,
`preparedHash`, `preparedBytes`, `preparedGeneration`) and what they replace
and offer (`keptPrepared`: the earlier install's `replaces` and `options`),
marked `preparedStale`: the mod keeps playing as it did until its new files
are prepared, and is offered for preparing. Battles, options and conflicts
follow the kept files meanwhile, never the new install's description of
files that are not prepared yet, and installing an update clears the cached
battles of `mods/.overlay/`. A successful preparation replaces them and
clears the mark; a failed or cancelled one leaves them. Nothing is
carried when the new install is for the other game or has nothing to
prepare. Installing the same archive again reuses its folder; another
mod with the same name gets a numbered id.

Remove moves the mod to `mods/.removing-<id>-<16 lowercase hex digits>`
and clears its load order and options in every profile. If saving fails,
the manager moves the folder back. The client deletes the old files in the
background, so the same mod can be installed again straight away. Startup
and reopening Mods retry interrupted removals, as does the next `bfeserver
mods` command. They only clear profile entries if the original folder is still
absent, and skip links and junctions in `mods/`, which may be a link itself.
If another program holds a file open, close it and reopen Mods to retry.
Removing another mod in the client retries it too.

What two or more enabled mods both bring is listed as a conflict with the
load order that decides it; nothing is guessed: a file they replace (the
later mod's plays), an add-on folder of one name they carry, a map the
library lacks they both offer (the later mod's map plays whole) and a
mission they both offer on a map of the library. Missions of their own on a
map of the library are no conflict: each plays.

## Preparation beside the library

A 2005 add-on map is prepared by the same tools that prepare the game, into
`mods/<id>/prepared/<generation>/`; the prepared library is read and never
written. `tools/prepare.py --mod` (`tools/zero_mod2.py`) is given the mod's
add-on folders (`BFE_MOD_ADDONS`), the mod's folder to write
(`BFE_CONTENT_DIR`) and the prepared library (`BFE_BASE_CONTENT`), and:

1. runs each add-on's `addme` script as the game's shell does (the script
   recorder's `addon` command), with the mission lists of the shell in play
   (the game's own `shell.lvl`, or the mod's replacement) and after the mod's
   other add-ons before it by name. The files it looks for are found when the
   game or the mod has them. The add-on's missions are those its own
   `mission.lvl` holds and it declares with `AddDownloadableContent`: on a map
   it brings, on a map of the game's whose entry it gives an era or a mode, in
   place of one the game lists (its own version of that battle), or in no list
   at all, as one of a mode only a patched shell lists. The last takes its map,
   era and mode from its name. An add-on that declares none offers the entries
   it adds and what it adds to the game's entries. The map, era and mode names
   come from the game's mission list and the add-on's own text, as the game
   shows them;
2. leaves out, with the reason, a listed mission its `mission.lvl` does not
   hold. Battles that change what a map of the game's itself holds (its sky,
   its props) are played on a map split from it, which keeps its name and takes
   an id of the map, the era and the add-on, so two mods that extend the same
   map both keep their battles;
3. records each mission's setup from the add-on's `mission.lvl` (add-ons carry
   their own copies of the shared mode scripts) and runs the game's own map,
   effects and army steps for them. A mission's `dc:` files are the add-on's;
   an army it reads with `dc:` is the add-on's own even when one of the game's
   has the same name. Armies directly in SIDE, SIDES or Entity and in their
   subfolders keep separate names. A read without package names keeps the
   whole army even if another read or mission requests just one package.
   Preparation keeps explicit package requests for the game's armies too.
   When an add-on package and the rest of its archive define the same
   class, the explicitly requested package takes precedence. The receipt
   lists any team whose declared soldiers are all missing or unusable in
   the prepared armies. An empty primary team makes that mission unavailable.
   Installed Battlefront II add-ons prepared before mod receipt version 12
   suggest Prepare Again if soldiers are missing or a server reports
   different map content. Their existing battles
   remain available.
   A mission can check for files in its own add-on or name another add-on
   explicitly. Soldiers and heroes declared by the script can come from
   the archive root or a package the mission loaded under a different name.
   A declaration alone cannot load an extra package. When a recorded setup
   script uses random choices, preparation checks literal filenames from its
   loaded helpers against the installed files and class and package names
   against the armies it reads. It can include up to 32 other army archives
   alongside a recorded read. If several supply the same soldier, `sideReads`
   in the mission's map record associates filenames with prepared sides.
   Each variant keeps its own requested and declared classes, including
   soldiers in the root or in a package named after another soldier.
   The host and joining client follow the seeded script's `ReadDataFile` calls.
   An optional read can be absent, and several archives can take its place
   in read order if their selected packages supply distinct classes. Two
   competing definitions of one class give an error naming both armies.
   Local scenes use the host's admitted sides, and static previews use the
   recorded side. The fingerprint covers all prepared choices.
   This requires literal archive paths and an unambiguous recorded army to
   replace. The recorded script chain stays in its original order.
   A mission with an unusable army path is reported separately.
   An army of the game's that the library already holds
   with every class and package the mod's missions ask for is not prepared
   again. One that is stands in for the library's in every battle, so it is
   prepared with all the names the library asked for as well. An add-on
   with battles on the game's maps names its armies `<add-on>__<army>`, and takes a copy
   (`<add-on>__game_<army>`) of one of the game's it asks more classes of: the
   game's battles and another mod's on the same map read their own;
4. removes the files it wrote that the library holds byte for byte at the same
   place (the game's own voice-over streams, for example): a battle reads the
   mod's folder over the library, so the same bytes are read either way.
   A changed sound bank or stream keeps both its index and its data, even
   when only one changed. A typical add-on map comes to 50 to 100 MB.

Each step's products land in a working folder of its own and are moved into
the mod's folder when the step ends; `.prepare-mod.json` records the finished
steps, the missions and the problems found. The client runs the tools into
`<generation>.work` and renames it to `<generation>` once the run is complete,
so a stopped or failed run is taken up where it was by the next one, and only a
complete folder is ever played. What the client tells the tools (the replaced files, the
options) lies beside the work folder, never in it: a 2004 mod's work folder is
its content root, and every file there is listed as the mod's. A mod whose
finished files are damaged, or whose finished preparation never landed, is
prepared again from its kept files when the player opens MODS, once a start
(`ModContext::repairable`). A new generation of the tools prepares the mod
again. Progress is reported per step with the time left from the steps the run
has finished; a cancel stops the tools and every program they started.
Installing an add-on map prepares it straight away. A failed preparation
keeps the install and its reason. A preparation stopped by the player keeps
the install too. The manager turns a new mod on and keeps an updated mod's
previous setting. The server leaves a new mod off. **PREPARE** continues from
the finished steps. Stopping before the files move into place discards the
staged files and leaves any earlier install alone.

What an install or a preparation needs (`needs.rs`) is worked out from the
size of the mod's own files before anything is written: as much again for the
prepared files (a quarter when the mod replaces armies only), a third more for
temporary files, and 3 to 10 minutes for each GB. A mod prepared before uses
the size of its prepared files. Work already done reduces the estimate.
The temporary game tree is excluded because it can contain links to entire
archives. The confirm sheet, the Installed tab and `bfeserver mods` show the
estimate. For preparations estimated at 1 GB or more, the check applies
even when less than 1 GB remains. If that space is missing the message
says how much is needed.

Mod receipt 14 separates banks when Battlefront II mod maps use the same
name for different sound archives. The game's own prepared files do not
change, so this needs no new generation and the library is not prepared again.
Existing compatible mods keep playing. For older packs with several
missions or add-ons, the mod manager suggests **Prepare Again** if any units
have missing sounds. This rebuilds the pack from its source files.

Battlefront II generation 27 prepares every map again for lightning and
removes placements whose classes are missing. It also updates the shared
scope picture and refreshes armies missing track material names. The
desktop offers the same map update to enabled mods with maps.
Existing compatible preparations stay playable during the update. On a
dedicated server, prepare the game data first and then the affected mods.

Battlefront II generation 26 corrects how a mod's soldiers are prepared.
A class that names a weapon slot its parent filled replaces that weapon.
A melee weapon can play moves from a bank that another army of the same
battle carries, or from the stance its own is built on. First-person arms
can come from the mod's side file when it has no archive under `fpm/`.
The same update prepares Battlefront II ground maps again for collisions
along paths. It keeps the game's armies, space maps and sound. Battlefront
(2004) prepares its maps again at generation 21 for charged turret bolts.
Battlefront II mods with maps or armies prepared at generations 23 to 25
and older Battlefront (2004) map mods keep playing. The menu names enabled
mods with updates. Opening Mods prepares each eligible mod once, even if it
has both maps and armies. On a dedicated server, update the game data
first, then run `bfeserver mods prepare <id>` for each affected mod.

Battlefront II generation 24 corrects the weapon pictures on the battle
display. Nothing a map borrows changed, so mods prepared with generation 23
keep playing; their own weapon pictures are corrected when they are next
prepared.

Battlefront II generation 22 adds meshes requested by mission scripts,
flyer route groups and ordered skin requests. Upgrading from generation 21
rebuilds the six stock space maps and their mission effects. It keeps ground
maps, armies and enhanced audio. Prepare the game library first, then
prepare its mods again so they can use the new files.

Battlefront II generation 21 rebuilds the stock maps, armies, first-person
models, shared interface and mission effects. The migration keeps completed
audio enhancement, movie and reticle steps. Keep the original game available
during preparation and rebuild installed mods against the refreshed library.
A server and its players need matching gameplay data, including the selected
mission's navigation graph and changes to bot behavior.

A Battlefront II mod can keep a map description while borrowing the game's
vertex and index files. These files must come from the same preparation
generation, or from generations with the same layout. If an enabled mod was prepared for one with another layout, the client
names it at the main menu and plays Battlefront II in Classic mode. Opening
**Mods** prepares each such mod that is on, the smallest first and once a
start. A player who cancels can turn it off there instead, or choose
**Prepare Again** later. Once all enabled mods are compatible, the
saved load order and options take effect again. This leaves the Classic only
switch and Battlefront (2004) alone. A dedicated server with Battlefront II
in its rotation asks the operator to run `bfeserver mods prepare <id>`
before hosting. Joining a modded server still requires compatible files.

A 2004 add-on map is prepared the same way by `tools/zero_mod1.py` (the same
`prepare.py --mod`, with the 2004 game's profile and its prepared library as
`BFE_BASE_CONTENT`). The run sees the game and the mod's add-ons only: add-ons
the player installed in the game's folder are left out of it. It lists the maps
each `addme` script appends, leaves out with the reason one that has the name of
one of the game's own maps or has no usable world or mission script,
and runs the game's own catalog, army, map and effects steps for the rest. An
army its missions read with `dc:` is prepared from the add-on, and so is one
the library lacks; an army no team plays (an add-on's air traffic, its locals)
may come out without soldiers. The mod's folder then gets the library's menu
catalog (`common/shell/shell.json`) listing only the mod's maps, a flyover only
when its movie is listed, and the library's sound index with the mod's entries.

For either game, select a single map folder, its zip, or the folder holding
several maps. A map at the root of the import keeps the prepared name
`source` so clients and servers agree even under different install IDs.
A mission can still address the original AddOn folder by name. Only a
single root map uses this fallback. Its archives can be in
`Data/_LVL_PC` or directly in `_LVL_PC` beside `addme.script`.

The Mod Manager records missing optional armies, sound and effects in the
preparation notes. A failed add-on world leaves other maps available.
Preparation retries omitted maps on resume. A tool crash fails the run.
Before it finishes, every prepared file must still be as its last writer left
it, and the error names the first that is not. Maps that share a sound can
spell its name in different letter case. Preparation counts those spellings
as one file only if they refer to the same directory entry on disk.
A step whose files could only be put in place in part ends the run, and the
next one starts the folder again.

Maps are prepared side by side, so a sound bank's folder name stands for the
sound archives it was made from (`bank_name` in `tools/zero_mod_sound.py`). A
mission that opens what the library's bank of that name was made from uses that
name. Any other set of archives gets a folder of its own, `<sub-level>_<digest>`,
which `audio/index.json` gives for each mission. Maps that open the same archives
share it and write the same bytes, and maps that bring different sounds under one
name each keep theirs. The bank's `sound.json` holds its sound objects and samples
only. What one mission adds (its class sounds, streams, music, map sounds) is in
`<mission>.json` beside it, so a bank the mod did not change is left to the
library, or to an earlier mod that replaced it. Streams are found by the name the
mission's script gives: when several steps write one, it is the one of the step
with the greatest key.
For a 2004 battle, preparation checks both primary teams against the
soldiers in the finished armies. Missing choices are omitted. If a declared
roster has no usable soldiers, the notes name the battle, team and army
files. Missing vehicles leave other choices on the same spawn pad intact.

A 2004 mod written for a patched game can ask for more than a battle holds.
The server and the client apply the same limits regardless of available memory.

- A mission's unit counts are kept as authored. The roster holds at most 200
  soldiers a team and a battle then fields up to 32 of them, so the AI's
  tables are sized for 200 a team where a mod asks for more. When all teams
  together request at least 3,200 soldiers after battle-size scaling, teams
  over 200 get spare bodies sized for 64 soldiers per primary team or 200
  per local team. This also reduces memory use on machines that could
  already load the battle.
- Mines and pickups share 256 places. When a mission's two pools ask for more
  in all, each keeps at most 128.
- A class that no army of the battle holds leaves the roster of team 1 or 2,
  and the next one takes its place. Locals keep theirs as authored.

The preparation notes list the missions with larger pools, left out classes or
spawn paths without points. Preparation runs fewer maps at once when a mod
replaces large armies, since every map's step reads them.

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
in the mod's problems list without failing the rest of the mod. The mods screen
lists such entries as notes: only a failed preparation, or parts of a package
still to add or from different releases, mark a mod PROBLEM (`is_failure`).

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
- Battlefront II soldiers share the numbered parts of the human animation
  bank. A specialist bank in the same archive applies only to classes that
  request it through their definition, package or weapon.
- Their classes are written in lower case, as the engine names a mission's
  classes (the game matches them without regard to case).
- A vehicle the add-on's map places whose model no archive the missions read
  holds is left out: the game creates no object of a class it has not loaded.
- A soldier a mission asks an archive for that the archive does not hold is
  not taken from it, and a soldier naming an animation bank nothing loaded
  holds keeps its usual animations.
- A command post naming a capture region the map never places cannot be
  captured.
- A vehicle pad whose `SpawnCount` is zero stays empty.
- A surface whose texture no archive the missions read holds (Ancient Research
  Facility borrows two of the game's Kamino and Hoth textures without loading
  those worlds) is drawn untextured by the game; the run gives it a plain white
  texture (`bfe_untextured`), which draws the same, since the renderer's surface
  shaders are those the game's own maps need. On an unchanged library world,
  the same bare surface keeps its original material. The importer also
  preserves generated image names when the PNG matches, even if the new
  mission reads fewer side archives. This keeps a change in the texture
  count from displacing another mod's version of Hoth.
- An added mission that shares a library world keeps that world's flight
  limits, named layers, script-controlled objects and asteroid models.
  Preparation assigns a separate map ID if the mission changes the sky,
  loads another world or an add-on's shared core archive, expands the
  flight area, adds an asteroid model or takes control of another static
  prop. Each copy retains the original layer names, so the mission can
  select its layers without changing the other battles on that map.
- A soldier model rooted at another dummy than DummyRoot (an older export's
  GroundDummy, in the place the game's soldier skeletons keep DummyRoot) has
  that root named DummyRoot, so it is built and animated as the game's own.

### A mod's Shader Patch look

A 2005 mod whose files hold `shader patch.yml` (the settings of the Shader
Patch, a replacement renderer for the 2005 game) or a preset alone (an `.spfx`
effects config) is prepared even when it has no add-on and no replacement.
The desktop app looks for them anywhere in the mod's folder, six folders deep
(a mod wrapped in its own folder, a `GameData` tree): the settings file nearest
the top, else the effects config nearest the top, which is then read with the
patch's own default settings. It hands that file and the mod's name to the run
(`BFE_MOD_SHADER_PATCH`, `BFE_MOD_NAME`), and the run's "Post effects" step
(`tools/zero_post_effects.py`) reads it and the effects config it names (an
`.spfx` file beside it) and writes `common/post-effects.json`: the mod's name,
whether the game's bloom and soft focus stay, the bloom's mode, threshold and
level scales, the colour grading baked into a 32 x 32 x 32 table as the patch
bakes it, the exposure, the vignette and the sharpening. Only these settings
files are read; no program or library of the patch is loaded or run. A
settings file that turns the patch off, or names no effects config, writes
nothing.

Such a mod carries the player choice `shader-patch-look` (on by default); its
"off" choice leaves `common/post-effects.json` out of the composed root
(`omitPrepared`). The composed root's look is the last layer's own, so with two
mods that each have one the later in load order draws; when a mod's own root is
the battle's and its look is off, the composed root drops that root's file too
unless another layer brought one. A mod that is a look and nothing else (no
replacement, add-on or mission) is cosmetic: online it is overlaid as the
player's own look on any server, and `common/post-effects.json` is one of the
paths a cosmetic layer may bring. The file is read by drawing alone, never by
a battle's play or its content fingerprint.

A 2005 battle whose content root holds that file draws it (bfe-client `look.rs`,
bfe-render `post_chain.rs` `look_steps`, `shaders/post-hud/look-*.frag`): the
look's bloom (the scene's first level at half its size, four smaller ones, then
back up through four, each adding the one below it), the combine (soft focus
and speed blur where they are on, the bloom, the exposure and the grading
table), then the sharpening, the vignette and a dither, before the chain's own
anti-aliasing and present. Under the temporal upscaler the combine is what it
resolves, and the last pass reads its history in place of the upscaler's own
sharpening (which it draws when the look has none). Without the file the post
chain plans exactly what it did before. The bloom levels halve the window, as
the patch sizes them at the window's size: a scene drawn larger (a render
scale above 1) or smaller is read by the first level as one of the window's
size, so the glow is as wide on screen at every render scale; at scale 1 the
first level reads the scene's own texels.

The 2005 game's Light Bloom steps aside exactly where the patch leaves it out:
while a look draws whose settings do (`gameBloom` false; bfe-client `scene.rs`
`ModPost`), in Classic and Enhanced alike. Every other battle, a mod's world
included, keeps the Light Bloom setting as the 2005 game draws it, since a mod
made without the patch was made under that bloom. A world made for the patch
draws white blobs under it with the look switched off, as it does in the 2005
game without the patch: that bloom passes every texel over its threshold whole
and widens it five times, each pass adding more than it spreads (about 3.7
times in all at a total weight of 1.2), where the look's bloom is blended.

On wgpu, `look/occlusion.rs` reads a prepared `ssao` object and
`graphics/world/occlusion.wgsl` estimates contact shadows at half the
scene width and height per eye. The radius is in map units. Quality sets
the sample count. Shadow multiplier, power, detail, sharpness and blur
passes control shading and depth-aware filtering. With `global` off,
the shader estimates the ambient share from the surface normal, sunlight
and ambient colours. This is an approximation of the preset. The effect
runs on opaque near geometry before transparency and grading. Low and High
override the sample and blur counts, retaining the preset's lighting values.
Map Default respects a missing or disabled preset. OpenGL skips this pass.

Neither renderer applies film grain, depth of field, linear lighting
(`HDR Rendering`), bloom dirt textures or per-map effects configs
(no released map is known to carry one). The bloom levels are
half-float where the patch keeps them in an 11/11/10-bit float format, and the
dither is a fixed pattern where the patch's moves every frame.

## Playing a mod's missions

A finished prepared folder is a complete content root in the library's own
shape (`prepared/<generation>/swbf2/.content` for the 2005 game, the folder
itself for the 2004 game). Preparation keeps the mod's own sound banks and
looks up each mission by script and then by map in `audio/index.json`.
It links the selected banks, their streams and the other library files the
missions need. Shared Enhanced audio is linked only for compatible banks,
excluding replaced streams. Where hard links fail, required files are copied
and the library's optional Enhanced files stay in the library.
A 2005 root carries its own `missions.json` listing the mod's missions, a 2004
root its own menu catalog listing the mod's maps.

- Instant Action lists the maps of every enabled, prepared mod with the game's
  own, each under its mod's name with its authors, its missions playable as the
  mod's record says. The game's own list is unchanged. A map the library lacks
  that two mods offer is listed as the later one's alone (its eras, modes and
  missions), as it is played.
- A mission's receipt row lists in `missing` what it uses of BF2 Game Extension
  (`extension_features` of its recording, [docs/scripts.md](scripts.md)). The
  record keeps it with the mission and the map box shows it with the mod's name.
  The prepared files do not hold it, so it changes no fingerprint. A mission of
  the game whose script a mod replaces has no row of its own: its features are
  in the mod's notes only.
- A battle is played from the library with every enabled, prepared mod that
  changes it laid over it in the player's load order (`battle_content_root`;
  the order of `mods/state.json`, a later mod winning a file two mods both
  write): each mod that replaces game files or has options, and the mods with
  missions on the battle's map. On a map of the library each of those lays
  its own files of the map over the library's and brings its missions. A mod
  that makes the map over (its `map.json` differs from the library's in the
  world, any key but the missions, world layers, classes and textures, or a
  file of the map's own folder is not the library's) plays its world: its
  `map.json` and its lists of classes, vehicles and HUD pictures as they are,
  with its keys, entries and order and nothing of the library's it left out.
  The last such mod in load order has the map whole, as the game takes a
  map's world whole from the last mod that replaced it, and no earlier one's
  files of the map are laid. Each mod adding missions there, before or after
  it, adds over that world (or the library's) what of its `map.json` and
  lists differs from the library's, entry by entry: its missions, world
  layers, classes and textures. An added vehicle class also brings any of
  its own models missing from the active world, including collision and
  attachment models. A world file a mod brings as the library has
  it is passed over, so the world that plays stays; and
  a bank's sound settings a mod made for its own missions there
  (`audio/<bank>/sound.json` without a `bank.bin`) add what they name to the
  bank's, whose sound stays the library's or an earlier mod's.
  A mod can also remake a map of the game for its own missions alone: their
  scripts read the add-on's world file (`dc:`), and in the original game
  every other mission keeps reading the game's. Its `map.json` then lists
  only missions the mod offers. That world plays in those missions and in no
  other (`settle_worlds`): the game's missions and other mods' play on the
  game's map, or on the world of a mod that replaces the game's own world
  file, whose `map.json` lists the game's missions. Of two mods that offer
  one mission the later has it, with its world. The host and a joining player
  both choose by the mission in the battle's query. The map box of Instant
  Action and Host Server says when a map has two versions. A map the
  library lacks is played whole by the last mod that offers it, and no
  other mod's files of that map are read. That mod alone, with neither
  replacements nor options, plays from its own root, which holds the same.
  An online battle does the same with the server's mods in the server's order
  (`session_battle_root`).
- The composed root is cached under `mods/.overlay/`: hard links to the
  library's files for the battle's map, then each mod in order. A mod
  prepared as a root of its own names its own files in its receipt
  (`overlayFiles`), so the library's files linked into its root never undo an
  earlier mod. A folder without that list is read whole: all of it is the
  mod's (a file it holds as the library has it puts back what an earlier mod
  changed), but for a root of its own (it holds the library's preparation
  receipt), where the files the library has byte for byte are left out.
  Shared manifests (`audio/index.json`,
  `common/hud/presentation.json`, `common/shell/load2.json`,
  `common/common.json`, `common/shell/shell.json`,
  `firstperson/manifest.json`, `missions.json`) are merged entry by entry with
  what of each mod's differs from the library's. A side's `units.json` merges
  its list of pictures name by name, so a model one mod brings finds its
  pictures over another mod's side, and takes its units, skeleton and other
  parts whole from the last mod whose own differ from the library's (a skin
  pack that leaves the units as the library has them keeps an earlier mod's
  units). A shared manifest that is no JSON object is taken whole, as any
  other file, and the battle still plays. A folder's lists of
  compressed twins (`ktx2.json`) merge the same way, the library's first, and
  keep an entry only where its PNG and its twin come from the same list of
  files (a mod's own, or an option's extra overlay of them) or both from the
  library: each texture shows the picture of the last mod that changed it,
  never another's twin of it. A list whose `files` is no object is left out,
  and an entry naming no twin, or a name that is no file of the folder, is
  dropped: that texture loads from its PNG.
- The first-person animations are composed bank by bank, each bank from the
  last mod whose version of it differs from the library's, written with its
  samples into one new `anims.bin` of at most 512 MB. A mod's bank with a clip
  reaching past its samples is left out, and a bank that would pass the limit
  plays the library's (none when that does not fit either): the other banks
  and mods still play. When two mods have text tables of their
  own for one language, they are merged word by word into
  `common/hud/core/mods/<language>.json`, a later mod's words over an
  earlier's.
- Enhanced sound is put together item by item. Each sample of a bank comes
  from the last mod that has the bank's sound (its `sound.json` or
  `bank.bin`; a mission's sound settings beside them leave the samples as
  they were). If that mod has no Enhanced version, its original sample plays. Each stream comes from
  the last mod that has that stream, the same way. What no mod replaced keeps
  the library's, and a mod's Enhanced version made with the library's sound
  never brings back a sample or stream another mod replaced. A stream's file is
  looked for in the bank's folder and then in the shared `audio/enhanced/streams/`,
  in the mod first and then in the library. The files are
  hard links only: a bank whose files cannot be linked plays its Classic
  sound. The base library is never modified.
- Opening Mods checks the installed files in the background. The list,
  conflicts and initial repair choices use the same check. After a change
  the menus stay open while a worker refreshes the map list. Each new
  battle lookup checks the preparation receipt again, even on a cache hit.
  When a player joins, a mod already checked for the server's list skips
  the second check for local cosmetics. During a rotation or play check,
  missions share one successful receipt check per unchanged mod record.
  The next check starts fresh.
  File lengths come from individual metadata checks. A Windows directory
  listing can have an old length after a write through a hard link.
  Instant Action and Host wait for the updated list before offering maps.
  Opening Host during the wait leaves the saved rotation alone until the list
  arrives. A late startup read alone does not prune saved playlists. Scripted
  starts, benchmarks and command-line replays wait for the full list.
  Returning from Mods without changing anything skips that refresh.
  A server join keeps its request and password while an active reader
  finishes. Even a failed local refresh allows the join to proceed because
  the server selects the map. Back cancels a queued join.
- The root composed for the menus (no map) holds what the menus read: every
  file but the worlds of the mods' maps (their JSON manifests stay, the lists of
  compressed twins do not) and, for the 2005 game, the sound samples under
  `audio/`. With a mod of many maps that is a small part of its files.
  Menu copies have a separate cache key and record the sizes and modification
  times of the main menu and mission catalogs to detect a missing or truncated
  copy. The mods folder can be a link, but its cache must be a real folder.
- The client never checks or composes on the drawing thread for its menus. At
  start the loader waits up to three seconds for that work, then the menus open
  with the library alone and take the mods' maps and texts when it is done (and,
  where a 2004 mod changes the menus' own look, load once more at the main menu).
  Opening Mods or joining a server stops the work at its next file and it starts
  again afterwards; CLASSIC ONLY on the waiting screens stops it for good. In one
  such read each mod's prepared files are checked once
  (`bfe_content::mods_overlay::watched`). What earlier starts left unfinished in
  `mods/.overlay/` is cleared after the menus have their list.
- Mods shows its list from the records and lets mods be turned on, off and
  reordered while their files are still checked. Installing, preparing and
  removing wait for the check.
- `mods/.overlay/` keeps the eight roots used last (a root used again counts
  as just used). A battle holds the root it is played from, from the moment
  it is composed until the battle ends (`hold_overlay`, an advisory shared
  lock on the root's `.overlay-hold`, which names the composition the ready
  marker names, so a lock on a root that has since been replaced holds
  nothing; other processes honour it too): neither the trim nor the prune
  after a mod is prepared or removed takes it away, and the shell holds the
  roots it reads its menus from the same way. A root is built in a work
  folder of its own (`.work-<map>-<process>-<n>`, locked while it is built)
  and published by renaming it onto its name. Windows renames no folder with
  a file open in it, so its builder holds it once it is in place; from before
  the rename until then a locked `.publishing-<process>-<n>` file beside it
  keeps the trim and the prune off it. When another process published
  the same composition first, theirs is kept; a root of another composition
  that no battle holds is set aside and removed; one that a battle holds is
  left as it is and the new composition is published beside it
  (`<map>-<process>-<n>`) until the battle ends. The trim and the prune leave
  a work folder or a folder being removed alone while it is locked or less
  than a minute old. Roots composed only to be measured (what
  a mod or a server's mods do to the play of each battle) are composed apart,
  in `mods/.overlay-measure/<process>-<n>/` (`MeasureOverlays`), one map at a
  time, and removed when the measure ends, so measuring never evicts a
  battle's root.
- With no mod installed, every mod off or "Classic only" on, nothing in
  `mods/.overlay/` is read and the unmodded library is returned directly.
- Every composed root and every mod's own root carries `.mod-changes.json`,
  the record of what the enabled mods changed, which Enhanced reads to step
  aside (below). The library has none.

### Mission setup in multiplayer

The server keeps a custom era in its rotation query even if it shares a
starting side with another era. Some add-ons use `ScriptCB_InMultiplayer`
to skip a local helper. When the network load omits chunks, the engine
replays the prepared chunks in a separate local VM. The local trace must
match the entire recorded chain. The network trace must start at the same
entry and preserve the order of the chunks it uses. Additional or reordered
network chunks fail admission.

Conquest budgets both the placed objects and the largest network update
before assigning roster slots. A common ceiling applies to the two main
armies. Smaller teams keep their authored counts. Admission checks the
constructed world again. Changing the bot preference does not change
this limit.

### Testing an installed mod in battle

Use a dedicated test profile. Install, prepare and enable the mod and its
dependencies in that profile. Check the preparation report for skipped
missions, missing assets and any options that require a separate selection.
Pick a playable ground mission. For the online check, choose one advertised
for multiplayer. An add-on can supply a different era or script for that mode.

Run the following from the repository root with the paths and identifiers for
your profile. This example uses the Unofficial 1.3 Patch on Mos Eisley.

```sh
export BFE_CONTENT_DIR="/path/to/prepared-library"
export BFE_USER_DATA_DIR="/path/to/test-profile"
export BFE_MODS_IDS="swbf2-unofficial-v13-patch"
export BFE_MODS_ENTRY="swbf2/tat2:gcw:con"
cargo test --manifest-path rust/Cargo.toml --locked -p bfe-client --test client_suite -- mods_singleplayer:: --ignored --nocapture
cargo test --manifest-path rust/Cargo.toml --locked -p bfe-client --lib a_modded_mission_is_joined_and_played -- --ignored --nocapture
```

The library path contains the 2004 content at its root and the 2005 content
under `swbf2/.content`. The profile contains `mods/state.json`. For stacked
mods, list the IDs in load order, separated by commas. A 2004 mission uses a
side instead of an era, for example `swbf1/nab2:rep:conquest`.

Both tests reject a fallback to the unmodified library. The local check spawns
a player, advances the simulation and measures movement. The online check
starts a dedicated server on loopback, verifies the advertised mods and
mission, then checks that the server acknowledges input and moves the player.
These are headless checks. Verify rendering, audio and performance over a
real network separately.

## Enhanced with a mod on

The rule: where an enabled mod replaces something an Enhanced look replaces or
tunes, Enhanced steps aside and the mod's own plays. Enhanced processing (how
the frame and the sound are made from whatever content the battle has) keeps
working on the mod's content. Classic is not changed by any of this. With every
mod off, or "Classic only" on, there is no record, so every Enhanced look is
exactly as it is without mods.

### The record of what the mods changed

`.mod-changes.json` (`rust/content/src/mods_changes.rs`) is written at the
family root of each composed root and each mod's own root. Paths and names are
lower case, relative to the family root:

- `files`: every file the mods wrote over the library. Sound is left out: it
  has its own rule (above, and the Enhanced sound below).
- `keys`: for a JSON file, the top-level keys it changed, and the second-level
  ones (`maps/<map>/map.json`: `sky`, `water`, `weather` with `precipitation`,
  `lighting`; an effects file: its effects and textures by name).
- `classes`: per `<section>/<class>` (`ordc/...`, `wpnc/...`, `entc/...`,
  `expc/...`), the names of the properties the mod changed, compared property
  by property with every version of the class the library has (in the same
  file, or in any army or map that has it), and passed down to each class made
  from it (`base`, and theirs, in any army's or map's file as the library or
  the mods have it). A class the library does not have is `*`: everything
  about it is the mod's.

A composed root's record is measured once against the library, over every
file the mods wrote into it, so a file a mod's root carries as the library
has it is no change.

The client checks the class properties, pictures and effect definitions each
look uses. In 2005 battles it checks the selected mission's effects file and
the picture that won the side, common, map and effects lookup. A new mission
owns only its own entries. An unreadable comparison stays local to its file.
A changed image also counts for the effects that draw it, including nested
emitters. Bolts use the shared `lightglow` and blades use the selected
`lightsabreglow` alongside their own pictures.

Stock 2004 Classic bolt cores and textured 2005 blades use the picture's
alpha to keep their colours over bright ground. Changed pictures, flat
colours and pictures with uniform alpha keep additive blending. For 2004
bolts the client also checks the enclosing unit, vehicle or map turret.
If separating cores from other uses of a picture would exceed the 64
ordnance handles, that battle keeps one additive handle per picture.

A battle writes one line to its log for each look it left to the mod
("Enhanced leaves the mod's own ...").

### Every Enhanced feature

Kinds: a **replacement** draws something of its own in place of the game's; a
**tuned value** changes a number the game's own look uses; **processing** makes
the frame or the sound better from whatever content the battle has.

| Enhanced feature (setting) | Kind | What it touches | With a mod on |
|---|---|---|---|
| Bolts and beams, sniper rail (`boltEffects`, `sniperEffects`) | replacement | the glow, core and light drawn for each bolt or beam class | a class whose `LaserTexture`, `LaserGlowColor`, `LightColor`, `LaserWidth`, `LaserLength`, `GlowLength`, `BlurLength`, `FadeOutTime`, `LightRadius` or `base` the mod changed, or whose bolt picture it changed, draws as the game does |
| 2005 rockets, missiles, torpedoes and bombs (`rocketEffects`) | replacement | the extra trail and blast made from the class's own effects | left out for a class whose `TrailEffect` or `Effect` the mod changed, or whose named effect it changed |
| Explosion size for hulls and vehicles (`destructionEffects`) | tuned value | the flash and shake sized from the class's damage reach | left out for an explosion class whose `Effect` the mod changed, or whose effect it changed |
| Droid deaths (`destructionEffects`) | replacement | the pieces thrown from the droid's own model | a droid class whose `ExplosionName`, `NumChunks`, chunk properties or `base` the mod changed, or whose explosion it changed, dies as the mod has it |
| 2005 craft exhaust (`exhaustEffects`) | replacement | the thrust glow and contrails | a craft class whose thrust or contrail properties or effects the mod changed keeps the mod's |
| Jetpacks (`jetpackEffects`) | replacement | the flame volume | a class whose `JetEffect` or `base` the mod changed, or whose jet effect it changed, keeps the mod's |
| Droideka shields (`droidekaEffects`) | replacement | the shell and aura | a shield weapon whose `ShieldEffect` or `base`, the effect or its picture the mod changed keeps the mod's |
| Arc casters (`arcCasterEffects`) | replacement | the arcs | an arc effect the mod changed, or whose picture it changed, keeps the mod's |
| Lightsabres (`saberEffects`) | tuned value | the glow tint and the trail's length | a blade whose `LightSaberTexture`, `LightSaberTrailColor`, `LightSaberLength`, `LightSaberWidth` or `base`, or whose picture, the mod changed keeps the game's glow and trail |
| Rain (`rainEffects`) | replacement | the rain sheets | a map whose `weather` precipitation the mod changed has the mod's rain |
| Ocean and shore (`oceanEffects`) | replacement | the sea surface and shore foam | a map whose `water` the mod changed draws the game's sea and shore (water quality still applies) |
| Storm sky over a stormy sea | replacement | the sky of a sea map with rain | a map whose `sky` the mod changed keeps the mod's sky |
| Sky seam join (`oceanEffects`) | tuned value | a seamed sky dome's picture, mirrored where it wraps | a map whose `sky` the mod changed keeps its dome's own seams |
| Sun disc aim (`oceanEffects`) | tuned value | the sun's disc, set where the outdoor light comes from | a map whose sun the mod changed (its entry in `common/sky/suns.json`) keeps the disc where its flare settings put it |
| 2004 sky flyers (`oceanEffects`) | tuned value | the Enhanced flights of the craft in the sky | a map whose sky folder (`maps/<map>/sky/`) the mod changed keeps the game's flights |
| Terrain shade (`terrainDetail`) | tuned value | far ground layers softened into their own colour 60 to 220 m out, and slope light on ground baked flat | a map whose painted ground (`maps/<map>/terrain_weights.bin` or a numbered `terrain_weights_<n>.bin`) the mod changed keeps its layers sharp and its baked light |
| Steam vents and fountains (`environmentEffects`) | replacement | the steam volumes and fountains | an effect the mod changed plays as the mod has it |
| 2005 reticles (`reticleEffects`) | replacement | outlines traced from the library's reticle pictures | a picture the mod changed is drawn as the mod has it |
| Bloom (`bloom`, 2005 Light Bloom) | post effect | the glow around bright parts of the frame | steps aside when the battle's mod brings its own bloom (the one switch: `Scene::set_mod_post`) |
| Enhanced sound (`audioQuality`) | processing, measured first | the sample rate and band of each sample and stream | the mod's sound plays as supplied unless the player opts into upscaling during preparation (below) |
| 2004 reticles (`reticleEffects`) | processing | outlines traced from the pictures the battle's HUD loaded | traced from the mod's pictures when it replaces them |
| Tree detail (`treeDetail`) | processing | canopies made from the map's own trees | made from the mod's trees |
| Texture compression (`textureCompression`) | processing | compressed copies of the pictures | a picture the mod replaced never uses the library's copy |
| Water quality, far terrain, bump mapping, lamp lighting, shadows, antialiasing, render scale and upscaler, soft particles, vehicle motion blur, on-foot camera (2004), death camera, spawn count motion | processing | how the frame is drawn | kept |
| Enhanced spatial sound, room acoustics, dynamics | processing | how the sound is mixed | kept |
| Droideka dust tint | tuned value | the dust colour under a droideka, per planet | kept: the game has no dust colour of its own for a mod to set |

Colour grading and vignette follow the active look. Soft focus uses the
map's own effects file. The wgpu ambient occlusion control can override
the active look as described above.

### Enhanced sound of a mod's sound

The desktop option `enhanceModAudio` defaults to off. Change it before
installing or preparing a Battlefront II mod again. The option requires a
library with Enhanced sound. A resumed preparation discards stale enhancements
when disabled. If the optional encoder fails, the receipt records a warning
and the mod keeps its original sound.

The preparation step `sound:enhanced` (`tools/zero_mod_sound.py`) makes the
Enhanced version of a mod's own sound as the library's sound has one: for each
bank whose sound the mod changed, and each library bank that plays a stream the
mod replaced, it runs the library's Enhanced chain (`tools/enhance_audio.py`)
on the mod's items. An item whose bytes the library has is not made again: its
record and file come from the library. Each of the mod's own items is measured
first (the band edge is where its level stays 60 dB below its loudest point
between 100 Hz and 4 kHz):

- at 40 kHz or more, with content up to 17.55 kHz (nine tenths of the chain's
  19.5 kHz): already as good as the chain would make it, so it has no Enhanced
  file and plays as made;
- at 40 kHz or more with a narrower band (from 7 kHz up): extended from its
  own band;
- under 40 kHz: the chain as for the game's own sound.

Only `audio/enhanced/<bank>/` is kept, and once for all the banks, in
`audio/enhanced/streams/`, the streams the library does not play the same, less
the files the library has byte for byte. A bank only the mod has plays the
library's shared streams like any other. A mod prepared before this step has no Enhanced sound of its own until
it is prepared again.

### Configurable mod options

Mods for either game may ship an optional `bfe-mod-options.json` manifest in
`source/` (at the top or inside a wrapped mod folder). For 2005 mods only,
`rust/bfe-desktop/src/mods/options.rs` also detects standard option layouts
automatically: sound-bank and voice-over toggles when the mod ships its own
backup pairs (`sound/common_og.bnk`, `sound/{gal,global,myg}_ogvo.lvl`, or
`*_remvo.lvl`), a companion configurator alongside those archives, or the
full sound pack (`common.bnk` and `gal`, `global`, `hot`, `myg`, `pol` and
`tat` level files), alternate HUD aspect archives (`hud_16x09.lvl`, `hud_16x10.lvl`,
`hud_04x03.lvl`), Shader Patch preset data (`shader patch.yml`, `*.spfx` or
`shaderpatch/` anywhere in the mod's tree), toggleable `user_script_9.lvl`,
skin flags discovered statically from `side/skinchanger/*.txt` marker files and
`ScriptCB_IsFileExist` / `SetClassProperty` branches inside `user_script_9.lvl`
(unknown flags default to `server-choice` unless their branch modifies only
visual properties), and battle settings whose tags and defaults are read
directly from `load_save` inside `scripts/interface_controller.lvl` or
`scripts/ingame_controller.lvl`. Saved choices for groups or values that a
newer release removes are ignored cleanly. Idle backup files (`common_*.bnk`,
`*_ogvo.lvl`, `*_remvo.lvl`, `*-disable.lvl`) are kept out of the default
replacement map so they never overwrite active mod files during preparation.

During `prepare.py --mod`, `tools/zero_mod_options.py` prepares non-default HUD
and audio combinations into `prepared/<generation>/<family>/.options/` and
writes `.prepare-mod-options.json` with exact `preparedOverlay`,
`omitPrepared`, `restoreStockBanks` and `conditionalOverlays` deltas.
**Battle voice-over** keeps the saved key `clone-voice-over`. Its voice
streams change independently of music and map ambience. Reverting an item
exposes the previous active layer or the library. Enhanced samples follow
the chosen bank and Enhanced streams follow their own Classic pair. The
prepared `librarySegments` list identifies unchanged recordings by comparing
the encoded bytes, channel layout, frames and rate. Only those lines in a
replaced stream can reuse library translations or omitted Enhanced files.

In `compose_root_held` (`rust/content/src/mods_overlay.rs`), each layer resolves its
active options into the overlay cache key (with a digest of what they do, as
the record defines them, the prepared folder played and the layer's Enhanced
sound as it is now, none of which its prepared hash covers), omits reverted
prepared files, restores reverted sound banks, layers any matching
`preparedOverlay` or `conditionalOverlays`
(whose sound banks and streams count as the layer's own when each bank's
Enhanced sound is picked), writes active script flag files and emits
`mod-options.json` at the composed family root: each mod's choices under
`mods` (a mod with class rules is listed with or without options, and one composed as the
server's carries `serverScope`) and the mods' load order under `order` (a reader taking one value from
several mods takes the last, `composed_options`). A flag file is there when
any mod's choice puts it there; a choice that clears one clears only what its
own mod, or the library, put there. Each option group carries a
scope (`player-choice` or `server-choice`): in online sessions
(`session_battle_root`), `player-choice` options keep the player's own choice
while `server-choice` options stay at the server's default so gameplay
fingerprints and simulation admission digests never diverge.

### What a mod's user scripts set on classes

A mod's `user_script_N.lvl` runs in every mission the game plays and sets class properties by
the flag files its options place (`side/skinchanger/*.txt`): the soldier skins, legions by map,
hero costumes and craft models of a skin changer. Preparation never runs the mod's code: the
`skins` step of `tools/zero_mod2.py` (`tools/zero_mod_skins.py`) has the script recorder
(`bfe-script-tool userscripts`, `rust/bfe-script/src/recorder/user_scripts.rs`) replay each
mission with those scripts where the game's patched interface runs them, once for the default
flag files, once for each other choice, once for each set of choices of groups that change the
same classes, and once with the mission alone (its own settings are not the scripts'). The step
writes `skins/<mod id>/rules.json` (per mission script: what the defaults set and what each
choice changes) and, in `actors/` and `textures/` beside it, every body and picture a look
names. The writer resolves each replay in its own archive order, including the named packages
and add-on sides it reads. Look rules use the side and class together. An optional fifth
field identifies the exact body or sheet, so two choices can use different assets with the
same authored name. A successful combination that restores the defaults keeps an empty
set. The client and server then skip the individual changes for that combination.

The replays run in batches of a bounded count, a few recorder processes at a time (by
cores and free memory), and each phase logs its time. A batch whose recorder process
fails or passes its allowance is split until the mission behind it stands alone and
retried once; a second process failure fails the step naming that mission, so a mod is
never marked complete with looks lost to a process failure. Errors the recorder itself
reports for a replay stay per-mission, as they always were. All replay passes together
have one total time limit.

File queries during setup use the active game tree. The option flags belong to the
selected configuration. Each prepared mission keeps its positive setup probes so the
simulation can repeat those answers without reading the installation.

When a mission calls a user script's `ChangeSkin(name)` helper in `ScriptInit`,
the recorder lets the helper see soldier classes already requested from side
archives, even before the mission adds them to teams. It saves the ordered
requests in `skinRequests` alongside the resulting class rules. Nested helper
calls and later option overrides contribute to those rules without adding
mission requests. The local scene and joined clients use the recorded looks
when the live setup makes the same requests in order. Disabling the helper
script restores the looks from the remaining scripts. This handles setup
only. A callback cannot change a soldier's appearance during play.

Each rule says what Battlefront Eternal does with it. A look (`GeometryName`,
`OverrideTexture`, `OverrideTexture2`, `SkeletonRootScale` of a soldier class) is drawn by the
client only (`rust/bfe-content-native/src/looks.rs`): the class keeps its prepared body, gun
tips and clearance in the battle, so the fingerprint and the digests never change. A look's
`SkeletonRootScale` replaces the one the class was prepared with; a scale must be a finite
positive number, and any other value is ignored. A class play rule such as `CollisionRootScale` is
taken by the battle's admission on the server and every client alike
(`rust/content/src/mod_rules.rs`), and the battle prints each one it applies. Play is composed
apart from looks: only the mods a server shares (`serverScope` in `mod-options.json`), with
their server choices as chosen and every player choice at its default, so a player's own choice
never removes or blocks a play rule; an unsupported change or another skeleton steps aside the
look only. Both compositions read the mods in `order` (the server's last), so the later mod wins a class and a player's own
cosmetic layer never beats the server's mod. The 2005 fingerprint names changes to loaded classes under
`mod-play/<class>/<property>`. The server also shares the mission-level
`mod-play/@mission/aivehiclenotifyradius` entry when a user script sets
`SetAIVehicleNotifyRadius` in `ScriptPostLoad`. The last active assignment
takes precedence over the mission's initial value. Disabling that script
restores the value from the remaining scripts or the mission itself. A
mod with looks only plays the same battle. The admission's record of the files it read leaves
the options file and the rules out, so a battle without mods, or with looks only, admits as
before. A soldier's accessory can be replaced or cleared independently of its body.
The body supplies a channel byte per part in its `.skin` file. Only channels 1 and 2
take overrides. Zero keeps the material fixed. A corrupt file leaves all materials fixed.
Only older sides missing both the channel file and `actors/skin.version` use sheet ranking.
A first-person arm change uses an already prepared rig with the requested archive,
model and animation bank. The original binding stays in place if the rig is missing
or incompatible. Low detail models are skipped. A class with an unsupported change, a skeleton other than its own, or animations that do not bind on
the look's body keeps everything as prepared, and the client says so.

The `skins` step reads every mission the mod lists, campaign ones included, sizes the sets of
choices before it replays them (with caps on sets per group, in all, and on the recorder's runs,
output and calls), and never counts a replay that failed as a change: a mission whose base or
mission-alone replay failed is left out. A choice that takes a user script out is replayed with
the others and takes away, after every other choice, only what that script set. A body or picture path that would leave the mod's
folder is refused on both sides. What the step could not read is listed in `problems` in
`rules.json` and shown with the preparation's problems: missions left out, a failed replay, a
user script without flag options, and the calls the recorder does not model. A choice that
changes nothing shown, and a group left with no such choice, are listed in
`.prepare-mod-options.json` (`hiddenChoices`, `hidden`) and left off the MODS screen.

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
lists, the archive's format, the ids of the mods it `requires`, the file
names its page download is published under, and the `parts` of a mod
published as several downloads (above).

For a browser download with all required parts in one ZIP, set
`main_zip_release` to the release string inside the main parts. Use the
author's exact file title in `version`, the single ZIP name in `file_names`,
the file page in `page_url` and a short explanation of required and optional
parts in `description`. Featured and the waiting banner share these fields.
The release is a hint for the player. It does not restrict which releases
can be installed. When the package changes, check the author's file page
and the parts, update [the player guide](MODS.md#updating-harrisonfogs-november-remaster),
bump `updated_at` and publish the same
[bundled catalogue](../rust/bfe-desktop/src/mods/catalog.json) at the URL
above. Keep older part names for recognition.

- An entry installs in one click only when it has at least one `https://`
  download address with no credentials in it and a SHA-256. Every address,
  and every address a redirect leads to, must be `https://`.
- A download streams into a temporary file under `mods/`, is checked against
  its SHA-256 and size cap as it arrives, and is installed from there; a
  mismatch, a failure or a cancel removes it and installs nothing. Installing
  the same catalogue entry again updates the mod in place.
- The Downloads watch knows a file first by what it says of itself, from a
  few small reads (nothing is run or unpacked): a part's description after
  its archive (title, archive name, release), an installer's product name,
  the file names in an archive's directory. An entry's `identify` block lists
  what to look for: `titles` and `products` (every word of one item, in any
  order), `archives` (a part's archive name) and `file_names` (patterns with
  `*` and `?`, at least three other characters, matched against the
  download's name or a name inside it). Else it is known by one of the
  `file_names` listed for the entry or its parts, or by a pattern; a program
  or a `.bin` known only by a pattern must also read as an installer or a
  part. Size is only a hint: it never turns down a name or content match,
  and alone it matches only an entry with no names and no `identify`.
- An installed catalogue mod is offered an update by a download of its entry
  that says another release than the record's `package_version` (or says one
  when the record has none) and arrived after the install (`installed_at`;
  when that is not known, it is offered), or that says none (a ZIP whose
  parts cannot be read cheaply), is not a file the mod was installed from and
  arrived after the install. With several, the latest to arrive is offered.
  The update installs under the same id through the same replace, so
  `mods/state.json` (on or off, load order, options) is not touched.
- The client runs on the newest of the catalogues it has: a fetched or cached
  catalogue whose `updated_at` (ISO 8601, compared year to second; a missing
  or unreadable date counts as the oldest) is earlier than the bundled one's
  gives way to the bundled one. The cache always keeps the bytes as served,
  so another client version sharing the folder reads it as published.
- Catalogue levels: a client has a level (`CATALOGUE_LEVEL`: 1 for every
  client before the December 2026 preview, 2 for installer and multipart
  support, 3 for v1.3 custom eras and modes on existing maps). An entry's optional
  `supported_from_level` (a whole number) is the lowest level that installs
  and plays it: at or above it the entry reads as `"support": "now"`, below
  it as `"later"` with the note "the latest Battlefront Eternal update". The
  entry itself keeps `"support": "later"` and that note for clients from
  before levels, which ignore the field. A level that is not a whole number
  from 0 up is ignored. Raise `CATALOGUE_LEVEL` when a client learns to
  install a kind of mod an older one cannot, and give that mod's entry the
  new level.
- The catalogue's response is capped at 4 MB, a picture at 8 MB and 4,096
  pixels a side, an archive at its listed size (8 GB when none is listed).
- Card pictures are cached under `mods/cache/images/` as PNG or JPEG; a WebP
  picture is decoded with `image-webp` (safe Rust) and kept as PNG.
- A mod's record keeps the catalogue's `requires` and `provides` (the mods
  whose files it carries, as a package bundling a patch does). A requirement
  is met by an installed mod of the same game that is it or provides it; for
  an enabled mod, only by one that is on, has its files prepared and loads
  earlier, and the manager names what to do otherwise (two mods each needing
  the other are named as such: no load order meets both). Turning a mod on
  turns on what it needs that is installed and off, before it, and keeps each
  enabled mod after the mods it needs (one needing the mod turned on moves
  after it); turning off or removing a mod that others need names them first.

## Online

A server without mods, and a player without mods, behave exactly as before:
no reply gains a field, and the protocol is unchanged (5).

- A server's mods live in `modsDir` (in `config.json`; `<data>/mods` when it
  is absent), laid out as a player's. The server's battles are composed as a
  player's are (`compose_battle_root`): its enabled, prepared mods in
  `modsDir` laid over the library in load order, a rotation entry on a map a
  mod adds played by the last mod that adds it. They are declared in the
  server's `mods` list in that same order (`ServerConfig::rotation_mods`: for
  each game of the rotation, its enabled mods in order, each that a map of the
  rotation is played from or that is laid over its battles).
- Its `/info` reply, its directory entry and its LAN reply list the mods its
  rotation plays (`mods`: id, name, version, authors, `contentHash`,
  `filesHash`, `sizeBytes`, `sourceUrl`, the `maps` it adds and its `game`:
  a rotation may play both games, and a battle needs only the mods of its
  own). A LAN reply
  is one datagram: it keeps the first four (`LAN_MODS`) by id, name, version,
  hash and size; a player joining a server whose listing names mods reads its
  `/info` first, and a server with more than four says so in its log.
  `contentHash` is the SHA-256 of the archive the mod was installed from,
  else `contentSha256`, else of its prepared files. `contentSha256`
  (`filesHash` online) is made for every mod when it is prepared: each file
  under its add-on folders (`addon/<n>/`) and data roots (`data/<n>/`), each
  kind numbered in the order of the folders' names in lower case, by its path
  inside them in lower case, its size and SHA-256, in path order (every file
  of its `source/` folder the same way when it has neither), with its options
  file and Shader Patch settings wherever its folder keeps them
  (`setting/<name>`). Read-me files, documents, web links and pictures of it
  (`.txt`, `.md`, `.pdf`, `.jpg` and the like) count for nothing. The same mod
  hashes alike from its archive or a folder, wrapped in another folder or not
  (an add-on folder added itself or inside an archive), under any spelling of
  its folders, and a package installed from one download or from its parts
  one by one declares the same hash. A player's copy of a server's mod
  (`bfe_content::mods::server_copy`) is the installed mod of the server's id
  whose archive hash or files digest is one the server declares (its
  `contentHash` or `filesHash`), else any mod whose hashes match (the same
  files under another id); a server that declares no `filesHash` (an earlier
  build) declares a mod installed from a folder by its prepared hash, which a
  copy's prepared hash then matches. A mod's map is listed under the title its
  mod gives it (the last mod in load order offering it).
- An update not prepared again (`prepared_stale`: its prepared files are the
  earlier install's while its hashes are the new one's) is never declared nor
  taken as a copy of a server's mod: a server with one in its rotation does not
  start and says to prepare it again (`bfeserver mods prepare ID`); a running
  server holds its next battle back (the one ending keeps the game port and
  shows its end) until the mod is prepared, saying why on `/admin`; and a
  player's is not used to join until it is prepared. A running server reads
  what its listing says of a battle (its mods among it) once, as the battle
  starts: a change to its mods takes effect from the next battle, in its
  heartbeats as in `/info`.
- A Battlefront II mod that replaces the game's files is measured after every
  preparation (`ModContext.play_check`, set by the client and by `bfeserver`;
  `bfe_content_native::mod_play`): each mission of the library's
  `missions.json` is fingerprinted with the gameplay fingerprint a server
  compares (`fingerprint::manifest_for_family`) over the library alone and
  over the library with only this mod, and the craft rigs of the sides it
  reads (`sides/<side>/craftrigs.json` and `.bin`, which the simulation reads
  for hangar floors and the fingerprint leaves out) are compared too. The
  result is `play.json` in the prepared folder (`ModPlay`: per mission id
  `swbf2/<map>:<era>:<mode>`, the two fingerprints and the files that
  differ), so it goes with the preparation. `bfeserver mods check ID`
  measures again.
- A server declares, for such a mod, `"replaces": true`, its `pageUrl` and
  `samePlay`: the missions of its rotation a player without it joins as the
  server plays them, whichever of the server's other `samePlay` mods for that
  mission they lack as well (each field left out when false or empty).
  `samePlay` is measured on the server's own composition
  (`mod_play::server_same_play`, as the server starts, kept for its set of
  mods, choices and rotation): each map of the rotation is composed once with
  all of the server's mods in its load order and its choices, and each of its
  missions is fingerprinted there, keeping every file the fingerprint reads
  (and the craft rigs of the sides it reads). A mission is in a mod's
  `samePlay` when the server chooses none of the mod's options otherwise than
  the defaults and none of the files read is one the mod can change
  (`mod_footprint`: every file its prepared folder lays down, its own and
  every option's, every marker an option writes, and the files a composition
  rewrites for them). A player lacking any set of such mods reads, for every
  file the battle reads, what the server reads, so the battle plays the same.
  Two mods that lay down the same file a battle reads are both needed (a
  player lacking both would read the game's), and a mod that carries a file a
  battle reads is needed even where its copy is the game's. The mod a map the
  game lacks is played from (the last in load order adding it) is never in
  it; a mod that only adds maps plays every other battle of the rotation the
  same, a map the game lacks that a later mod adds too among them (the later
  one's is played). On a map of the game each mod adding missions there, the
  last as well, lays its files of the map (every battle there reads the
  map's `map.json`, to which each adds its missions), so there it is weighed
  by the files it can change, as a mod that replaces the game's files is, and
  the server's rotation lists every mod adding missions there.
- `mods_needed_for(map, mission)` are the mods a battle needs, of the battle's
  game: the one a map the game lacks is played from (the last in load order
  adding it; on a map of the game the last mod adding missions there only
  when the mission is not in its `samePlay`),
  then each that replaces the game's files or whose options the server chooses
  otherwise than the defaults and does not list the battle's mission in
  `samePlay`. A player sitting a battle out is told the first of them they do
  not hold. A player without a `samePlay` mod joins the battle with the others
  they hold (or the game's own files): told once that it changes only the
  battle's looks (`SessionModPlan.looks_only`), or, for a mod that only adds
  maps, that it adds maps the server plays (`SessionModPlan.other_maps`);
  the server admits the player because their fingerprint is the battle's.
- A server-chosen option (`ModOptionScope::ServerChoice`: scripts, rules,
  anything the simulation reads) follows the server: the server declares its
  choices that differ from the defaults (`choices`, `ModRecord::server_choices`),
  and a player composes each copy of the server's mods with them and their own
  player-chosen options (`ModRecord::choices_on_server`). The composed
  `mod-options.json` keeps each server mod's server choices that differ from
  the defaults apart (`server`), under the id the server declares the mod by
  (`serverId`: a player's copy may be installed under another id), and the
  gameplay fingerprint reads them, so a player composed with other choices
  offers another fingerprint and sits out instead of playing other rules. A
  server at its defaults records none, and its battles fingerprint as those of
  a server that records none (an earlier build). A player's own mod never gets
  server choices.
- A player's own enabled replacement mod the server does not play, where the
  server allows client mods, in a battle named by its query:
  - its `play.json` lists the battle's mission as the same: all of its files
    layer (`session_battle_root_with_looks`);
  - otherwise only its presentation (`ModRecord::presentation_dir`, linked
    once per preparation and base beside it as
    `prepared/<generation>-looks-<base>/`): of its own files (those its
    preparation receipt lists, when it has one: a mod with add-ons holds the
    library's files beside its own), those under `audio/`, `common/shell/`,
    `common/hud/`, `movies/` and `render/` (a mod's renderer settings), and
    each PNG that replaces one of the battle's at the same path with the same
    width to height ratio and at least its size, the battle's being those of
    the root it is composed on (the library, or the server's mod that adds its
    map). Other pictures are left out: a picture of another shape belongs to a
    changed model, which stays the battle's, and a smaller one is no finer
    picture of it. Its options are not laid with it (their files are not among
    its own, nor are their markers). Nothing the gameplay fingerprint reads is
    among them (`SessionModPlan.presentation_only_names`, told once).
  - A player's own layers lie under the server's mods, so every file a server
    mod brings is the server's.
  - The client then fingerprints the battle over the root with those layers,
    over the root without them and over the library alone, and takes the
    first whose fingerprint is the server's (`fingerprint` of its `/info`,
    else its `content` when that is one), else the root without them, so a
    player's looks never change what the server compares. A reply that names
    another battle than the listing's drops the listing's fingerprint too.
  A renderer settings file a mod's preparation writes belongs under
  `render/` and in no file the fingerprint reads.
- `"allowClientMods": false` in `config.json` forbids players' own mods on
  the server; the replies then say `"allowClientMods": false`.
- A player who joins plays a battle from their own copies of the server's
  mods (maps and server replacement mods, matched as above, under any id),
  whether they have them switched on or not, laid on in the server's order
  with the server's choices. When the server allows client mods, the player's
  own enabled cosmetic-only replacement mods (`audio/`, `common/shell/`,
  `common/hud/`) may also overlay; of a simulation-affecting mod the server
  does not play only what is described above is read.
- A player without the mod, or with another version of it, sits that battle
  out in the spectator seats, as for any map they have not prepared, and
  joins the next battle by themselves. On a battle whose map the game has but
  the mod replaces, the join offers the game's own files and the server gives
  it the sit-out role. Either way the sit-out screen's panel (`SitOut::panel`,
  over whichever loading screen is up, of either game) names every mod the
  battle needs and how the player holds it (`info::needed_mods`: not
  installed, another version, not prepared yet, ready), not the player's copy
  of the game; a mod the featured list holds for a later client adds what
  it waits on ("Coming: needs the latest Battlefront Eternal update",
  `mods_manager::entry_coming`). Enter (or M, a click, the controller's A)
  leaves to the server list with the server's mods over it (the Get and join
  sheet), Escape leaves.
  The 2004 planet screen's slanted line still says "SITTING OUT: needs mod
  Coruscant: City. Joining next.". A sit-out without mods says why in the
  same panel: the game data differs (Enter checks the content), the map is
  not prepared, or this version does not play the game.
- A player whose copy has the server's hash but whose prepared files differ is
  refused with the mod's name, version and authors.
- `ModContext::effective_session_mods` gives the manager what a server needs:
  its mods the player lacks (with the catalogue's entry and whether it pins
  the very archive the server declared), their size, the player's own mods off
  for the session (all of them where the server forbids client mods, else
  every one but the cosmetic ones), and the roots the session plays from.
