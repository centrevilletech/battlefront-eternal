# Battlefront Eternal

A free, open-source (GPL-3.0-only) fan-made engine, written in Rust, that
plays both *Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II*
(2005) from your own PC copies in one client, one launcher and one dedicated
server. It runs all 17 maps (30 Conquest battles) of the 2004 game and all
24 maps (all 89 Instant Action missions, including heroes, vehicles and
Space battles) of the 2005 game, with up to 64 players online, a pure-Rust
Lua 5.0 virtual machine (`rust/bfe-script`) for stock and mod mission scripts,
a built-in mod manager, OpenGL Classic and Enhanced visuals, 48 kHz Classic
and Enhanced spatial sound, controllers, replays and spectating, on Windows,
Linux (x64 and ARM64) and macOS (Apple silicon).

## At a glance

| Capability | Battlefront Eternal today |
| --- | --- |
| **Games supported** | *Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II* (2005), one launcher, mixed playlists |
| **Maps and missions** | **2004:** all 17 maps, 30 Conquest battles. **2005:** all 24 maps (ground and Space), all 89 Instant Action missions (Conquest, 2-flag CTF, 1-flag CTF, Hunt, XL, Hero Assault, Space Assault) |
| **Online multiplayer** | Up to 64 players (32 a side), bots filling empty slots, 60 Hz encrypted UDP, server browser with measured ping, LAN, NAT hole punching and relay, spectating and replays |
| **Dedicated servers** | `bfeserver`: headless Linux (x64 and ARM64, no GPU), systemd, Docker, LinuxGSM, or hosted from the app; single-game or mixed 2004/2005 playlists |
| **Mods and Lua scripts** | Built-in **MODS** manager for both games (add-on maps, replacement mods, folders/ZIP/7z/RAR, one-switch Classic Only, online Get and join); 2005 stock and mod mission scripts run on `rust/bfe-script`, a sandboxed pure-Rust Lua 5.0.3 VM |
| **Platforms** | Windows 10/11 (x64), Linux (x64 and ARM64), macOS (Apple silicon, signed and notarized); self-updating |
| **Graphics, sound and input** | OpenGL ES 3.0 / OpenGL 3.3 (Classic and Enhanced modes), an experimental opt-in [wgpu renderer](docs/modern-renderer.md) on Vulkan, Metal and OpenXR, 48 kHz Classic and Enhanced spatial sound (up to 7.1.4 and binaural headphones), Xbox/PlayStation/Switch controllers, `.bfepack` content packs |
| **Licence and game files** | Open source, GPL-3.0-only, written in Rust; players bring their own copies (Steam, GOG, EA app/Origin, Amazon, or retail PC install/disc) |

