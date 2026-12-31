# Classic AI HUD

`bfe-render::hud_model` owns radar visibility, HUD relationship colours, hit
feedback, messages, stats and geometry, from the client's game facts and
semantic commands. `rust/bfe-presentation` (`ordnance::network`) keeps the
gameplay target queries the client uses. [Battle HUD](hud.md) describes the generated
boundary and native/shared interface modules.

## Runtime API

Call `hud.setUnits(registry, context)` before `hud.update`. The registry may
also be an array. Context has:

- `viewer`: the human soldier; `viewerTeam` defaults to its team.
- `controllable`: the current vehicle, turret or remote droid, otherwise the
  viewer. Its position and `ScanningRange` control radar sensors.
- `relation(a, b)`: registry relationship, +1 friendly / 0 neutral / -1 enemy.
- `easy`: whether the difficulty is Easy.
- `tickets(team)`: remaining reinforcements.
- `objects`: optional additional vehicle/turret objects, deduplicated against
  the registry. `classDef.settings` and `def.settings` are supported.
- `living(team)`: optional foreign living count; normally computed by Rust.

`hud.update(dt, posts, player, battle)` advances all presentation timers and
the radar. Its existing `player.position/yaw` specify the map centre and
orientation. Call once per simulation interval, including frames with no
shot events; rendering does not advance timers.

`hud.noteShot(unit, weaponOrDefinition)` records each actual shot, including
mounted weapons against their vehicle/turret registry entry. Each shot's
flash falls from white during its `ShotDelay`, with a one-frame minimum;
the strongest active flash wins. The shot immediately reveals the icon so
short shot windows survive a slower render frame. Visibility memory is
discarded when a pooled unit's generation changes.

`findReticleTarget({origin, dir, units, weapon, viewer, relation, los, range})`
returns null or `{unit, point, lockable, score, distance}`. `weapon` accepts
a Weapon or its definition. `los(origin, point, viewer, candidate)` must
test terrain/buildings and ignore the endpoints' own geometry; the caller
supplies the world's collision adapter. Direction is normalized locally.
No unit or input vector is mutated. `range` overrides the definition range.

After projection/selection each frame:

- `hud.setReticleTarget(relationOrNull, markerOrNull)`: relation can be the
  numeric registry value or `friendly/enemy/neutral/locals`. The optional
  lock marker is `{x, y, progress}` in screen anchors (0..1), with lock
  progress 0..1 supplied by the caller. It draws only for `LockOffAngle > 0`.
- `hud.enemyHealth(enemyOrNull)`: a living enemy refreshes a health/icon
  snapshot. Null stops refreshing; the last snapshot fades over two seconds.
  Call only for hostile selections. A recycled unit cannot change the faded
  snapshot.
- `hud.hit(victimRelation)`: once per successful player-inflicted damage
  event, including blasts and mounted shots; adds 0.5 s to that relation's
  hit-ring slot. This is feedback, not hit detection.
- `hud.killMessage({killer, victim, relationToViewer})`: once at death. Feed
  units, not weak refs or Characters, and normalize the legacy `"player"`
  attacker to the player's unit. Use `radarRelation` for yellow local-team
  messages. Localization falls back to built-in English strings.
- `hud.stats({kills, teamkills, deaths, captures})`: supply the human
  Character's cumulative stats every update. The initial sample is quiet;
  later changes show a three-second popup. Kills display `kills-2*teamkills`.
- Battlefront II shows the issuing player a single message for an accepted
  squad order, such as FOLLOW ME or MOVE OUT. The player's call and the
  soldier's reply use the class voice events for that order.
- Battlefront (2004) calls `hud.squadCommand(kind)` after an order is spoken. It names one of twelve
  lines (`SQUAD_LABELS`), four to a menu in the order up, down, right, left:
  on foot MOVE OUT/HOLD POSITION/FOLLOW ME/AT EASE, in a vehicle PILE IN and
  EVERYONE OUT (right and left only), at a gun ALL CLEAR/HOLD HER STEADY/HOP
  IN/BAIL OUT. The menu that holds the line shows for two seconds with that
  line lit. Lines come from `game.squadcommand.{field,driver,gunner}.*` where
  the prepared strings hold them, else in English.

