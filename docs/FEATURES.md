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
| **Instant Action missions and modes** | Yes (all 30 Conquest battles across both eras) | Yes (all 89 Instant Action missions: Conquest, 2-flag CTF, 1-flag CTF, Hunt, XL, Hero Assault, Space Assault) |
| **Heroes and villains** | Yes (AI heroes as in the 2004 game, with melee combat) | Yes (playable heroes and villains, lightsaber combos, blocking, bolt deflection, thrown saber, Force powers) |
| **Vehicles** | Yes (speeders, hover tanks, walkers, command walkers, turrets, atmospheric starfighters, snowspeeder tow cable, mobile spawn points) | Yes (hovers, walkers, ground flyers, turrets, starfighters, bombers, gunships, energy boost, hull weak spots) |
| **Space battles** | Not in the 2004 game (atmospheric starfighters on ground maps: Yes) | Yes (all 6 Space maps: capital ship hangars, takeoff/landing, boarding, destructible shields and ship systems, Space Assault and 1-flag CTF) |
| **Online player count** | Yes (up to 64 players, 32 a side, 60 Hz server-authoritative encrypted UDP) | Yes (up to 64 players, 32 a side, 60 Hz server-authoritative encrypted UDP; mixed 2004/2005 server playlists) |
| **Dedicated server** | Yes (`bfeserver`: headless Linux x64 and ARM64 with no GPU, systemd, Docker, LinuxGSM, or in-app hosting; prepares data directly from your game copy) | Yes (`bfeserver`: headless Linux x64 and ARM64 with no GPU, systemd, Docker, or in-app hosting; prepares data from your game copy or copied `swbf2/.content`) |
| **Networking and discovery** | Yes (server browser with measured ping, LAN, direct connect, NAT hole punching, TURN relay fallback, IPv4 and IPv6, no account required) | Yes (same server browser, LAN, direct connect, NAT hole punching, TURN relay fallback, IPv4 and IPv6; players without 2005 sit out 2005 rounds) |
| **Bots** | Yes (fill empty slots offline and online; Classic AI and Enhanced AI) | Yes (fill empty slots offline and online; goal-driven bots for Conquest, CTF, Hunt, XL, Hero Assault and Space Assault) |
| **Mods: add-on maps** | Yes (built-in MODS manager, `addme.script` + `Data/_LVL_PC`, folders, ZIP, 7z and RAR, one-switch Classic Only, online Get and join) | Yes (built-in MODS manager, `addme.script` + `data/_lvl_pc`, folders, ZIP, 7z and RAR, one-switch Classic Only, online Get and join) |
| **Mods: replacement mods** | Yes (sides, sounds, HUD/interface art, loading screens, worlds, scripts; explicit load order and conflict reporting; `modsDir` and `allowClientMods` on servers) | Yes (sides, `fpm/`, sounds, HUD/interface art, loading screens, worlds, scripts; explicit load order and conflict reporting; `modsDir` and `allowClientMods` on servers) |
| **Mods: Lua mission scripts** | Yes (compiled Lua 4.0 `addme.script` and `mission.lvl` read at preparation; battles run on engine Conquest rules) | Yes (compiled Lua 5.0 mission scripts run at runtime in `rust/bfe-script`, a pure-Rust, sandboxed, deterministic Lua 5.0.3 VM. Instant Action reads the Unofficial v1.3 Patch mission lists, including custom eras and modes.) |
| **Replays** | Yes (record Instant Action and online matches, `.bfereplay` library, pause, 0.25x to 8x speed, keyframe seek) | Yes (record Instant Action and online matches, `.bfereplay` library, pause, 0.25x to 8x speed, keyframe seek) |
| **Spectating** | Yes (chase camera, free flight, battlefield map; up to 8 dedicated server spectator slots with operator camera policy) | Yes (chase camera, free flight, battlefield map; up to 8 dedicated server spectator slots with operator camera policy) |
| **Controllers** | Yes (Xbox, PlayStation, Switch Pro and most pads; 2004 console default layout, per-seat rebinding, prompts, aim assist) | Yes (Xbox, PlayStation, Switch Pro and most pads; 2005 console default layout, per-seat rebinding, prompts, aim assist) |
| **[Touch screens](controllers.md#touch-screens)** | Yes, in battle only (Windows and Linux; on-screen stick, drag to look and action buttons; not tried on real touch hardware yet) | Yes, in battle only (Windows and Linux; on-screen stick, drag to look and action buttons; not tried on real touch hardware yet) |
| **Platforms** | Yes (Windows 10/11 x64, Linux x64 and ARM64, macOS on Apple silicon; self-updating) | Yes (Windows 10/11 x64, Linux x64 and ARM64, macOS on Apple silicon; self-updating) |
| **Renderer** | Yes (OpenGL ES 3.0 / OpenGL 3.3, Classic and Enhanced visuals, cascaded shadows, reflective water, weather, bloom, FOV sliders, 4 quality presets; experimental opt-in [wgpu renderer](modern-renderer.md) on Vulkan, Metal and seated OpenXR) | Yes (OpenGL ES 3.0 / OpenGL 3.3, Light Bloom, Enhanced engine exhaust, rockets and lightsabers, FOV sliders, 4 quality presets; experimental opt-in [wgpu renderer](modern-renderer.md) on Vulkan, Metal and seated OpenXR) |
| **Sound** | Yes (48 kHz Rust mixer; Classic exact mix and Enhanced spatial stage up to 7.1.4 and binaural headphones, room acoustics, optional sample upscaling) | Yes (48 kHz Rust mixer; Classic 2005 mix and Enhanced spatial stage up to 7.1.4 and binaural headphones; some mission sounds still missing) |
| **Content packs (`.bfepack`)** | Yes (export/import prepared library in one verified ZIP64 pack; `bfepack` CLI and library) | Yes (export/import prepared library alone or combined with 2004 in one verified ZIP64 pack; `bfepack` CLI and library) |
| **Galactic Conquest and campaigns** | Planned (Historical Campaign and Galactic Conquest) | Planned (Rise of the Empire campaign and Galactic Conquest) |
| **Split screen** | Not in the 2004 PC game | Planned |
| **Licence** | GPL-3.0-only (open source; players supply their own game files) | GPL-3.0-only (open source; players supply their own game files) |
| **Language** | Rust (native engine, client, server, Lua 5.0 VM, audio, Bink decoder, RAR reader) with Python 3 preparation tools | Rust (native engine, client, server, Lua 5.0 VM, audio, Bink decoder, RAR reader) with Python 3 preparation tools |

## Known gaps

- **Battlefront II bots and audio:** bots still stand around more on some
  maps (about half the time in 15-minute bot battles of Naboo's Conquest,
  about 40% on Jabba's Palace, about a third on Mustafar and Tantive IV); no
  hour-long bot battle of 2-flag CTF on Mygeeto reached the five captures that
  end it, and in Space 1-flag CTF bot battles the bots never captured the flag;
  human players can capture flags on every CTF map. Some 2005 mission sounds
  are still unresolved.
- **Mods:** Battlefront Eternal never runs installers or loads injected
  libraries. It draws its own menus, so replacement menu screens and
  controls have no effect. Some v1.3 missions need scripting functions
  that the engine has yet to implement.
- **Platforms:** Intel Macs are not supported yet (Apple silicon macOS 12.3+
  is signed, notarized and self-updating).

## Planned work

- Take the experimental [wgpu renderer](modern-renderer.md) out of experimental:
  wider hardware and headset testing, and the remaining map and effect coverage.
- Galactic Conquest, single-player campaigns and Battlefront II split screen.
- Intel Mac builds, signed Windows installers,
  SteamCMD server acquisition, server-data bundles, TURN over TCP/TLS, and
  leaderboards.

## Deeper guides

- [README](../README.md): overview, map list and getting started
- [Mods](MODS.md) and [mod internals](mods-internals.md): add-on maps, replacement mods, archive formats and online Get and join
- [Mission script runtime (`rust/bfe-script`)](scripts.md): pure-Rust Lua 5.0.3 VM, bytecode verifier and safety limits
- [Multiplayer design](../MULTIPLAYER.md) and [dedicated server (`bfeserver`)](native-server.md)
- [Audio](audio.md), [rendering](rendering.md), [controllers](controllers.md) and [parity](parity.md)