See the full **[Feature matrix](docs/FEATURES.md)**, **[FAQ](#faq)**,
**[Known gaps in Battlefront II](#known-gaps-in-battlefront-ii)** and
**[Planned](#planned)** sections below. Reports of anything that does not
match the 2004 or 2005 games are very welcome
([how to report](CONTRIBUTING.md)).

You bring the games: no original game files are included in this repository
or distributed with the app. On first launch the app finds your copies and
prepares their data on your computer.

Much of Battlefront Eternal's code and documentation was written with AI
coding assistants, directed and play-tested by Josh Lambert.

Website and downloads: <https://battlefronteternal.com>

## Why OpenGL

Battlefront Eternal's default renderer is built on **OpenGL**, and it
starts there on purpose: OpenGL reaches more computers than
any other choice. These are classic games, and a classic game should play on
classic computers: an old laptop, a living-room PC with integrated graphics,
an ARM64 Linux machine, a Mac, as well as a current gaming card. OpenGL is a
first-class renderer here, not a legacy fallback, and it stays one.

- **It runs on what you have.** The renderer needs OpenGL ES 3.0 or
  OpenGL 3.3, a feature level graphics chips have offered since the early
  2010s. Its measured floor is a 2011 integrated graphics chip, Intel HD
  Graphics 2000, which plays the 2004 maps measured on it at about 40 to 65
  frames a second at 1080p (the table under [What you need](#what-you-need)).
- **No minimum-GPU cliff.** There is no second, reduced game for older
  hardware. Every machine that starts the game gets every map, every mode
  and every graphics option. The four quality presets change how much is
  drawn, never how a battle plays: the simulation and its rules are
  identical at every setting.
- **One code path on every system.** The same shaders (GLSL ES 3.00,
  rewritten to desktop GLSL 3.30 where a driver wants that) run on Windows,
  on Linux under X11 or Wayland, on x64 and ARM64, and on macOS, where the
  system's OpenGL 4.1 core profile is drawn through Metal on Apple silicon.
  A fix or an improvement made once lands on every platform at once.
- **The whole look, tuned on it.** Cascaded shadows, reflective water,
  weather, destruction effects, bloom, upscaling and each game's own Classic
  looks are all built and tuned on this renderer today.

### Experimental: the wgpu renderer, as an option

**Experimental and off unless you choose it.** A second renderer built on
[wgpu](https://github.com/gfx-rs/wgpu) draws the same battles on Vulkan
(Windows and Linux) and Metal (macOS), with a seated VR view through OpenXR
on Windows and Linux. OpenGL stays the default for every new and existing
profile, and it stays a first-class renderer.

- **Opting in.** In **Options → Video Options → Renderer** pick
  **WGPU VULKAN (EXPERIMENTAL)**, **WGPU METAL (EXPERIMENTAL)** or
  **WGPU VR (EXPERIMENTAL)**, then choose **Restart Game** from the front
  end. Pick **OPENGL** and restart to go back.
- **Same game.** Both renderers use the same prepared maps, mods,
  simulation and servers, and players on either one share a battle.
- **What to expect.** Coverage varies by map and mod, and it has been
  tested on far fewer graphics cards and drivers than OpenGL. VR is seated,
  with keyboard, mouse or gamepad, and has been tried on an OpenXR simulator
  only, not yet on a headset. If the renderer cannot start, the game falls
  back to OpenGL and keeps your saved choice.
- **Upscalers.** On wgpu the Video page adds AMD FSR 3.1, Apple MetalFX and
  Intel XeSS where the device and runtime support them. NVIDIA DLSS needs
  an optional build with NVIDIA's SDK and is not in the released packages.

See the [renderer guide](docs/modern-renderer.md) for VR controls, image
quality options and recovery.

## How it sounds

These games sound good, and the sound is a large part of why they are still
played. Battlefront Eternal gives it a new sound engine, written in Rust,
that mixes every battle at 48 kHz with the original game's own voice budget
(64 voices tracked, the 32 that matter most heard). It has two modes,
CLASSIC and ENHANCED, and you can switch between them in the middle of a
battle in AUDIO OPTIONS.

**Classic: the original sound, exactly.** Classic plays what Battlefront
(2004) plays, when and how it plays it: the same sounds from your own game
files, picked, mixed and placed by the game's own sound rules (its distance
curves, voice priorities, Doppler, the voice-over ducking the battle, and the
reverb of the room you stand in). Even the Steam build's output stage, the
OpenAL Soft 1.20.1 speaker decoders and front stabilizer, is translated to
Rust, and the music and ambience decode with the game's own ADPCM rule.

**Enhanced: the same decisions, a modern sound stage.** Enhanced keeps every
one of Classic's decisions (which sound, when, how loud in the mix, from
where) and renders them for a 2026 room:

- **Speakers:** stereo, 5.1, 7.1 and 7.1.4 as discrete channels, panned
  around the speaker ring, with the height speakers of 7.1.4 in use, a centre
  speaker that anchors what is ahead of you, and explosions in the LFE.
- **Headphones:** every 3D sound is encoded into third-order ambisonics and
  decoded to your ears through measured head-related filters (a Neumann KU
  100 dummy head from the SADIE II set, or the IRCAM HRTF set), so a
  starfighter passes overhead and a blaster fires from behind you.
- **Rooms and walls from the map itself:** rays cast through the map's own
  collision measure the walls and roof around you and shape the reverb, and
  a firefight behind a building is muffled rather than lost.
- **Air:** distant battles lose their highs as they would outdoors, while a
  fight across the plaza keeps its edge.
- **A mix that breathes:** a close blast pulls the ambience down for a
  moment and lets it back.
- **Clarity:** a stage (on by default, with its own setting) adds the
  presence and air the original mix lacks and lets shots and footsteps land
  harder.
- **Upscaled samples (optional, prepared on your computer):** each sample and
  stream is resampled to 48 kHz, its missing highs filled in from its own
  top octave, and then compared with its original; anything that does not match closely enough
  plays its original, and nothing new is composed. Music also gets 5.1 and
  7.1 upmixes.

**Loudness you can trust.** Both modes end in one master chain: three
dynamics profiles (Home theater, Normal and Night) aimed at published game
audio loudness targets (ASWG-R001), and a true-peak limiter at -1 dBTP.
Classic and Enhanced are calibrated to the same average loudness, so
switching compares the sound, not the volume.

**Tested like code.** Every CI run renders frozen reference scenes and
compares them: the strict cases must match byte for byte, the rest to within
-96 dB. A fixed-seed harness plays real 2004 battles and fingerprints every
sound command and every rendered sample, so work on Battlefront II can be
shown to leave the 2004 game's sound unchanged.

**Battlefront II.** Space announcements now follow the game's timing and
priority, so you can hear the battle between calls. Classic uses the 2005
game's distance curves, panning and dynamics. Enhanced adds room reflections
indoors and lets distant sounds fade in open space. Both modes play more of
the mission's music, ambience and triggered sounds. Some sounds are still
missing. Across 28 missions, 2,062 sound stream references could not be
resolved, down from 4,098 before these changes.

The details, with every number, are in [docs/audio.md](docs/audio.md).

## What you can play today

Development previews run on Windows 10 and 11 (64-bit), on Linux (x64 and
ARM64) and on macOS (Apple silicon), and update themselves. Own either game
or both: the app plays the games it finds, and a playlist, in Instant Action
or on a server, can mix battles from both.

### Star Wars: Battlefront (2004)

- **Battles.** Instant Action on all 16 original maps plus Jabba's Palace, in
  every era each one offers: 17 maps and 30 battles of Conquest. Bots fight,
  capture command posts, drive and fly by the original game's rules. The
  locals (Tusken Raiders, Jawas, Gungans, Wookiees, Ewoks and the rest) join
  in where the missions place them.
- **Vehicles.** Speeders, tanks, starfighters, AT-ATs, AT-TEs and the other
  command vehicles, with their seats, weapons, mobile spawn points and damage
  effects. Destructible objectives, turrets and map interactives such as the
  Ewok log traps and the snowspeeder's tow cable.
- **Movies.** The game's own menu movies and map flyovers play straight from
  your game folder, decoded by this project's
  [Bink decoder](https://github.com/centrevilletech/bink-decoder); nothing is
  converted when the game is prepared.

### Star Wars: Battlefront II (2005)

- **All 89 missions on 24 maps.** Every map of the 2005 game, ground and Space,
  in Conquest, 2-flag CTF, 1-flag CTF, Hunt, XL, Hero Assault and Space
  Assault, by the 2005 game's own mission scripts.
- **Heroes and villains.** Play as a hero in Hero Assault, or earn one in the
  other modes, with lightsaber combos, blocking, deflecting, the thrown
  lightsaber and Force powers ([powers](docs/powers.md),
  [melee](docs/melee.md)).
- **Space battles.** Take off from your capital ship's hangar in a
  starfighter, bomber or gunship, take down the enemy ship's shields and
  systems, or fly into its hangar and fight on board. Bots fly too.
- **Ground vehicles.** The 2005 game's hovers, walkers and ground flyers, with
  their seats, weapons and bot drivers ([vehicles](docs/vehicles.md)).
  Walkers stand on their legs, walk at their class speed and step sideways,
  each gun fires from its own muzzles, and turrets aim within the limits
  their classes give. Ground vehicles boost on their energy bar, and hulls
  take extra damage on the weak spots their classes name.
- **Its own rules and look.** A Battlefront II battle plays by that game's
  rules, with sprint and the forward roll on foot, and shows its own
  controls, loading screen, HUD, spawn screen and scoreboard. Officer and
  specialist classes unlock with the match points you earn in the battle,
  and each mission limits how many players can take a class, as in the 2005
  game. The [parity page](docs/parity.md) sets the numbers the simulation
  uses beside the values in your own copy of the game.

| Map | Clone Wars | Galactic Civil War |
| --- | --- | --- |
| Coruscant | Conquest, 2-flag CTF | Conquest, 2-flag CTF |
| Dagobah | Conquest, 2-flag CTF | Conquest, 2-flag CTF |
| Death Star | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Endor |  | Conquest, 1-flag CTF, Hunt |
| Felucia | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Geonosis | Conquest, 2-flag CTF, Hunt, XL |  |
| Hoth |  | Conquest, 1-flag CTF, Hunt, XL |
| Jabba's Palace | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Kamino | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Kashyyyk | Conquest, 2-flag CTF, Hunt, XL | Conquest, 2-flag CTF, XL |
| Mos Eisley | Conquest, 2-flag CTF | Conquest, 2-flag CTF, Hunt, Hero Assault |
| Mustafar | Conquest, 2-flag CTF | Conquest, 2-flag CTF |
| Mygeeto | Conquest, 2-flag CTF | Conquest, 2-flag CTF |
| Naboo | Conquest, 2-flag CTF, Hunt | Conquest, 2-flag CTF |
| Polis Massa | Conquest, 2-flag CTF | Conquest, 2-flag CTF |
| Tantive IV | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Utapau | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Yavin 4 | Conquest, 1-flag CTF | Conquest, 1-flag CTF |
| Space Felucia | Space Assault, 1-flag CTF | |
| Space Hoth | | Space Assault, 1-flag CTF |
| Space Kashyyyk | Space Assault, 1-flag CTF | |
| Space Mygeeto | Space Assault, 1-flag CTF | |
| Space Tatooine | | Space Assault, 1-flag CTF |
| Space Yavin | | Space Assault, 1-flag CTF |

### Known gaps in Battlefront II

- **Bots.** Bots still stand around more on some maps: in 15-minute bot
  battles about half the time on Naboo's Conquest, about 40% on Jabba's
  Palace and about a third on Mustafar and Tantive IV. No hour-long bot
  battle of two-flag CTF on Mygeeto reached the five captures that end it
  (four at most), and in 15-minute bot battles of Space one-flag CTF the bots
  never captured the flag; players can capture flags on every map offering
  the mode. On Polis Massa's Conquest the attacking army won all 24 of our
  bot battles (both eras, 5 to 12 minutes each); a bot battle of the 2005 game
  itself went the same way (the CIS won in about nine minutes).
- **Sound and look.** Some mission sounds are still missing. The shield
  generator's glass tank in the capital ship rooms is brighter than in the
  2005 game.
- **Not in the app.** Galactic Conquest, the campaign and split screen
  ([Planned](#planned)).

### In both games

- **Classic and Enhanced.** Each battle can be played the original way or
  with this project's additions (below).
- **Graphics.** Cascaded shadows, reflective water, weather, destruction
  effects, bloom, upscaling and four quality presets (Minimum, Performance,
  Balanced and High Quality). On first launch the app measures the graphics
  card and picks a starting preset.
- **Field of view.** Wide screens see more at the sides by default: the view
  keeps the game's 4:3 picture height, so a 16:9 or 21:9 window shows the
  whole 4:3 picture with more of the battlefield to the left and right, and
  a 4:3 window shows exactly the original picture. **Options > Video** sets
  FIELD OF VIEW (65 to 120 degrees across a 16:9 screen, 81 by default; 65
  gives the older, closer widescreen picture), VEHICLE FIELD OF VIEW and
  STARFIGHTER FIELD OF VIEW (75% to 150% of each vehicle's, turret's and
  starfighter's own view) and WEAPON FOLLOWS FIELD OF VIEW (off by default,
  so your first-person weapon keeps its size).
- **On-foot camera (2004).** **Options > Video > ON-FOOT CAMERA**: Enhanced
  keeps up with your soldier at once; Classic trails him as the original did.
- **Controllers.** Xbox-style and PlayStation controllers work in the menus
  and in battle, with a default layout for each game after its console
  controls ([controller layouts](docs/controllers.md)). **Options >
  Controller Options**, from the main menu or the pause menu, sets the stick
  dead zone, look sensitivity, response curve and acceleration, invert look,
  vibration and aim assist, and **Button Layout** rebinds any button per game
  and seat. The menus' hints, the spawn screen and Battlefront II's control
  hints show the controller's buttons while you use it. Aim assist helps in
  Instant Action; online it only slows the view over a target, and only on
  servers that allow it. So far controllers have been tried with a virtual
  Xbox controller on Linux; real controllers on Windows, macOS and the Steam
  Deck have not been tried yet.
- **New touch controls for battles.** On Windows and Linux you can try an
  on-screen stick, drag to aim and tap action buttons. These controls are off
  by default and untested on physical touch screens.
  [How to turn them on](docs/controllers.md#touch-screens).
- **Fixed 60 Hz gameplay.** Every battle, offline or online, runs on a fixed
  60 Hz simulation tick, whatever the frame rate. The picture is drawn on its
  own schedule, at the display's refresh rate or a frame limit from 30 to 240
  frames a second, and the graphics settings never change the rules.
- **Sound.** The original mix exactly, or a spatial sound stage on
  headphones and speakers up to 7.1.4 ([How it sounds](#how-it-sounds)).
- **Multiplayer.** Server-authoritative battles at 60 Hz over an encrypted
  UDP transport, with bots filling empty slots. An online server browser with
  measured ping that shows which game each server's battles need, LAN games,
  direct connect, and hosting from the app. A server behind a home router is
  reached directly when the routers allow it (hole punching), else through
  the project's relay. No account needed.
- **Spectating and replays.** Choose Spectate on the deployment screen to
  follow the battle with a chase camera, free flight or the battlefield map.
  Dedicated servers seat up to eight spectators outside the teams and show
  them the public scoreboard unless the server's operator allows cameras.
  Record Instant Action battles and online matches and play them back from
  Replays in the main menu.
- **One launcher.** Start with only Battlefront (2004), only Battlefront II
  (2005) or both, and add the other game later from the main menu.
- **Your copies stay yours.** The app finds Steam, GOG Galaxy, Heroic, EA/Origin and Amazon installs. You
  can also choose a retail PC install or a mounted game disc. It prepares
  the data in your user folder and
  only ever reads your installation. Prepared data of one game or both can
  be exported to one file and imported on another computer.
- **Friends.** Steam can show you as playing Battlefront Eternal, and Discord
  Rich Presence shows the map and server.

## Mods

Mods are a built-in part of Battlefront Eternal for both *Star Wars:
Battlefront* (2004) and *Star Wars: Battlefront II* (2005), playable in
Classic or Enhanced mode. Open **MODS** from the main menu to browse
**Featured**, manage what you have **Installed**, or **Add a Mod** using a
mouse, keyboard or controller across all three menu looks.

- **What you can run.** Community add-on maps and replacement mods (sides,
  sounds, HUD and interface art, loading screens, worlds and scripts) for
  both games. Mod maps appear in Instant Action with a **MOD** badge and
  author credit; replacement mods toggle on and off in an explicit load order
  (a later mod wins any shared file, and conflicts are shown explicitly).
- **Lua mission scripts.** Battlefront II (2005) add-on maps and replacement
  `mission.lvl` mods run their own compiled Lua 5.0 mission scripts inside
  `rust/bfe-script`, the engine's pure-Rust, sandboxed, deterministic Lua
  5.0.3 virtual machine (`#![forbid(unsafe_code)]`). Battlefront (2004)
  add-on Lua 4.0 scripts (`addme.script` and `mission.lvl`) are read during
  preparation and played on the engine's Conquest rules. For the 2005 game,
  Instant Action lists prepared missions from the Unofficial v1.3 Patch and
  add-ons that define custom eras and modes. Battlefront Eternal draws its
  own menus.
- **Classic is never touched.** Every mod prepares in its own folder beside
  your game library, never inside it or your Steam/GOG install. One
  **CLASSIC ONLY** switch in the manager and on Instant Action turns every
  mod off so both games play bit for bit as released, while your mods stay
  installed.
- **How you get them.** Featured offers a curated list of community mods for
  each game with one-click HTTPS installs and SHA-256 verification where the
  author's host allows direct downloads, and automatic Downloads folder pickup
  when you open an author's page in your browser. **Add a Mod** accepts folders,
  `.zip`, `.7z` and `.rar` archives (via
  [rar-reader](https://github.com/centrevilletech/rar-reader), including
  multi-part RAR sets) by drag-and-drop, file picker or direct `https://`
  link.
- **Data, never programs.** No `.exe`, `.msi`, `.dll`, `.asi` or command
  script from a mod is ever executed or installed, and mission scripts stay
  inside the game's script host. Patched executables, injected libraries and
  installer programs are refused plainly.
- **Online play.** Protocol 5 is unchanged and unmodded servers work as
  before. Joining a modded server whose mods you lack opens one **Get and
  join** confirmation sheet listing each mod, its author, size, host and
  catalogue hash check before downloading anything. Joining an unmodded
  server automatically turns off simulation-affecting mods (or all local mods
  when the server forbids them) for that session and turns them back on when
  you leave. Dedicated servers (`bfeserver`) run mods from `modsDir` and
  support `"allowClientMods": false`.
- **Credit.** Every mod carries its author and a link to its page across
  Featured, Installed, Instant Action, the loading screen and Credits. Mods
  are the work of their respective authors; Battlefront Eternal does not
  re-host or redistribute mod files, and listing a mod does not imply
  endorsement by its author.

See the [Mods page](https://battlefronteternal.com/mods/) on the website and
[docs/MODS.md](docs/MODS.md) for the full guide for players, server operators
and mod authors (including disk layout, removal and the featured list).

## Classic and Enhanced

Battlefront Eternal keeps the original games as the reference and offers its
additions as options, each one CLASSIC or ENHANCED in the menus:

- **Bots.** Classic bots are the original game's AI, quirks included.
  Enhanced bots keep its navigation, weapons, vehicles and squad commands and
  change what players asked to change: stronger allies, bots that reach their
  command posts, and the same aim for both teams ([Classic AI](docs/ai.md),
  [Enhanced AI](docs/ai-enhanced.md)).
- **Sound.** Classic is the original game's own mix; Enhanced renders the
  same decisions as a spatial sound stage, at the same loudness
  ([How it sounds](#how-it-sounds)).
- **Picture.** In Battlefront (2004), terrain shading, foliage, water and
  steam effects, and the ocean and sky can each be drawn the 2004 way or the
  enhanced way ([rendering](docs/rendering.md)). Battlefront II (2005)
  battles draw that game's own Light Bloom, with a setting to turn it off.
  Their Engine Exhaust option draws Enhanced craft exhaust with a hot core,
  a plume that grows with speed and heat haze that bends the scene behind
  it; it starts on Enhanced on the Balanced and High Quality presets. Their
  Rockets option gives rockets, missiles, torpedoes and bombs a hot core,
  glow, exhaust flame and lingering smoke trail, and their explosions a
  flash, sparks, smoke and a brief light, on the same presets.
  Lightsabers are drawn at the 2005 game's blade width and glow, with an
  Enhanced look you can choose.
- **Menus.** The front end can look like Battlefront (2004), Battlefront II
  (2005) or Eternal's own theme.

## Getting started

You need your own copy of *Star Wars: Battlefront* (2004), *Star Wars:
Battlefront II* (2005) or both (Steam, GOG, EA app/Origin, Amazon, or a
retail PC install or mounted disc). Download the app from
<https://battlefronteternal.com>:

- **Windows 10 and 11 (x64):** the installer. It installs for your user
  only and needs no administrator rights. Without a code-signing certificate
  Windows SmartScreen warns before it starts the app.
- **Linux (x64 and ARM64):** the AppImage (runs from any folder and adds
  itself to your app launcher) or the Debian/Ubuntu package. If you see a
  [SquashFS warning with AppImageLauncher](docs/desktop.md#squashfs-warning-with-appimagelauncher),
  check the download before trying the workaround.
- **macOS (Apple silicon, macOS 12.3 or later):** the disk image. Open it and
  drag the app to Applications. It is signed with a Developer ID certificate
  and notarized by Apple, so macOS opens it without a warning, and it updates
  itself like the other builds. Intel Macs are not supported yet. The game
  also builds from source on Apple silicon Macs
  ([docs/development.md](docs/development.md), "Building and running on
  macOS").

The game is also listed in the [Quiver Launcher](https://quiverlauncher.com)
catalog as [Battlefront Eternal](https://quiverlauncher.com/apps/star-wars-battlefront-battlefront-eternal).
Through Quiver it should install the file for your computer in the table in
[Installing through Quiver Launcher](docs/desktop.md#installing-through-quiver-launcher);
if it offers a server archive, an `update-...tar` file or the unsigned Mac
build instead, pick the right file on its Releases tab, as that section says.
Once Quiver tells the game that it keeps it, the game leaves its updates to
Quiver.

On first launch the app looks for each game in Steam, GOG Galaxy, Heroic,
EA/Origin and Amazon installs, says what it found, asks before preparing
anything, and then prepares the maps, armies, interface and sound into your
user folder. This happens once per game. Battlefront (2004) takes about 9
minutes on a 2011 quad-core PC, longer with the optional Enhanced sound. The
game opens after about 5 of them and finishes the rest while you are in the
menus. A computer with two cores or little memory finishes everything first,
and offers PLAY NOW on the way. The preparing screen shows the time left,
estimated for your computer. If it cannot find a game, choose the folder
that holds `GameData`, or import data prepared on another computer.

The app updates itself when it starts, without a reinstall or a password,
and keeps your settings, identity and prepared data. Updates never interrupt
a match.

### What you need

- a 64-bit Windows 10 or 11; a 64-bit Linux (x64 or ARM64) desktop with
  glibc 2.35 or newer (Ubuntu 22.04, Debian 12 or later); or an Apple silicon
  Mac with macOS 12.3 or later;
- a graphics card or chip with OpenGL ES 3.0 or OpenGL 3.3 and a current
  driver;
- about 4 GB of memory (a Battlefront (2004) battle uses about 1 GB);
- disk space for the prepared game data: about 7 GB for Battlefront (2004)
  and about 5 GB more for Battlefront II (2005).

Measured on an old machine with Battlefront (2004), with the preset the app
picked by itself:

| Machine | Settings | Result |
| --- | --- | --- |
| Intel HD Graphics 2000 (2011 desktop integrated graphics) | full screen 1920x1080, Minimum | Theed about 65 fps, Hoth about 62, Kashyyyk Docks about 52, Mos Eisley about 49, Geonosis about 48, Endor about 40 |

Busy maps (Endor, Mos Eisley, Geonosis) are the hardest. Minimum draws the
scenery out to the 2004 game's SHORT view distance; past that, a lower
RENDER SCALE or a lower full-screen RESOLUTION helps most on a weak chip.

## Single player and multiplayer

**Instant Action** builds a playlist of maps, eras and modes, from either
game or both, and plays it against bots. A single player battle runs on its
own 60 Hz world thread inside the client, through the same pipeline as an
online battle.

**Multiplayer** lists online servers with their ping and the games their
battles need, finds LAN servers, and joins by address. The online server
list (`online.battlefronteternal.com`) introduces players to servers and
helps them connect: the client tries a direct path, punching through home
routers where it can, and goes through the relay
(`relay.battlefronteternal.com`) when no direct path answers. Battles run on
the servers themselves; the transport stays encrypted end to end through the
relay. A player without Battlefront II stays connected through a server's
2005 battles, sitting them out until the next battle. [MULTIPLAYER.md](MULTIPLAYER.md)
describes the design.

## Hosting a server

- **From the app:** MULTIPLAYER > CREATE starts the bundled `bfeserver` on
  your PC: for your network only (players find it under LAN), or public,
  listed online and joinable from anywhere, directly or through the relay,
  without opening ports on your router. The playlist can hold battles from
  either game or both, each marked with its game, and the screen shows how
  players reach the server (IPv4, IPv6 or the relay).
- **Dedicated server:** `bfeserver` runs headless on a Linux machine (x64
  or ARM64, no GPU), under systemd, Docker or LinuxGSM. Run `bfeserver` with
  no arguments for its setup menu, `bfeserver --serve` to serve, and
  `bfeserver --help` for the options. It prepares its own data for either
  game or both from owned installations you put on the server (or uses a
  copied `swbf2/.content` folder for 2005). A server set up with the updater
  follows the release channel by itself; otherwise the server archive's
  `install-server.sh` installs or updates it with one command
  ([server updates](docs/server-updates.md),
  [dedicated server](docs/native-server.md)). The game port (UDP and TCP
  18451 by default) must be open to players.
- **Mixed playlists on a dedicated server.** Give `install-server.sh --game`
  your 2004 or 2005 installation, or a parent folder holding both
  installations, or copy the app's prepared `swbf2/.content` folder to
  `<data>/swbf2/.content` on the server. One playlist can include battles
  from both games ([dedicated server](docs/native-server.md)).

## Build from source

You need [rustup](https://rustup.rs) (the checkout pins `1.99.0` in
`rust-toolchain.toml`; `bash build/ci/install-rust.sh` installs it with Clippy
and rustfmt and leaves your default toolchain alone),
Python 3 for the preparation tools, and your own copy of a game. On Debian
and Ubuntu the build also needs:

```bash
sudo apt install build-essential pkg-config libfontconfig1-dev libasound2-dev
```

```bash
git clone https://github.com/centrevilletech/battlefront-eternal.git
cd battlefront-eternal/rust
cargo run --release --locked -p bfe-client # builds and starts the game
cargo build --release --locked -p bfe-server  # the dedicated server, bfeserver
```

To change the code, start with [CONTRIBUTING.md](CONTRIBUTING.md): after an
edit, its quick check (`bash build/ci/quick.sh`) tests the crates the change
touches and the crates known to read a file it changes, a partial check before
CI runs the rest. From `rust/`, `cargo test --workspace --locked` runs the
ordinary suite; the tests that need game data have a command of their own.

On first launch a source build finds the games as the packaged app does and
prepares them with the checkout's `tools/` and your system Python 3 (a step
whose Python packages are missing is skipped and reported). The
[development guide](docs/development.md) covers preparing data with the
Python tools, the command-line options, the generated code (`cargo xtask`)
and building the packages.

### Layout

- `rust/`: the Cargo workspace. `bfe-client` is the game (window, input,
  menus, battle and audio host); `bfe-server` is `bfeserver`; `sim` is the
  60 Hz world (units, vehicles, combat, AI, prediction, snapshots);
  `bfe-family` says which game a map, battle or entry belongs to;
  `bfe-script` runs the 2005 game's compiled mission scripts;
  `bfe-render`, `bfe-presentation`, `bfe-environment` and `bfe-pose` draw it;
  `audio`, `audio-control` and `audio-decode` play it; `bfe-shell`,
  `bfe-interface`, `bfe-battle-ui` and `bfe-ui` are the menus and battle
  screens; `bfe-transport` and `bfe-online` are the network; `bfe-desktop`
  finds and prepares the games and updates the app; `bfe-video` plays the
  movies; `xtask` generates and checks the generated code.
- `tools/`: the Python tools that read the original games' files and
  prepare them ([formats](docs/formats.md)).
- `build/`: packaging (Windows installer, AppImage, Debian package, macOS
  disk image, server archive, update payload) and CI scripts.
  `build/native/host-runtime/` holds the dedicated server's updater (a small
  Node.js program) and the launcher it starts `bfeserver` through; the Linux
  releases carry them so servers set up with the updater keep updating
  ([server updates](docs/server-updates.md)).
- `docs/`: design and behaviour notes, starting with the
  [crate map](docs/crate-map.md), the [invariants](docs/invariants.md) and
  the [architecture overview](docs/architecture.md).

## Documentation

- [Feature matrix](docs/FEATURES.md): implemented capabilities across Battlefront (2004) and Battlefront II (2005)
- [Crate map](docs/crate-map.md) and [invariants](docs/invariants.md): read both before changing code
- [Development and playtesting](docs/development.md)
- [Desktop app, packages and first launch](docs/desktop.md) and [updates](docs/desktop-updates.md)
- [Dedicated server](docs/native-server.md) and [server updates](docs/server-updates.md)
- [Architecture overview](docs/architecture.md) and [runtime architecture](docs/runtime-architecture.md)
- [Multiplayer design](MULTIPLAYER.md), the [UDP transport](docs/native-udp-transport.md) and the [network contract for both games](docs/network-two-games.md)
- [Battlefront II (2005): design and work plan](docs/battlefront-ii.md), [mission scripts](docs/scripts.md), [hero powers](docs/powers.md) and [melee](docs/melee.md)
- [Rendering](docs/rendering.md), [render performance](docs/render-performance.md) and [audio](docs/audio.md)
- [Classic AI](docs/ai.md) and [Enhanced AI](docs/ai-enhanced.md)
- [Vehicles](docs/vehicles.md), [menus](docs/menus.md), the [HUD](docs/hud.md) and [controller layouts](docs/controllers.md)
- [Mods](docs/MODS.md): installing, managing, hosting and authoring mods
- [Game file formats](docs/formats.md), the [feature audit](docs/feature-audit.md) and the [parity page](docs/parity.md) with its [harness](docs/parity-harness.md)

## FAQ

**Does it support Battlefront II (2005)?**
Yes. Battlefront Eternal plays both *Star Wars: Battlefront* (2004) and *Star Wars: Battlefront II* (2005) in one client, one launcher and one dedicated server, including mixed playlists from both games.

**How many maps and modes?**
Battlefront (2004) runs all 17 maps (the 16 original maps plus Jabba's Palace) and all 30 Conquest battles. Battlefront II (2005) runs all 24 maps (18 ground and 6 Space) and all 89 of its Instant Action missions across Conquest, 2-flag CTF, 1-flag CTF, Hunt, XL, Hero Assault and Space Assault.

**Do mods and custom maps work? Do their Lua scripts run?**
Yes. The built-in **MODS** manager supports community add-on maps and replacement mods for both games from folders, ZIP, 7z and RAR archives, with one-switch **CLASSIC ONLY** and online **Get and join**. Battlefront II (2005) add-on maps and replacement `mission.lvl` mods run their compiled Lua 5.0 mission scripts on `rust/bfe-script`, the engine's sandboxed pure-Rust Lua 5.0.3 VM. Instant Action supports custom eras and modes declared by v1.3 add-ons. The 2004 game's Lua 4.0 scripts are read during preparation. Battlefront Eternal draws its own menus and never runs mod installers or loads injected libraries.

**How many players online?**
Up to 64 players (32 a side) per server, with bots filling empty slots, running on a 60 Hz server-authoritative encrypted UDP transport with a server browser, LAN discovery, NAT hole punching and a relay.

**Can I run a dedicated server on Linux?**
Yes. `bfeserver` is a headless native Rust server for Linux x64 and ARM64 that needs no GPU and hosts either game or mixed playlists of both, under systemd, Docker or LinuxGSM.

**Which platforms?**
Windows 10 and 11 (x64), Linux (x64 and ARM64, Debian/Ubuntu package or AppImage), and macOS on Apple silicon (macOS 12.3+, Developer ID signed and Apple notarized). All desktop builds update themselves; Intel Macs are not supported yet.

## Planned

Planned work, not built yet:

- **Rendering:** take the experimental [wgpu renderer](docs/modern-renderer.md)
  out of experimental: testing across graphics hardware, headsets and modded
  maps, and the remaining map and effect coverage.
- **Battlefront II:** the missions and differences listed under its maps,
  Galactic Conquest, the campaign and split screen.
- **Battlefront (2004):** Galactic Conquest and the Historical Campaign.
- **Everything else:** an Intel Mac build,
  signed Windows installers, easier dedicated server setup (SteamCMD
  acquisition and server-data bundles) and leaderboards.

Dates depend on testing and are not promised. The
[feature audit](docs/feature-audit.md) lists what the original game's data
holds that the engine does not do yet.

## Related repositories

- [bink-decoder](https://github.com/centrevilletech/bink-decoder): the
  movie decoder, a Rust crate of its own.
- [rar-reader](https://github.com/centrevilletech/rar-reader): the safe-Rust
  RAR archive reader used by the mod manager, a Rust crate of its own.
- [bfepack](https://github.com/centrevilletech/bfepack): the CLI and Rust
  library for `.bfepack` content packs of either game or both.
- [battlefront-eternal-server](https://github.com/centrevilletech/battlefront-eternal-server):
  getting a dedicated server for both games: an install script
  (`get-bfeserver.sh`) and a Dockerfile.
- [battlefront-eternal-master](https://github.com/centrevilletech/battlefront-eternal-master):
  the server list and connection signaling for both games.
- [battlefront-eternal-relay](https://github.com/centrevilletech/battlefront-eternal-relay):
  the relay service for both games.

## Contributing

Bug reports, fidelity comparisons, tests, documentation and pull requests are
all welcome, and Battlefront II reports are especially useful right now: use
the bug or fidelity issue template to say which game and map you were playing
and what the original game does differently. Read
[CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request: never commit
original game files or code taken from the original games, read the
[crate map](docs/crate-map.md) and [invariants](docs/invariants.md) before
changing code, and run the repository's CI checks locally. Participation is
covered by [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Report security problems
privately as described in [SECURITY.md](SECURITY.md).

## License

Battlefront Eternal is free software, licensed under the GNU General Public
License, version 3 only (GPL-3.0-only). See [LICENSE](LICENSE). Third-party
components and their licenses are listed in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

The desktop packages also carry the separate programs that prepare your game
files: a standalone Python with its modules, KTX-Software, and FFmpeg. The
FFmpeg in them is built by this project with only what the preparation tools
need. It is licensed under the LGPL 2.1 or later, with libopus (BSD) and
libsoxr (LGPL) inside, and its complete source and build script are published
on the
[toolchain release](https://github.com/centrevilletech/battlefront-eternal/releases/tag/toolchain-1).
Every download in those packages is pinned to a checksum, so a release ships the
same tools until someone changes them on purpose.

## Acknowledgments

Thanks to PrismaticFlower, whose
[swbf-unmunge](https://github.com/PrismaticFlower/swbf-unmunge) was a valuable
reference while documenting the game's data formats.

## Independent project and trademarks

Battlefront Eternal is an independent fan project. It is not affiliated with
or endorsed by Lucasfilm, Disney, Electronic Arts, Aspyr, Valve, GOG or the
developers and publishers of the original games. Star Wars, Battlefront,
Steam and GOG are trademarks of their respective owners.

No original game files are included in this repository or distributed with
the app. The app prepares its game data from the player's own Steam or GOG
copy of *Star Wars: Battlefront* (2004) or *Star Wars: Battlefront II*
(2005), and that prepared data stays on the player's machine.
