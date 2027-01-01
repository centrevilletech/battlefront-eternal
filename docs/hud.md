# Battle HUD

`bfe-render::hud_model::HudModel` owns the battle HUD's display state and
geometry. `bfe-render::interface` supplies retained quad batches, transforms,
bitmap fonts and stack number labels. Native hosts use both modules directly.
The `bfe-render::hud` pass consumes the resulting vertices and ordered
texture/mask draw records with its Rust-owned program.

## Text in every language

The games' bitmap fonts hold ASCII and the Western European letters.
`interface::Font::complete` puts our own typefaces behind one: Saira for the
other Latin letters, Exo 2 for Cyrillic, Chakra Petch for Thai and Noto Sans CJK
for Han, kana and Hangul. They take the height of the game's capitals, its
baseline and, for Latin and Cyrillic, its width. The HUD switches alphabetic
words to the bundled face when the game lacks a required letter beyond Latin-1.
For Polish and Turkish it checks the language's letters even in words spelled
with ASCII alone. Names and chat may use these scripts in every language.

`bfe-text` draws a glyph when a text first needs it, at the size it is shown,
into one 2048 × 2048 single-channel texture. Renderers copy only the rows that
changed. When the texture is full, the shelves that no text used for the longest
time are emptied for new glyphs; letters on the screen keep their places. If one
frame asks for more than fits, its remaining letters use a reserved strip at a
smaller size, and the atlas starts afresh in the next frame. Reusing cached glyphs
and line breaks with a retained HUD batch avoids allocations. Blank glyphs use a
separate cache of up to 512 entries. Slint scans the CJK collection
(`resources/fonts/noto-sans-cjk.ttc`) during setup. The HUD maps it on demand.

Names and chat may hold anything. A letter keeps at most two different visible
marks, which is what Vietnamese and Thai need, and none reaches further than Thai's own
tones, so a pile of marks stays in its line. Writing direction controls and zero-width characters draw nothing. A
character without a glyph, also because the CJK file is missing or damaged, draws
the game font's replacement character or a question mark. The log names the file
once.

Rules for new text:

- Measure with the font that draws: `Font::width`, `Font::reader` for single
  letters of a text, and `bfe_text::width` for the page labels.
- Wrap with `bfe_text::breaks` or `bfe_text::words`. Thai has no spaces between
  words, and Chinese and Japanese may not start a line with a closing mark.
- Use `bfe_text::upper` and `bfe_text::lower` for display text, or
  `bfe_text::upper_char` and `bfe_text::lower_char` for individual letters.
  For menu button titles use `bfe_ui::format_label`. Keep dictionary keys
  independent of the display language with `to_uppercase`.
- A letter and its marks are one picture (`bfe_text::cluster`); never draw half.

`tools/prepare-page-font.py` prepares the typefaces from their official releases
and checks each download. With `BFE_SAVE_PICTURES=<folder>`, the tests
`both_huds_have_every_letter_of_every_language` (client, with
`BFE_HUD_LIBRARIES`) and `every_language_is_drawn_in_our_own_fonts` (`bfe-ui`)
save a sample line of each language.

The client writes scalar game facts into a reusable generated input block. Its
schema is `rust/sim/schema/hud.json`; `cargo xtask schema` generates the
standalone layouts in `rust/sim` and `hud_model/layout.rs`. Weapon,
entity, objective, objective-count, team and state rows use numeric asset/text handles.
Fonts and their glyph pages are registered once. The block length is checked
when the host attaches. Input publication writes changed scalar values only.

`hud_model_update` consumes latest-value state rows and advances visual clocks
and radar discovery. `hud_model_build` consumes state received since that update
and generates the drawn groups without advancing time. Health, secondary/hull
bars, supply, enemy health, stats, banners and squad state overwrite retained
rows instead of adding one command per preview call. Changed health/hull and
stat samples also enter `hud_model_observe`: their intermediate losses/direction
are transition feedback even if the final bar value repeats. Unchanged samples
stay local; observations are consumed immediately without storage. Messages, kills, hits,
damage, shots and map toggles enter `hud_model_event` immediately, including
during loading. There is no event queue whose capacity depends on frame rate.
The native feed keeps the original newest five lines; hits accumulate and radar
shot windows update in place.
The host supplies weapon lock and objective progress; the HUD never advances
simulation or chooses gameplay targets.