The new preloaded common textures are `troop_icon`, `hit_indicator`,
`stats_kills`, `stats_deaths`, and `stats_cpp`. Vehicle/health icons are
resolved by the ordinary texture callback. The teamkill localization key is
`game.infomsg.teamkill`. Extracted files remain ignored; no retail data is
included here. Missing stat icons use compact K/D/CP text.

## Behavior

Radar icons use 6 times MapScale HUD units, face with their unit, and hide
beyond the 125 m minimap range; only posts pin to the edge. The large map
does not rotate. Up to 450 eligible units and 64 sensors are considered.
Directional art points up, while world +Z maps down, so its battlefield
rotation is `PI - yaw`; the minimap also applies the map's rotation.
Vehicle markers follow the hull rather than the driver's weapon aim.
Aircraft headings project the simulation quaternion's +Z nose onto the
map, retaining the last horizontal heading while the nose is vertical.
The same orientation rules apply to fallback vehicles and the spawn map.
Seated soldiers, removed pool entries and unspawned units are hidden;
corpses blend halfway toward (64,64,64). Friendly, enemy, neutral and local
colours are (32,223,32), (223,32,32), (192,192,192), (223,223,32).

In a 2004 battle a vehicle's icon follows its crew. It takes the relation of
its first occupied seat's team, both for its colour and for whether it shows,
so a hull taken from the other side reads as its new crew's. With nobody
aboard it is neutral, and the team it spawned for still decides whether it
shows: an empty enemy vehicle needs a sensor, as a crewed one does. Each man's
seat is read from his live record or the newest tick that has arrived whole,
whichever is newer (`Receiver::leases`): a part overtaken by the next tick's is
never shown live, and the server does not send it again. The same reading takes
his own icon off the map while he sits in something.

A hull is discovered anew whenever someone boards it empty or it changes hands,
and so is every hull when the player changes sides. One whose crew gets out is
still the hull he found, and fades on. Its fade and earlier flashes belong to
the crew that held it, so an enemy who takes our empty vehicle unseen is not on
the map until a sensor, a shot, Easy or few tickets shows it. A shot's record
may come up to 120 ticks late. It flashes the hull only if the shooter's team
still holds it, and fired after the player joined his side and after the last
tick known to be before the present crew, or before the last one if the hull is
empty (`Hull::before`). One that comes before the record of its crew's boarding
still counts as theirs. Every tick is read once when it has come whole,
drawn or not and however late (`Session::completed_since`). One in which the
other side held the hull, or it stood empty, therefore ends an earlier crew's
fade, flashes and late shots even if the next crew is of the same side, whose
hull it was. If that tick comes late, a shot or a sensor that has shown the hull
since (`Hull::shown`) was of the crew after it, and its fade stays.

A command vehicle is a post, crewed or not. It belongs to the last team to
board it, and to the team it spawned for before that, until another hull
replaces it (`refresh_pad` in `sim/src/battle/mobile.rs`). Its icon, its pin on
the spawn map and the message for its loss follow that owner. The hull's
record keeps only the team it spawned for, so the client remembers the owner
from the crews it sees. The server's list of the posts the player may spawn at
corrects it while the vehicle is empty: a listed one is the player's, and one
left out is the other army's. The list and the vehicle are read together from
the newest whole tick it was alive in, so a list sent once and not again still
counts, and a vehicle destroyed since is still the loss of whoever held it: of
its last crew in a whole tick, if one came after the crew last drawn. A
list is up to five ticks older than its tick, so the vehicle must have been
empty for longer. A player who joins late therefore sees an empty captured one
under the team it spawned for during his first six ticks or so. The list cannot
settle a command vehicle class without spawn points, and it is empty once the
battle is decided. In those two cases an owner from before the player joined
stays unknown until someone boards.

The health panel shows who is aboard in any vehicle seat, armed or not.

