# Feature matrix

What Battlefront Eternal supports today across *Star Wars: Battlefront* (2004)
and *Star Wars: Battlefront II* (2005), in one native client (`bfe-client`),
one launcher and one dedicated server (`bfeserver`). Planned roadmap items are
marked **Planned**.

Every claim below is backed by the shipped Rust engine in this repository;
players bring their own PC copies of the games (Steam, GOG, EA app/Origin,
Amazon, or retail PC install/disc).

| Capability | Star Wars: Battlefront (2004) | Star Wars: Battlefront II (2005) |
| --- | --- | --- |
| **Game supported** | Yes (one launcher, mixed playlists with 2005) | Yes (one launcher, mixed playlists with 2004) |
| **Maps** | Yes (all 17 maps: 16 original maps plus Jabba's Palace) | Yes (all 24 maps: 18 ground maps and 6 Space maps) |
| **Instant Action missions and modes** | Yes (all 30 Conquest battles across both eras) | Yes (87 of 89 Instant Action missions: Conquest, 2-flag CTF, 1-flag CTF, Hunt, XL, Hero Assault, Space Assault; Polis Massa Conquest in both eras held back) |
| **Heroes and villains** | Yes (AI heroes as in the 2004 game, with melee combat) | Yes (playable heroes and villains, lightsaber combos, blocking, bolt deflection, thrown saber, Force powers) |
| **Vehicles** | Yes (speeders, hover tanks, walkers, command walkers, turrets, atmospheric starfighters, snowspeeder tow cable, mobile spawn points) | Yes (hovers, walkers, ground flyers, turrets, starfighters, bombers, gunships, energy boost, hull weak spots) |
| **Space battles** | Not in the 2004 game (atmospheric starfighters on ground maps: Yes) | Yes (all 6 Space maps: capital ship hangars, takeoff/landing, boarding, destructible shields and ship systems, Space Assault and 1-flag CTF) |
| **Online player count** | Yes (up to 64 players, 32 a side, 60 Hz server-authoritative encrypted UDP) | Yes (up to 64 players, 32 a side, 60 Hz server-authoritative encrypted UDP; mixed 2004/2005 server playlists) |
| **Dedicated server** | Yes (`bfeserver`: headless Linux x64 and ARM64 with no GPU, systemd, Docker, LinuxGSM, or in-app hosting; prepares data directly from your game copy) | Yes (`bfeserver`: headless Linux x64 and ARM64 with no GPU, systemd, Docker, or in-app hosting; prepares data from your game copy or copied `swbf2/.content`) |
| **Networking and discovery** | Yes (server browser with measured ping, LAN, direct connect, NAT hole punching, TURN relay fallback, IPv4 and IPv6, no account required) | Yes (same server browser, LAN, direct connect, NAT hole punching, TURN relay fallback, IPv4 and IPv6; players without 2005 sit out 2005 rounds) |
| **Bots** | Yes (fill empty slots offline and online; Classic AI and Enhanced AI) | Yes (fill empty slots offline and online; goal-driven bots for Conquest, CTF, Hunt, XL, Hero Assault and Space Assault) |
| **Mods: add-on maps** | Yes (built-in MODS manager, `addme.script` + `Data/_LVL_PC`, folders, ZIP, 7z and RAR, one-switch Classic Only, online Get and join) | Yes (built-in MODS manager, `addme.script` + `data/_lvl_pc`, folders, ZIP, 7z and RAR, one-switch Classic Only, online Get and join) |
| **Mods: replacement mods** | Yes (sides, sounds, HUD/interface art, loading screens, worlds, scripts; explicit load order and conflict reporting; `modsDir` and `allowClientMods` on servers) | Yes (sides, `fpm/`, sounds, HUD/interface art, loading screens, worlds, scripts; explicit load order and conflict reporting; `modsDir` and `allowClientMods` on servers) |
| **Mods: Lua mission scripts** | Yes (compiled Lua 4.0 `addme.script` and `mission.lvl` read at preparation; battles run on engine Conquest rules) | Yes (compiled Lua 5.0 mission scripts run at runtime in `rust/bfe-script`, a pure-Rust, sandboxed, deterministic Lua 5.0.3 VM; Unofficial v1.3 Patch custom eras/modes and `shell.lvl` menu scripts not wired yet) |
| **Replays** | Yes (record Instant Action and online matches, `.bfereplay` library, pause, 0.25x to 8x speed, keyframe seek) | Yes (record Instant Action and online matches, `.bfereplay` library, pause, 0.25x to 8x speed, keyframe seek) |
| **Spectating** | Yes (chase camera, free flight, battlefield map; up to 8 dedicated server spectator slots with operator camera policy) | Yes (chase camera, free flight, battlefield map; up to 8 dedicated server spectator slots with operator camera policy) |
| **Controllers** | Yes (Xbox, PlayStation, Switch Pro and most pads; 2004 console default layout, per-seat rebinding, prompts, aim assist) | Yes (Xbox, PlayStation, Switch Pro and most pads; 2005 console default layout, per-seat rebinding, prompts, aim assist) |
| **Platforms** | Yes (Windows 10/11 x64, Linux x64 and ARM64, macOS on Apple silicon; self-updating) | Yes (Windows 10/11 x64, Linux x64 and ARM64, macOS on Apple silicon; self-updating) |
| **Renderer** | Yes (OpenGL ES 3.0 / OpenGL 3.3, Classic and Enhanced visuals, cascaded shadows, reflective water, weather, bloom, FOV sliders, 4 quality presets; optional modern rendering path Planned) | Yes (OpenGL ES 3.0 / OpenGL 3.3, Light Bloom, Enhanced engine exhaust, rockets and lightsabers, FOV sliders, 4 quality presets; optional modern rendering path Planned) |
| **Sound** | Yes (48 kHz Rust mixer; Classic exact mix and Enhanced spatial stage up to 7.1.4 and binaural headphones, room acoustics, optional sample upscaling) | Yes (48 kHz Rust mixer; Classic 2005 mix and Enhanced spatial stage up to 7.1.4 and binaural headphones; some mission sounds still missing) |
| **Content packs (`.bfepack`)** | Yes (export/import prepared library in one verified ZIP64 pack; `bfepack` CLI and library) | Yes (export/import prepared library alone or combined with 2004 in one verified ZIP64 pack; `bfepack` CLI and library) |
| **Galactic Conquest and campaigns** | Planned (Historical Campaign and Galactic Conquest) | Planned (Rise of the Empire campaign and Galactic Conquest) |
| **Split screen** | Not in the 2004 PC game | Planned |
| **Licence** | GPL-3.0-only (open source; players supply their own game files) | GPL-3.0-only (open source; players supply their own game files) |
| **Language** | Rust (native engine, client, server, Lua 5.0 VM, audio, Bink decoder, RAR reader) with Python 3 preparation tools | Rust (native engine, client, server, Lua 5.0 VM, audio, Bink decoder, RAR reader) with Python 3 preparation tools |

## Known gaps

- **Battlefront II held-back missions:** Polis Massa Conquest in both eras
  (`swbf2/pol1:cw:con` and `swbf2/pol1:gcw:con`) is held back while its bots
  learn to take command posts; Polis Massa 2-flag CTF is playable in both eras.
- **Battlefront II bots and audio:** bots still stall on some Conquest maps
  (Mustafar and Jabba's Palace) and do not yet capture flags in 2-flag CTF on
  four map/era pairs (Geonosis CW, Mustafar GCW, Mygeeto both eras, Polis Massa
  CW); human players can capture flags on every CTF map. Some 2005 mission
  sounds are still unresolved.
- **Mods:** executables (`.exe`, `.msi`) and injected libraries (`.dll`,
  `.asi`) are refused by design. Replacement `shell.lvl` menus have no effect
  because Battlefront Eternal draws its own menus, and custom eras and modes
  from the Unofficial v1.3 Patch are not yet wired into the mission list.
- **Platforms:** Intel Macs are not supported yet (Apple silicon macOS 12.3+
  is signed, notarized and self-updating).

## Planned work

- Optional modern rendering path beside OpenGL (Metal, Direct3D/Vulkan class
  hardware) after game parity work completes.
- Galactic Conquest, single-player campaigns and Battlefront II split screen.
- First-person vehicle cockpits, Intel Mac builds, signed Windows installers,
  SteamCMD server acquisition, server-data bundles, TURN over TCP/TLS, and
  leaderboards.

## Deeper guides

- [README](../README.md): overview, map list and getting started
- [Mods](MODS.md) and [mod internals](mods-internals.md): add-on maps, replacement mods, archive formats and online Get and join
- [Mission script runtime (`rust/bfe-script`)](scripts.md): pure-Rust Lua 5.0.3 VM, bytecode verifier and safety limits
- [Multiplayer design](../MULTIPLAYER.md) and [dedicated server (`bfeserver`)](native-server.md)
- [Audio](audio.md), [rendering](rendering.md), [controllers](controllers.md) and [parity](parity.md)