Radar eligibility, living counts, sensors, shot flashes and discovery decay use
authoritative positions. Map markers use the current visual positions and hull
quaternions at draw time. A visual interpolation cannot reveal an enemy outside
its authoritative sensor range. Numeric identity and generation retain discovery
within a life and reset it on reuse. Host slots are reclaimed after an absent
update, so entity lifetime churn cannot exhaust a battle-long ID counter.
Definitions cache parsed map/sensor numbers at first observation, and team
relationship, locals, tickets and living tables are supplied once per update.
Oversized source/objective lists clip in source order; art and quad exhaustion
skip excess drawing rather than abort a frame. The radar retains its original
450-candidate limit. Buffers are allocated before frames; native
fixtures cover the complete update/build path with an allocation counter.

Battle HUD output is copied directly between Rust model and render buffers.
The model lives outside the GPU renderer, preserving clocks, messages,
fonts and radar state during context reconstruction. Restored resource handles
keep their logical IDs and force a full GPU upload before the next HUD draw.

## Battlefront II definitions

The installed `ingame.lvl` supplies the transform tree and one element tree per split-screen player count. The single-player viewport describes bars, anchors, map templates, text, equipment bindings and script events. The three-player tree contains only a mask. Split-screen rendering is pending. [Interface formats](formats-2005-interface.md)

## Verification

```sh
cargo test --locked -p bfe-render
```

## Battlefront II battle screens

The developer example selects the 2005 battle screens for a recorded map. Local Space Assault also selects these screens when the player boards a fighter. The 2005 interface reads its viewport, colour ramps, equipment art, fonts and localized captions from the prepared family root. A 2005 battle deploys through the spawn launcher both games share ([spawn-screen.md](spawn-screen.md)); the combat instruments stay hidden while the player chooses.

In Classic the 2005 message list is the original's: chat, kill messages and notices share its eight rows in the order they came, so a burst of kills pushes chat off, and a long line loses its first rows. Classic here is the AIMING RETICLE setting (`reticleEffects`), the 2005 HUD's only Classic and Enhanced choice.

In Enhanced chat has six rows of its own under the kill list, beside the jetpack bar and above the statistics, so kills never take a message away before its fifteen seconds are over. The kill list keeps the original's place and rows, all of them while nobody has spoken. Where a mod's list leaves no room under it, chat goes above it, or takes the last rows of the list. Rows that would cover a statistics icon, the small map or a jetpack bar further in are left out. A message too long for the rows left keeps its beginning, with the sender, and ends in "...". The line being typed, the warning on leaving the battlefield and the newest kill always keep room in the draw buffer. In a headset the two share one panel of eight rows: chat takes up to four at the top, with kills or without, and kills take the rest.

Received messages keep the Battlefront II HUD font on the spawn screen, pause menu and scoreboard. The page layer draws them after the backdrop blur using the same glyph coverage, colors and tick deadlines as gameplay. The scoreboard limits wrapping to the strip beside its title. Battlefront I and mods without a usable mission font atlas use the shared chat box.

On the Battlefront II spawn screen, messages wrap in the preview column below the turn hint, clear of the class cards. If the wave clock would overlap them, it fits below the messages and above the class name. A narrow window can use the space to the left of the team emblem instead. The scrolling draft uses the page font so the caret stays in view.

While a server waits to start, both games keep chat clear of the waiting line on Select Soldier. After Spawn closes the page, the newest messages and draft sit at the top left above the wave clock. If the last start notice is still visible when the clock appears, it sits below the clock.

Each draw borrows a battle observation from the recording. Health, stamina, map contacts, target bounds and equipment energy interpolate between adjacent 60 Hz samples. Deadlines and message expiry use simulation ticks. The observation supplies team scores, victory conditions, hero health and message audiences. A roster hero uses the ordinary health bar. A hero awarded during play uses the hero meter. Developers can drive the interface with a recorded sequence while the 2005 family is unavailable in the player menu.

An awarded hero spends health over time. This alone leaves the screen clear. Online, the HUD measures that drain between the ticks that supplied the soldier’s health. Confirmed hits and the fade of the red edges follow the battle clock, even while the next health update is in transit.

The Battlefront (2004) scoreboard moves the shared chat box to the strip above its board ([scoreboard.md](scoreboard.md)).

The player list key opens the battle's boards, drawn in the selected look like the 2004 game's themed scoreboard, with the 2005 game's own elements: Team Stats (player points, kills, deaths and flags under the game's column pictures, each team's emblem and headline figure, and the awards), Personal Stats, and in a network battle the player list (name, team, kills and ping). The end of a battle shows them on black after the end display. The local Battlefront II scoreboard keeps the connected player’s profile name and team through death and redeployment. That player appears on the opening score page. In multiplayer, the player list, scoreboard, name tags and kill feed keep human player names through hero changes. Bots playing heroes use the localized hero name. Hero Assault scores each character by the points its mission adds to the killer’s team during the death callback. Team changes outside a death callback have no personal recipient.