Visibility checks friendship, reinforcements no greater than live non-hero
soldiers, then Easy difficulty. Otherwise a sensor or a shot reveals the
unit, with alpha falling by 32/255 per second. Sensors require strictly
inside a scan circle; a same-team transmitter must reach the controlled
object before it contributes a circle. The map draws posts, units, post
flashes, labels, then the player.

The reticle considers up to 300 live candidates in range, allowing
off-axis distance `d <= r + t*LockOnAngleRadians`. It ranks `16*d*d+t`. In 2004
battles soldiers are met before hulls and a target that cannot be locked wins on a
lower score, unless a lockable one already leads; in 2005 battles valid lockable
targets take priority. Target relation/category masks
reuse the Classic weapon module. An ineligible lock target may still colour
the reticle. Friendly is green, hostile (including locals) red, everything
else blue; weapon dimming is retained. A lock marker has a circle and a
diamond shrinking from 32 to 8 units. No target name is displayed.

Hit slots decay by one second per second. Their intensities are
`e/f/n=min(10*time,1)`, `m=max(e,f,n)`, and the ring RGBA is
`(32+192*e/m,32+192*f/m,32+192*n/m,128*m)`; zero intensity draws nothing.

The feed is limited to deaths of humans or kills by humans/heroes. It
distinguishes uncredited death, suicide, same-team kill and ordinary kill.
AI Character names persist through death; five messages last ten seconds.
Enemy health lasts two seconds after losing selection. A stat row's icon
and number flash yellow when it increases or red when it decreases:
independent one-second timers hold the colour for half a second, then blend
back over the remaining half to the popup's resting white at alpha 64. Its
layout is in [scoreboard.md](scoreboard.md#the-stat-popup). Squad commands
show all four labels, selected full opacity and others half, fading over two
seconds.

Capture credit is broader than capture contribution. At a successful
capture the game revisits the same CaptureRegion query (64 entries maximum)
and awards one capture to each living entity with a Controllable and a
Character. That award loop does not repeat the team, CapturePosts or
seated-state gates used to count contributors. The award updates the current
team's 16-bit counter, and the popup reads the same counters. The simulation
owns the credit; the HUD only observes the Character counter.

## Provisional details

- Older side extracts lack MapTexture/MapScale. Only absent soldier fields
  fall back to `troop_icon`, scale 1.4 (droideka 1.6); an explicit empty
  MapTexture stays hidden. Fresh extraction should supply the game's own
  fields.
- The original game's reticle range depends on the last parsed OrdnanceName
  or LockOnRange. `ReticleRange` can carry that exact result; old extracts use
  projectile Velocity times LifeSpan, then LockOnRange. This gives the
  documented 120 m rifle range, but parse-order exceptions require new data.
- Target `box.half.length()` supplies the original game's half-diagonal when
  available; current unit adapters expose an enclosing sphere instead.
- ShotDelay approximates the original game's weapon shot-state window.
- Post-label size and the geometric lock-marker art are presentation
  approximations. The message stack moves up 76 HUD units
  while squad commands show, keeping simultaneous overlays legible.
  Lock progress is supplied by the integrator;
  HUD rendering does not establish projectile guidance or weapon locks.

## Validation

`cargo test --locked --workspace` covers the remaining gameplay relationship and target
queries. Native `bfe-render` tests cover radar sensor boundaries/transmitters,
life-generation resets, visual/authoritative position separation, heading poles,
health/stat/hit/message clocks, prompt selection, objective capture and frame
ordering. `rust/bfe-render/tests/hud_frame.rs` counts allocations across complete
non-empty update/build cycles, including death, layer and overlay frames.

Native damage and death notices are covered by `cargo test --locked --workspace`,
`cargo test --locked --workspace` and `cargo test --locked --workspace`. Those
fixtures exercise the owning unit/combat phase and feedback decoder without
installed game files.

`rust/bfe-render` (`hud_model`) supplies fixed-tick frozen-reference captures of
Rust-owned battle HUD presentation. Authoritative combat and capture-credit
rules remain covered by their simulation phase tests. See [Battle HUD](hud.md).