With the Enhanced reticle, a mounted weapon that runs on heat alone shows its heat without a refire countdown between shots less than 0.45 seconds apart. Overheating and reloading still show their gauges. Classic follows the weapon's `DisplayRefire` setting at any firing rate.

A pilot sees hull, throttle, boost and the two current vehicle weapons. A fixed gun uses its own hull, equipment and target. Lock acquisition fills under the projected bracket. The Space Assault display groups the mission's ordered system icons by team, showing hull, optional shields and destruction. It appears online too, from the match records. A system the mission links to another adds its health to that one's icon, as in the 2005 game, and has no icon of its own. When a pilot can land or take off, the vehicle observation supplies the action text. The screen adds the current primary starfighter binding in the selected language. Clearing that binding leaves the action text visible.

In Battlefront II Instant Action, a soldier in reach of a friendly landed starfighter can get the vehicle entry hint in Classic and Enhanced. The hint uses the infantry Use key or controller button. It follows the usual tooltip delay and repeat limit, and fades when the player boards. A nearby gun terminal that takes the same press has priority over the craft.

In Battlefront II one-flag battles, the carrier sees “Take the flag to the enemy base” on the ground or “Take the flag to the marked zone” in Space. The instruction gets eight seconds on the tooltip strip. Time spent in menus, looking at the scoreboard or reading a higher-priority prompt does not count. Control hints resume afterward. The instruction, triangle and cockpit radar crop require Enhanced under AIMING RETICLE. Classic keeps the original small-map marker.

A gold triangle marks the scoring zone. When it is off screen, the triangle points to it from the screen edge and moves inward to clear a lock indicator, the small map or the flag and score icons. On the small map, a distant marker stays on the rim. In one-flag Space battles the cockpit radar crops the longer axis of a rectangular view to keep distances and directions consistent. The full map stays unchanged. A headset shows the triangle only when the zone is in view.

The cue requires exactly one region marked by the mission script for the carrier’s team. In Space the script can mark a building inside the zone. The building must lie in a single active region other than the flag’s home. The HUD reads this from the local battle or the server’s mission records. Online, only the carrier sees the new marker. Existing Instant Action map markers remain visible. Dropping the flag, scoring or dying clears the cue. Scoring rules and two-flag battles stay unchanged.

GAMEPLAY TOOLTIPS in GAME OPTIONS switches off the control hints of both games: Battlefront II's tooltip strip (controls, boarding, changing unit, taking off and landing), and Battlefront's take-off, landing and change-unit line. Warnings (a blocked path, too fast to land, no landing zone, the flight ceiling, leaving the battlefield), objectives, mission messages and the hero offer always show. Switching the option off starts Battlefront II's hints over, and none counts as shown while it is off. Battlefront's line has no such count: it shows again while its situation lasts.

KILL FEED in GAME OPTIONS (`killFeed`, ALL by default) lets players choose MY KILLS AND DEATHS to show only kill messages they take part in: their own kills (on foot, in a vehicle or turret, by mine or as a hero), deaths, suicides and deaths by scenery. A kill by something the player left behind counts while his old body still lies there; after that the kill messages of neither game carry who made the kill, so ALL lists it without a killer or not at all, and MY KILLS AND DEATHS does not list it. Kills between bots (including AI heroes) and other players' kills are hidden in both games, in Instant Action and online. Chat, objectives, command post captures and mission notices always show. The choice applies at once: Battlefront II filters the retained notice list on the spot (and keeps a burst of bot kills from pushing out earlier own kills or mission notices), while Battlefront immediately clears non-local kill lines already on screen.

CHAT DURATION in GAME OPTIONS (`chatDuration`, STANDARD by default) at 30 SECONDS keeps the players' global and team chat for thirty seconds, in the message list and in the shared chat box. STANDARD is the Battlefront II list's own fifteen seconds and the shared box's twelve. Kill messages, notices and server announcements keep those times at either choice, and a line fades in and out as before. The log still holds the eight newest lines, so further messages can end one sooner. In Classic a burst of kills still pushes chat off the shared rows; lines whose time is not over return when the kills leave.

The `battle_screens` example accepts a prepared root, a JSON observation sequence, a locale, a framebuffer size and an output directory. It uses the saved Battlefront II bindings for the displayed keys, with a fixed interpolation fraction. After a binding edit, call `Presentation::apply_bindings` with the updated interface settings before drawing again. Its recording adapter borrows mission rosters and observations from the input document. On Linux it writes the GPU framebuffer directly to PNG.

In a vehicle the system icons are accompanied by the selected team's system names and hull percentages. Targeting a friendly ship switches the readout to that team. Destroyed components remain in their mission slots at zero hull. Mission objectives wrap at the current font's measured width. Only whole system rows that fit between the objectives, timers and lower target instruments are shown.

In Battlefront II, a command post with `MapScale` set to zero stays off the small and expanded maps. The spawn map omits hidden auxiliary spawns and keeps deployment choices for the two player teams. A post can still appear without a number when its `HUDIndexDisplay` is off. The expanded map of a shipped battle prints the game's own numbers: the post's HUD index, or its place in the mission counted from zero. On added maps, a post without a positive HUD index takes the lowest free number in mission order, the expanded map and numbered captions use the same number, and deployment captions and capture messages use the post's display name or its localized place name when available.

On the Battlefront II minimap and expanded map, a command post pulses toward the colour of the team neutralizing or capturing it once a second. An interrupted capture can leave a partly filled gauge. The warning stops while nobody is moving the gauge.

Battlefront II uses the mission's `mapbounds` box to place the map picture. Without that box, the map centres on the extent of the placed command posts and adds 100 metres at each end of the longer axis to make a square.

When the mission requests a half turn of the map picture with `SetMapNorthAngle(180)`, deployment and both in-game maps share the turned picture. The marker coordinates and headings stay in world space.

The small map stays centred on the player and turns with their heading. Terrain, contacts and the north mark turn together under the upright field-of-view cone. Up to 128 contacts inside the circle are drawn. Headings interpolate along the shortest arc. An equipment name appears on a change of slot and fades on the viewport's schedule. An empty round count uses the unlimited-ammunition mesh. The recording can supply an image for equipment without a dedicated HUD icon. The example uploads that image. A model silhouette must already have been projected when the recording was prepared.

During play the reticle, target, gauges, radar, system grid and scores have first claim on the overlay batch. Up to four objectives share twelve text rows. Each visible objective gets a line before any continuation uses the draw budget. Up to three timers follow, with the countdown reserved before the label. The named system readout and the four most recent visible notices share the remaining space. Labels shrink to a nine-pixel minimum before shortening. Narrow strokes align with device pixels in small windows. The draw reports the number of omitted glyph layers and quads when it reaches a presentation budget.

### The end countdown

While one side holds every command post in Conquest, its players see **Victory in** and the other side **Defeat in**, with the seconds left. Taking a post back removes the countdown, and the next complete hold starts it over. In Battlefront it is the clock of the side without a post, drawn under the reinforcements. The server's flag for the losing side is the same for every player, so the client finds the player's side by its clock. In Battlefront II it is the timer the mission sets, drawn by the game's own victory and defeat groups at the right edge. If the mission also shows an objective clock, the countdown moves down one line to make room. The spawn page shows the same countdown in both games.

### Hero Assault observations

After a completed simulation tick, call `BattleView::for_hero_assault` with the tick, phase, local player and team, map caption and texture, both team records and the admitted spawn choices. Attach the borrowed contacts, active objectives, selected timer, unexpired notices and scoreboard rows. Publish these together so every display frame sees one complete observation.

`Body::from_infantry` takes two fixed-tick samples, health and stamina limits, the hero role, selected slots and reticle. Interpolation begins anew on a different match, slab lease or gameplay generation, or across a missing tick. Keep the equipment change tick until the selected weapon changes. A recorded result can coexist with the last living body. Use the authority's deployment phase to decide when to open spawn selection.

A runnable example assembles spawn-phase, play and result views from plain values, including an audience-specific message, a kill, a signed stamina value and an active timer. Run `cargo run -p bfe-battle-ui --example hero_battle_view` in the Rust workspace. [Example source](../rust/bfe-battle-ui/examples/hero_battle_view.rs)

### Local Space Assault instruments

The developer Space Assault start opens the selected family's prepared battle
screen at admission. A pilot or transport gunner sees the occupied craft's
hull, airspeed and boost energy, the selected equipment on each seat channel,
and any acquired target. Heat and finite clips come from the mounted weapon.
The radar and large map place living fighters on the prepared world chart
using its map-bounds region. Without a chart they use the playable bounds.
Friendly fighters and neutral ships show up throughout the chart. Empty
fighters are neutral grey, while command transports keep their team.
An enemy appears within the viewer's close scan or forward
view cone, or when its weapons fire within their reveal range. Altitude
counts toward distance. The fighter's `MapViewMin` extends its forward scan.
Flag markers and ship systems remain independent of fighter detection. The
mission supplies team points, their visibility and the target score. Gauges and
projected target bounds interpolate consecutive observations of the same life.
The pilot's landing permission displays the current starfighter binding over
an eligible pad. Each marked critical system keeps its place in the mission's
registration order for its team. The current building life supplies its hull
percentage, shield and destroyed state. When the system grid shares the
radar's corner, it moves below the chart so the pilot can still see contacts.
Leaving the seat removes the instrument panel.
