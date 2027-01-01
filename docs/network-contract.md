# Engine network contract and server ABI

`rust/bfe-server` and `rust/bfe-client` share one frozen `NETWORK_CONTRACT`.
There is one required simulation revision, not independently negotiated features.

Protocol 5 runs on the native UDP transport, BFE-UDP/1 (`rust/bfe-transport`,
[native-udp-transport.md](native-udp-transport.md)). Both `bfeserver` and
`bfe-client` link `rust/bfe-transport` and `rust/sim` from the same workspace,
so a server and the clients of the same release speak the same wire. Both hellos
in the handshake carry `protocol`, `profile` and `simulation`; the server
refuses any difference with "Update required" before a `GameSession` exists, and
the client refuses a different server the same way. The transport lanes keep
their roles: `state` (unreliable datagrams, including `BNI1` input and
`BNS1`/`BNO1` snapshots, still at most 1,100 bytes), `events` and `bulk`
(independent ordered reliable streams).

The server validates its contract before creating or advertising a playable
world. Its readiness state carries the validated contract to the LAN listener,
master listing, transport hello and game session. Health checks (`/healthz`)
inspect the advertised contract as well as process liveness.

The current engine requires `bfe-sim-71`, adapter ABI 4, and own-player
correction schema 11. The server sends the verified entity registry followed by
a `snapshot-delta-v1` welcome and starts the shared snapshot publisher directly.
Local and remote worlds use the same records and the same snapshot codec
([snapshot-delta-design.md](snapshot-delta-design.md)).

The wire contract pins these interfaces between the client and the server:

- The `state`/`events`/`bulk` lane roles of BFE-UDP/1. Identities are proven
  inside its handshake.
- Unreliable input and snapshot datagrams of at most 1,100 bytes on the `state`
  lane. Input envelope magic `BNI1`; entities magic `BNS1` with the `uint32`
  snapshot tick at offset 6; own magic `BNO1`
  ([snapshot-delta-design.md](snapshot-delta-design.md)).
- Epoch 1 for a world lifetime, command/action/fire receipt semantics, and the
  message shapes used for registry, edge translation, joins, input (which
  carries the snapshot acknowledgement), snapshot publication and gameplay
  lifecycle.
- The simulation capture, codec, snapshot publisher and combat record shapes.

Every 2004 battle uses the 2004 fixed position box and u16 codes. A 2005
battle takes its box from its map and uses u24 positions when the box is wider
than the 2004 one. A larger box changes the absolute position width while
retaining the existing packet framing. A protocol 3 client would ignore the
wide position bit and read a wide datagram at the wrong offsets; protocol 4
admission refuses it before any datagram is sent. The codebook and rounding
rules are in [Snapshot and delta encoding](snapshot-delta-design.md), and
everything protocol 4 adds for the 2005 game is in
[Network contract for both games](network-two-games.md).

A server using [playlist scenarios](native-server.md#playlist-scenarios)
adds an optional `scenario` object to the existing reliable `match` event.
It holds only `displayName` and `label` strings, both optional. Joining
during the results screen gets the same object with the remaining delay.
An empty object requests the standard map name and rule summary. Plain
rotations without voting omit the object. Players still need matching simulation revisions.
Protocol 5 readers that ignore unknown fields continue to follow `query`
and `delayMs`. On a valid match event the client skips the caption if its
fields are malformed or the event exceeds 4 KiB. The usual message size
limit still applies. The existing `heroes` and
`limit` query fields carry the effective Battlefront II overrides. There
is no change to the handshake, match token, simulation or player input.

### Optional map votes

[Voting](native-server.md#voting-for-the-next-map) uses reliable, ordered
Events JSON. Both messages have a `type` and a `vote` object. Neither changes
admission, the simulation revision or any binary packet. Older readers
ignore unknown events and still follow the single `match` announcement.
Clients send nothing until they have received an offer and the player acts.

- `map-ballot` from the authority carries the current match token in
  `round`, a one-based `set`, milliseconds `left` and `counts`. The first
  update per connection and set includes `offer` with `cards`, optional
  `again`, `random` and remaining `refreshes`. Each card carries an entry
  `id`, a display-only battle query and `labels`. The nine `counts.votes`
  slots are six cards, Other Scenarios, Play Again and Random.
  `counts.yours` acknowledges only the recipient's choice. The server
  coalesces changes at 100 ms intervals. A set lasts up to six seconds.
  A client accepts up to sixty.
  Once every player NEXT would wait for has answered, the server reduces `left` to
  at most two seconds, even when abstentions leave the counts unchanged.
  The `match` event closes the poll and names the winner.
  Updates are bounded to 24 KiB. No images or voter lists cross the wire.
- `map-vote` from the player carries `round`, `set`, an increasing positive
  `serial` and `choice` (for example `{"entry":2}`, `"other"`, `"again"`,
  `"random"` or `"abstain"`). The server ignores commands over 256 bytes,
  unavailable choices, expired votes, old sets and superseded serials.
  Each vote belongs to its authenticated connection. The server selects
  the actual query and rules from its own rotation.

The [optional gameplay rules](native-server.md#optional-gameplay-rules) that
are on travel in the same query, one `<name>=1` each, in `/info`, the LAN reply,
the directory listing and the `match` event. None is written while off.
`padAimAssist` changes how a client turns right stick movement into a look
direction. The input format, prediction and server hit tests stay the same.
Preview 506 already reads this key, but requires a different
simulation revision. A 506 client and a 507 server, or the reverse, cannot
play together, whether the rule is on or off.

NEXT on the results adds one optional message each way on the reliable
`events` lane. After the `match` event of a battle that ended, and whenever the
count changes, the server sends each player
`{"type":"next-battle","match":TOKEN,"ready":1,"players":2,"counted":true,"pressed":false,"delayMs":9000,"loading":false}`:
how many of the players waited for are ready, whether this player is one of
them and has pressed, and whether the wait is over with the battle still
loading. A client offers NEXT only after it has had one. It answers
`{"type":"next-battle","match":TOKEN}`; the server ignores a press for any
other match, a repeated one, and one from a player it does not wait for. When
everyone is ready the server sends the same `match` event again with
`delayMs` 3000, which clients already take as a shorter wait. A client or
server without these messages ignores them, and changes battles on `match`
alone.

## Simulation revisions

Each revision is a mandatory contract change: clients that cannot run it must
update before joining.

**Flag bots after Preview 508.** From `bfe-sim-71`, Battlefront II flag bots
plan a carrier's way through rooms they turned back from before. In Enhanced
flag battles on the ground their routes leave out an open arc of the planning
graph that barriers shut, as at the gate on Mustafar. In Enhanced flag battles
bots try to step around walls without climbing raised rims, and soldiers can
jump ledges up to 1.25 m. This changes bot decisions on the host only. The wire layout is
unchanged.

**Fast rounds over water after Preview 508.** From `bfe-sim-71`, the host
checks for hits along the flight path up to the waterline. A round used to
stop in the water even when it crossed a target earlier in the same step.
This affects bullets, shells, rockets, missiles and fat rays in both games.
Battle results can change. The wire layout is unchanged.

**Reaching command posts after Preview 508.** In `bfe-sim-71`, Enhanced
Battlefront II soldiers walking to a distant post can follow the map's
route through a clear corridor when they find no way around a planning
barrier. They account for doors their approach will open. This can change
battle results and replay checkpoints. The wire layout stays the same.

**Capture the Flag region names after Preview 508.** In `bfe-sim-71`, in an
Enhanced Battlefront II Capture the Flag or One Flag battle, a mission script
and its bot goals may use a region's short name when the map supplies exactly
one matching `2flag_` name in two-flag play or `1flag_` name in one-flag play,
and a delivery callback for that region sees the short name. Exact names take
priority. Classic keeps the original game's whole-name lookup. Enhanced
battle results can change on missions whose scripts use short names. The
wire layout is unchanged.
**Ground vehicles and riders after Preview 507.** These changes affect
battle results. The wire layout stays the same.

- Battlefront II hovers and walkers read settings written after a debris
  section, including weapons, legs, cameras and the size bots use to find a path.
- In both games each spring lifts a hover before the next one meets the water.
  Once the hull stops sinking, the remaining springs apply no water drag.
  Only Battlefront II honors `FloatsOnWater 0`.
- Both games use the original defaults for omitted spring settings.
  This restores roll damping on the AAC-1.
- In both games the saddle carries the rider's root. The riding animation
  raises the hips, changing where the rider can be hit and where the body
  falls on death.

**Battlefront II ground guns after Preview 508.** Empty seats still use
the same world yaw and pitch fields. The host turns an unattended gun with
its hull and keeps the seat's aim on takeover. The first shot after a seat
change can therefore travel in a different direction.

**Orbital strike droids after Preview 506.** In `bfe-sim-69`, a Battlefront II
droid's destruct weapon uses the rounds named by `StrikeOrdnanceName` when
the battle defines them. Otherwise it still uses `OrdnanceName`. This can
change a mod's deployed weapon numbering and battle results. The stock
droids and the wire layout are unchanged.

**Space flags in a hangar after Preview 506.** In `bfe-sim-69`, in a Battlefront II space
battle, a flag carried or dropped inside a hangar's landing region goes home
at once, as in the original game. Before, it stayed with its pilot or lay in
the hangar until its timer ran out. Classic and Enhanced play share the rule.
Campaign missions do not have it. The wire layout is unchanged.

**Open decks in Battlefront II after Preview 507.** In `bfe-sim-70`, a pilot
can start landing anywhere when the mission has no landing regions. The
existing landing indicator follows this rule. The aircraft needs a surface
under it to touch down. The wire layout is unchanged.

**Shot notices after Preview 506.** From `bfe-sim-69`, a dedicated Battlefront II
server sends one notice for all pellets of an infantry blast, and a copy in a
later packet when there is room. The record layout is unchanged.

**Conquest reinforcements in Battlefront after Preview 506.** From `bfe-sim-69`,
Conquest Reinforcements also scales what both armies of a Battlefront (2004)
battle start with, in Instant Action and on a server. At 100 percent the battle
is as before, and its query leaves `reinf` out. The server owns the counts and
clients show what it sends. No layout changed.

**The Battlefront II squad button after Preview 506.** In `bfe-sim-69`, the
`squadFollow` action calls the one friendly soldier in the player's sights, or
dismisses him if he already follows that player. `squadAtEase` dismisses all of
that player's followers. The client sends it once the button has been held for
a second. The host picks the soldier and allows each player two followers. It
ignores `squadMoveOut` and `squadHold`. In a seat, `squadFollow` calls bots
aboard or sends out a full crew. Before, these actions gave the area orders of
Battlefront (2004), whose rules are unchanged. No action, record or packet
layout changed.

**Battlefront II follow orders after Preview 506.** In `bfe-sim-69`, a bot
keeps its active walk when asked again to follow the same live target. It
still checks the target's position every half second. Battlefront (2004)
and the wire format are unchanged.

**Battlefront II bots without a goal after Preview 507.** From `bfe-sim-70`,
bots of a Battlefront II team whose mission gives them no goal they can use go
looking for the enemy, as in the original game. Before, they stayed where they
appeared. Battlefront (2004) and the wire layout are unchanged.

**Whose an empty vehicle is after Preview 508.** In both games an empty
vehicle belongs to nobody, except a mobile command post, and
takes the side of whoever boards. The vehicle's public record and the driver's own
record carry that side: 0 for an empty one, the crew's while
anyone is aboard. Before, both kept the side of the pad. Damage, friendly
fire, repair, the hit marker, medals and scripts go by the same value, so
results change and both ends need the same simulation revision. No record or
packet layout changed.

**Leaving a fighter in the air after Preview 508.** In Battlefront II space
battles, a pilot holding the exit control in flight can leave over a hangar
deck. The host places the pilot above the deck where the hold finished, even
if the craft crosses the edge that tick. Under or beside the hangar the pilot
stays aboard. Host and prediction check the same fixed surfaces. Landed exits
and the wire layout are unchanged.

**Disguise kits after Preview 508.** From `bfe-sim-71`, bit `0x10` in the
unit flags (schema 6, byte offset 4) means a living Battlefront II soldier
wears the other team's first uniform. The bit changes immediately on use
or removal. It is clear on dead units, droidekas and all Battlefront (2004)
units. Earlier snapshots have it clear. The field size, class, team and
weapon ids stay the same. Clients use the mission roster for the look.

**Crowded battles after Preview 508.** The size check that lowers a crowded
Battlefront II mission's armies no longer counts a soldier's award weapons
beside the weapons they replace. In a battle on the player's own machine it also
no longer counts every bot's record as if he had fought for both armies. The
check also reserves room for combat poses, thrown blades and buffs. Local XL
battles field more soldiers. Some network battles can fit fewer. The limits
(512 entities, 1,024 world fields and 256 parts a snapshot) and the packet
layout are unchanged.

**Battlefront II droideka bots after Preview 507.** From `bfe-sim-70`, a
Battlefront II droideka bot sets out rolled up, as in the original game. Before,
it walked deployed until its first fight was over. Battlefront (2004) and the
wire layout are unchanged.

**Battlefront II engineers and mines after Preview 508.** A soldier whose class
sets `ImmuneToMines` sets off no enemy's mine. The server alone sets mines off,
so a joined client predicts nothing new. The wire layout is unchanged.

**When an empty vehicle breaks down after Preview 508.** Both games follow the
original's times (docs/vehicles.md, "When an empty vehicle breaks down"), so
results change and both ends need the same simulation revision. The wire layout
is unchanged.

**Battlefront (2004) droideka bots after Preview 508.** They set out rolled up
as well, as in the original game. The wire layout is unchanged.

**Battlefront II ground movement after Preview 506.** In `bfe-sim-69`, Enhanced
soldiers heading for a distant command post can use the shared barrier search
allowance to find a way around an obstacle on the next leg. They wait
in order for unfinished searches and check the detour for walls and drops.
Classic, Battlefront (2004) and the wire layout are unchanged.

**Battlefront II perimeter props after Preview 507.** In `bfe-sim-70`, the
static collision shared by clients and the host includes the shapes of
props placed along paths. Reprepare the maps on both ends. The authored
collision masks apply. The wire layout is unchanged.

**Mission flags after Preview 507.** In `bfe-sim-70`, when a Battlefront II
script kills a flag that has no home region, it leaves play and the host
stops publishing it, in every mode. A flag with a home region goes back
there, as flag games do on capture. The wire layout is unchanged.

**Battlefront (2004) turret bolts after Preview 507.** In `bfe-sim-70`,
the host blends direct damage across a turret bolt's charge steps and
uses the blast of the step reached on release. Reprepare the maps so
both ends have the same round definitions. The wire layout is unchanged.

**Battlefront II creatures after Preview 507.** In `bfe-sim-70`, a map's
animated prop with a grab trigger, such as the rancor in Jabba's Palace,
seizes and swallows soldiers on the host. Its state uses the existing
animated prop fields. Reprepare the maps so both ends have its clips. The
wire layout is unchanged.

**Battlefront II auras and cover after Preview 508.** The host gives an
aura's poison or buff only to soldiers its caster has a clear line to. Ground,
scenery, craft and other soldiers on foot stop the line. Bots count only those
soldiers when they decide to use one. The wire layout and the prepared files
are unchanged.

**Enhanced attacks after Preview 506.** Revision `bfe-sim-69` also changes how
Enhanced bots attack a command post, in both games:
- When enemies stop soldiers on the usual way to a post, a small group goes
  round by another way if the map has a reachable one worth the walk. The others
  stay in front.
- With one way in, soldiers gather short of it and push in together.
- A post taken past an enemy keeps a few soldiers for 25 seconds while the
  others go on. A post nobody is seen to defend draws fewer of the team.

Bots use only what soldiers of their own side saw. Classic play, mission
rules on who takes posts, player orders and the wire layout are unchanged.

**Mission setup errors after Preview 506.** From `bfe-sim-69`, a script error
while a Battlefront II mission sets up ends that setup function only, and the
mission goes on with what it had set up ([scripts.md](scripts.md)). Before, it
ended in a draw. The wire layout is unchanged.

**Players a script brings in after Preview 506.** From `bfe-sim-69`, a
Battlefront II mission script can bring in a player who has chosen his class and
waits, at a point of its own, as it could a bot. Before, it could not, and he
waited forever where his team had no post. The wire layout is unchanged.

**Captured posts in scripts after Preview 506.** From `bfe-sim-69`, a
Battlefront II mission script learns of a captured or neutralized command post
by the post's name, as in the original game, and can compare it with the post
it chose. Before, it received an object, and a mission that made the comparison
never counted a capture. The wire layout is unchanged.

**Soldiers at damage regions after Preview 506.** From `bfe-sim-69`, a
Battlefront II damage region tests a soldier as a sphere about the middle of his
body, as in the original game: it reaches 0.46 m under the feet of a standing
soldier. Before, the sphere was about his feet and reached 1.3 m under them,
through the floor above a region. The wire layout is unchanged.

**Infantry rockets after Preview 505.** In `bfe-sim-68`, Enhanced soldiers
in both games can prefer a missile launcher against a vehicle. Battlefront II
soldiers can also prefer it against a turret or building. They hold fire
if cover blocks the shot or the estimated blast could reach them or a
friendly soldier. Classic play, player controls, weapon data and the wire
layout are unchanged.

**Enhanced command posts after Preview 505.** Revision `bfe-sim-68` changes
which bots Enhanced sends to a command post, in both games:
- Only soldiers the capture rule would count, with the mission's limits on who
  takes a post, and whose orders leave them free to come, count toward the crowd
  at a post, its defenders and the soldiers sent to win it back. Heroes who
  cannot take posts have a limit of their own.
- The defenders a post needs stay while it is under attack. Friendly teams share
  one defense. The threat ends when the post gets another owner.
- A post that turned neutral no longer pulls bots off a post they are taking
  or defending, and only the side that lost it answers.
- In Battlefront (2004), a bot keeps a player's order (follow, hold, get in or
  get out) when a post changes hands. Battlefront II missions with scripted bot
  goals already did this. In both games a bot under such an order is not called
  to a post.

Classic battles and the wire layout are unchanged.

**Other changes after Preview 505.** Revision `bfe-sim-68` also covers these.
The wire layout is unchanged.
- **Spawning in Battlefront II:** where a mission repeats a spawn path name, the
  first path is used. A command post that names a missing region or path no
  longer stops the mission. On Tantive IV in one-flag Capture the Flag, a
  soldier who would land in the gap between two consoles takes the next
  spawn point.
- **Hero offers in Battlefront II:** with the return rule set to Never, a hero who
  dies or whose player leaves is not replaced.
- **Thermal detonators in Battlefront II space battles** stick to starfighters
  and gunships and move with them.
- **Fixed guns in Battlefront II:** shots start at the barrel ends the game data
  gives, or at the base of the barrel when something is in the way. The Hoth
  laser cannon and the Geonosis sonic turret kick back.
- **Enhanced heroes in Battlefront II:** the Emperor and Count Dooku can hold an
  enemy with Force Choke and switch to Force Lightning.
- **Vehicles in Battlefront (2004):** an AT-TE stops at the steep ridge on Rhen
  Var Harbor, and bots driving AT-ATs no longer turn on the spot at a
  waypoint.

**Battlefront II space battles after Preview 504.** In `bfe-sim-67`, remote
guns with a full turn of yaw can track and fire through the rear heading
in either direction. Narrow arcs keep their stops. When a ship loses its
pilot in flight, the last eligible bot gunner takes the stick. Other riders
keep their seats. These changes affect both AI modes. Ground battles,
Battlefront (2004) and the wire layout are unchanged.

**Space Capture the Flag after Preview 504.** In `bfe-sim-67`, Enhanced
Battlefront II pilots can fly for a free flag and carry it to their
team's scoring area. Classic flight orders, the mission's scoring rules
and the wire format are unchanged.

**The Bothan Spy after Preview 504.** Revision `bfe-sim-67` changes the
Battlefront II stealth field.

- A press pays the initial cost. The continuous drain begins when the
  start finishes, after 0.3 seconds for the Spy. During the start the
  device ignores another press. Putting it away cancels the start without
  a refund.
- Ordinary stamina recovery continues. Standing still restores more than
  running. Sprinting costs stamina on top of the field's drain. The field
  switches off when stamina cannot pay the next debit.
- Switching to another primary leaves the field on for its
  `InvisibilityPersistTime`, one second for the Spy. The field then
  switches off and fades even if the Spy has switched back. Another
  switch away restarts the timer.
- Firing the Incinerator, using the health aura or throwing a time bomb
  leaves the field running. Damage or healing starts the fade back to
  invisibility from zero on the same tick.

The player's own correction carries the field's clock in the device's
weapon row. The shot pattern is 0 while off, 1 during the start, 2 while
on and in hand, and 3 while on and put away. The salvo wait holds the
remaining start time or the seconds since the last switch away. Prediction
uses this clock because the public cloak record can arrive at a different
tick. The wire layout and Battlefront (2004) gameplay are unchanged.

**Controller movement on foot.** In `bfe-sim-67` both games use the direction
and amount of left stick travel on foot. The server and client prediction use
the travel axes in the existing command view. Protocol 5 and the correction
formats are unchanged. Instant Action recordings include the movement sample
and require the matching simulation revision.

**Turret shots in space and large mods after Preview 503.** Revision `bfe-sim-66`
changes these results:
- In Battlefront II space battles, a ship's gun shot that is faster than its
  velocity codes can hold keeps its direction when it is sent. All three parts
  are scaled down together instead of being cut off one by one. The record
  layout is unchanged, and hits and damage on the server are unchanged.
- A Battlefront (2004) mod battle that asks for more unit types, weapons or
  objects than the stock game holds now starts. Stock battles play as before.

**Bots, mods and matching copies after Preview 502.** Revision `bfe-sim-65`
changes these results:
- In Enhanced Battlefront (2004), bots choose command posts by walking distance
  and take the route to a post on another floor.
- In Battlefront II, bots that are blocked walk out by a way that is checked
  for drops, and hold less often at a rail they cannot cross.
- In Battlefront II mods, a soldier uses a specialist animation bank only when
  his class or weapon asks for it, which can change his stand-up times.

The Battlefront II battle digest no longer covers the number of the font
reader, so a fresh and an upgraded copy with the same battle data match. A
server's signed answer may carry one more optional key, `data`, that names what
it was prepared with. The wire layout is unchanged.

**Gunners and the Bothan Spy after Preview 501.** Revision `bfe-sim-64`
changes these results, all in Battlefront II:
- In Enhanced, bots in a vehicle's gun seat choose between its weapons, and the
  AT-ST gunner fires his rocket and steers it to his target.
- The Bothan Spy's stealth field flickers now and then, its fade follows his
  speed as the 2005 game's does, and bots do not see him while any of it is up.

The wire layout is unchanged, and 2004 battles play as before.

**Combat, vehicles and orders after Preview 500.** Revision `bfe-sim-63`
changes these results:
- A homing missile steers for the part a vehicle's class marks for it, such
  as a walker's head or legs, in both games.
- Battlefront II lightsabers and soldiers' explosions hurt vehicles, buildings
  and ships by one rule. Each target is struck once per swing, or once each way
  for a throw, and a wall in between stops the strike.
- The Battlefront II AT-ST gunner steers his rocket. While it flies his
  controls are the rocket's, and it ends with his seat.
- Speeder bikes and other hovers take crash damage in both games, from their
  class's `CollisionThreshold` and `CollisionScale`.
- Battlefront II poison is published in bit 3 of the optional soldier status
  record, which advances to revision 2. Revision 1 still reads.
- Battlefront (2004) squad orders work from every vehicle seat. The host picks
  the order from the player's seat.
- With Enhanced AI, 2004 heroes at an enemy command post fight and look around.
- Prepared 2004 maps of generation 19 hold the points missiles steer for. They
  count when a player's files are compared with the server's, so a server
  prepares its 2004 maps again.

Update clients and servers together. Protocol 5 and the other record layouts
are unchanged.

**Awarded heroes in Battlefront II.** In `bfe-sim-62`, health packs and
medical droids no longer extend a human player's time as an awarded hero.
The hero leaves a health pack for others and can still take ammunition
from a mixed pack. Hero Assault keeps ordinary healing. Update clients
and servers together. Protocol 5 and the record layouts are unchanged.

Simulation 19 carries exact sparse state for every own weapon slot, including
reload, charge, switching, melee, and mounted/recon weapons. Remote weapon
presentation omits default-valued fields and cannot overwrite own replay state.
Input and own-correction view ticks retain their fractional part. Hit-history
interpolates same-life poses without crossing death or teleport boundaries;
projectile catch-up retains the existing 48-tick limit and checks current walls.
The dedicated server can impose a shorter per-player view window at input
resolution. See [Dedicated server fair play](dedicated-fair-play.md).
Bolt launch/terminal payloads are 130/82 bytes: fractional float64 launch time,
integer execution tick, and primary/secondary channel identity. Prediction matches
sound, every pellet and its impact by channel and execution tick. Old clients must
update; those record bodies remain engine-owned.

Simulation 21 batches several changes: ground correction schema 10 carries
hover pitch/roll rates and support; world schema 9 carries creature grabs.
Protocol 3 and adapter ABI 4 use native UDP. Content map generation 9 includes
hover springs, walker foot bottoms and soft-skinned animated props. Clients
and the dedicated server must import that content and run the matched engine.

Simulation `bfe-sim-22` extends entity snapshot part counters beyond 15.
Both host and client must support the extended header. Earlier clients must
update before joining; transport protocol 3 and adapter ABI 4 are unchanged.

Simulation `bfe-sim-23` stands walkers on their leg pairs (pitch, roll and
height from foot rays) and fires their guns by the original game's aimer and
barrel records, with `FireOutsideLimits` per aimer ([vehicles.md](vehicles.md)).
A client predicting its own walker must run the same rules as the host. Map
content generation 11 carries the records.

A Battlefront II battle also writes combat displays as world schema 0x0205, the
2005 record kind 5 (a hero's combat display) at revision 2 (identity 100000 + its
slot): every living, unseated saber wielder's, and any other soldier's while a cast
or a choke shows on it and for two seconds after. A display never takes the last 32
world payloads for a new field. It holds the revision, a byte of part flags and each
part present: the melee pose of a saber wielder (34 bytes: combo state, the tick its
clip clock read zero, loop, clip length, blade mask, guard reaction, swing turn), the cast pose
of a power it casts or holds (13 bytes: weapon class hash, fire slot, the tick its
clock read zero; a flag marks it held) and the choke that holds it (4 bytes: the
clip its power names). A display with no part is 3 bytes, so a viewer sees a cast or
a choke end: a viewer never sees a world field leave, only its new content, and the
two seconds let the display without the part arrive first. The display is sent again only when a part changes, since every clock
travels as the tick at which it read zero. A Battlefront (2004) battle writes none, and a
client that does not read the schema ignores it, so it needs no simulation change.
Saber contact effects use the existing named-effect presentation event.

A Battlefront II battle also writes world schema 518, each throw-carrying hero's
throw (identity 100000 + its slot, 72 bytes): the tick its throw animation began and,
once the blade has left the hand, the launch tick, origin, direction, speed, the
outbound and return times, the spin rate and the release point in the hero's own
frame. The payload stays the same from the press to the launch and from the launch to
the catch, so the codec sends it once per press and once per launch; the viewer steps
the battle's own flight rule from it and draws the blade for every hero, in Instant
Action and online alike. A Battlefront (2004) battle writes none, and a client that
does not read the schema ignores it.

Simulation `bfe-sim-24` adds world schema 10, the state of Endor's Ewok log
traps ([live-objects.md](live-objects.md) "Ewok log traps"): each trap's phase
(down, being built back up, cocked, swinging) and the tick it began, at identity
500000 + its index, taken at once when it changes. The traps join the live
buildings, so building indices (schema 7, repair locks) shift on Endor: map
content generation 12 carries them, and client and server must both have it.

The same simulation lets walkers wade: their legs stand on the ground
under the water, not on its surface, and deep water wears walkers and the
droideka down by their classes' `WaterDamageInterval` and
`WaterDamageAmount` ([vehicles.md](vehicles.md) "Water"). A
client predicting its own walker must stand it the same way. The world
also spawns a map's placed power-ups ([live-objects.md](live-objects.md) "Placed
power-ups"), which travel as any item; map content generation 12 carries
them.

Simulation `bfe-sim-25` changes how placed turrets aim and pose, on the host
and in the client's prediction alike ([live-objects.md](live-objects.md) "Turret
views and aim", "Turret gunners"): the turret seat's aim frame and limits, one
aim point for the server and the client, rounds sent from the barrel to that
point, the gunner posed and struck at the seat transform with posed arms, and a
bot's burst that exactly fills its heat gauge. Common content generation 2
carries the Hoth dish turret gunner's clip, which the content fingerprint covers
(`/common/anims.json`).

Simulation `bfe-sim-26` takes off and lands flyers as the 2004 game does, on
the host and in the client's prediction alike ([vehicles.md](vehicles.md),
"Controls and behavior"): the key always starts a takeoff or a landing, the
landing is the lift run back at the craft's own `LandingTime` and `LandingSpeed`,
and it settles on ground flatter than 0.9375. No content changes.

Simulation `bfe-sim-27` strikes droidekas through their class's ordnance
primitives (`p_ord` and `p_rollsphere`, described in [formats.md](formats.md)),
which the host and the client's predicted rounds and hit markers both test. The
host's lag compensation leaves a round from where its shooter is, may rewind
as far as a 300 ms round trip on top of his lead and playout delay, and locks
a single-shot weapon out from when a late press was pressed
([semantic-combat.md](semantic-combat.md) "Sniper rounds online"). No content
changes.

Simulation `bfe-sim-28` uses the tick clock for barrel recoil and seeded
streams for turret and network weapon spread and grenade spin. These rules
are shared by authoritative Rust simulation and client prediction. Clients and
servers on `bfe-sim-27` must update together: a mixed join is refused with
"Update required" rather than allowing prediction to disagree. The wire format
remains protocol 3; no content generation changes.

Simulation `bfe-sim-29` brings the droideka, explosions and mines closer to the
2004 game, on the host and in the client's prediction alike
([formats.md](formats.md) "Droideka", "Explosions", "Mines and power-ups"). The
droideka's guns turn toward what its crosshair is on and its bolts leave along
them; it climbs steps and slopes and rolls by the 2004 collision rules, moves on
every tick of a walking step, and is drawn without jumps as it folds and
unfolds. Blasts measure a droideka by the sphere around its model and test the
terrain between a blast and its target as the 2004 game does, a blast that kills
a soldier on foot sends him off from it, and rounds stop on a droideka's raised
shield bubble, where their strike takes only shield. A soldier's held automatic
fire converges on his crosshair's point as a press does. Mines bounce off
soldiers and droids and ride the hull they stick to, a character's mines are
counted across his lives, and a mine's trigger measures everyone to the sphere a
blast measures him to, a hover's widened by its springs (as blasts on vehicles
now are too). Clients and servers on `bfe-sim-28` must update together: a mixed
join is refused with "Update required" rather than allowing prediction to
disagree. The wire format remains protocol 3; no content generation changes.

Preview 391 used simulation `bfe-sim-30` and application protocol 4.
Preview 393 used `bfe-sim-31` and protocol 5. Battlefront II
replicates flag positions, hero offers and melee contacts, and its bots use
the new navigation rules. Preview 394 kept protocol 5 and used
`bfe-sim-33`: Battlefront II command posts, vehicle values, doors, bots and
specialist unlocks behave differently, its bots aim as the game's bots do and
Space craft park at their landed height on their pads, so a Preview 393 peer
gets the update message. Spectator seats and specialist counts are optional
records that an older reader skips. Preview 396 kept protocol 5 and used
`bfe-sim-34`: Battlefront II ground vehicles drive the routes made for their
size, soldiers steer straight at their next point, Capture the Flag takes a
home flag from the stand under it, and Space bombs fall as the game's shells do
while Space bolts and missiles do not fall, so a `bfe-sim-33` peer gets the update
message. Preview 398 kept protocol 5 and used `bfe-sim-35`: Battlefront II
collision barriers apply only to the kind of mover they were made for, so
infantry and droidekas can leave spawn areas and climb stairs that vehicle
barriers close to vehicles, and the 2005 droideka rolls, sprints and jumps by
its own unit data, so a `bfe-sim-34` peer gets the update message. The release
after it kept protocol 5 and used `bfe-sim-36`: Battlefront II bots plan their routes
over the map's planning graph and pick a Conquest post by its own attack and
defend values, a 2005 roll carries over bumps and ledges, the 2004 crouch key stands a prone soldier up, 2005 walkers turn
at their class's speeds, and a detonation click throws no second detpack, so a
`bfe-sim-35` peer gets the update message too. The release after it kept protocol 5
and used `bfe-sim-37`: Battlefront II death and damage regions, droids blown
apart, the auto turret and recon droid deployed, stairs climbed from level
treads, the hero taken without a death and the change of unit at a post,
turrets turning at their class speeds, world animations that move props and
what stands on them, medals and award weapons, the host's spawn protection
and spawn wave, a waiting player's new pick, and refused bad weapon data, so
a `bfe-sim-36` peer gets the update message. It added optional record kinds 33
(player statistics), 34 (change of unit at a post), 35 (world animation
clocks), 36 (the hero taken) and 37 (a manned turret's asked aim, in its
gunner's own datagram only); a reader skips an optional kind it does not
implement. The release after it kept protocol 5 and used `bfe-sim-38`: Battlefront II
Space pilots board, leave and land their craft on clear deck. Enhanced pilots
spread their fire and attack ship objectives. Space shots under
Classic go where the gun points, a Classic change of unit at a post comes at the
post's spawn point, the 2005 walker turret seats are split, a blast passes over
the soldier who set it off, and a 2005 script's bleed rate reaches the battle.
Placed buildings trigger their class explosion when destroyed. The roll button
sends its held level alongside the movement keys and its press as one action,
so a `bfe-sim-37` peer gets the update message. The release after it kept protocol 5
and used `bfe-sim-39`: Battlefront II bots follow more of the 2005 game's own
rules under Classic (grenades only into an enemy crowd, low walls and drops
checked before a short walk), Enhanced bots check their shot for a friend in the
line and go looking for the players in Conquest, a 2005 walker backs off a wall
it cannot pass, sub-diameter floor seams
are bridged, a destroyed 2005 turret plays its own destruction, and a killed
soldier drops his class's power-ups (the armies' power-ups join the combat
registry), so a `bfe-sim-38` peer gets the update message. The release after it
kept protocol 5 and used `bfe-sim-40`: a 2005 hover's wall probes start from the
floor it hovers over (on the server and in the client's replay of hulls), and
an Enhanced 2005 hover backs off only onto ground that carries it and frees
itself when it is held without progress; a 2005 hero offer made to a player
between lives is not ended by a spawn already under way, so a `bfe-sim-39` peer
gets the update message. The release after it (Preview 451; Preview 453 is the
newest with it) kept protocol 5 and used `bfe-sim-41`: a
2005 thermal detonator bounces off the map's floors and walls and holds only to
vehicles and buildings, a 2005 soldier's own blasts hurt him unless their
explosion class says otherwise, a 2005 blast measures a soldier to his model's
own sphere, a straight round of either game that meets a wall or the ground
bursts once (a 2004 rocket burst twice, so 2004 battles with rockets now play
out differently from earlier releases), a 2005 soldier's own shots in a jump
or a fall are predicted, a held 2005 trigger is answered when the gun can
fire, a 2005 reload put away goes on when the weapon is taken out again, a 2005
weapon whose soldier may not fire stops (a charge ends with nothing thrown, a
shot in its wind-up is not fired) and a charge spends no press, a 2005
soldier's fire press ends his sprint and fires on that tick, and a weapon's zoom
ends when its soldier may not fire, reloads, rolls up as a droideka, takes a
remote droid, changes his gun in hand on a rearm or boards in Space. The 2005
soldier's own body (record kind 2, still revision 1) now sets bits 3 and 4 of
its `moves` byte for a press of the primary and of the secondary trigger still
waiting, so his prediction takes them back with each correction; earlier
builds kept those bits zero, and the combat checkpoint that was to use them
needs another home. A `bfe-sim-40` peer got the update message: the hello's
simulation revision is compared before any snapshot is sent, so no earlier
build reads these bits. The release after it (Preview 455; Preview 457 is the
newest with it) kept protocol 5 and used `bfe-sim-42`:
2005 soldiers no longer walk off a ledge on their way out of a post or in a
fight's slide, a 2004 spawn point buried more than half a metre under open
ground lifts its soldier onto the ground (six points of the 17 maps: the Dune
Sea Bluff and a Tusken post on the Dune Sea, two on Naboo Plains, two on Rhen
Var Harbor), and 2005 Space bot pilots leave a hangar straight out at the height
they rose to and turn at their slowest speed, look ahead from their hull's
bottom and set down on the deck, not on struts or beams, however full the
hangar. The battle and the player's own prediction now ask one
function each for when guns are held, when fire ends a sprint, when a zoom
ends, when a press waits and what a weapon switch selects (no behaviour
change). A `bfe-sim-41` peer got the update message. The release after it
(Preview 458) kept protocol 5 and used `bfe-sim-43`: a 2005 soldier passes over a start hub whose
best route runs back along the corridor he stands in and steps round a wall's
corner his way clips (only onto floor within a step of his own, sampled every
0.8 m, with the way on checked for drops), an Enhanced 2005 flag guard with no
enemy in his fight for 15 s at the flag joins the attack (one guard at a time,
5 s apart, never below one guard or the defense's share of the living team), a
2004 battle started without the spawn screen lifts the player's first life off
a buried point as it lifts every later one, and a 2004 droideka, a bot's or a
player's, passes over a spawn point a parked vehicle's hull covers. A
`bfe-sim-42` peer got the update message. The release after it (Preview 460)
kept protocol 5 and used `bfe-sim-44`: a 2005 overdraw leaves a soldier's energy below zero, down to
minus his class's dearest single charge (the own correction already carries
energy as a signed value from the class's floor); a space fighter off its
launch path neither dives nor boosts for 4 s; 2005 flag defenders split between
the flag and its stand and walk the game's defend order (an approach 2 to 5 m
from what they defend, patrols of 15 m), and the Enhanced quiet guard's clock
runs wherever that walk keeps him; and a 2005 destroy order keeps its course and
shoots on the move. At a rotation the server's `/info` keeps answering through
the next battle's load, with the battle before's answer in a loading state
(`"state": "loading"`, `next` and `loadingMap` naming the battle that loads; see
[native-server.md](native-server.md)); a ready server's answer is unchanged. A
`bfe-sim-43` peer got the update message; no record kind was added. The
release after it (Preview 462) kept protocol 5 and used `bfe-sim-45`: with the hold-to-block setting
a 2005 hero's block let go lasts the original's minimum, a held block always
keeps the guard, and every way out of a guard drops a block press made in it;
and the player's own prediction takes a held guard's clock from the server's
corrections. It added optional record kind 38, a hero's whole combo state at
the tick of his own correction (its state, its clocks, and the buttons held and
the presses, taps and holds still waiting in it), carried in his own datagram
only (24 to 122 bytes, sent while it changes; see
[network-two-games.md](network-two-games.md), "Hero combo record"). Protocol 5, adapter ABI 4, own-player correction schema 11 and
the shared combat display (kind 5) are unchanged: a reader that does not know
kind 38 skips it, and a server that does not name it sends none. A reader
since that release refuses an own correction for a soldier slot outside the
battle. A `bfe-sim-44` peer got the update message. The release after it
(Preview 464) kept protocol 5 and used `bfe-sim-46`: a 2005 hangar's vehicle spawn holds its time
only while a craft it made itself still sits in its spawn box, and counts on
from there instead of starting it again; another spawn's craft in the place
neither holds nor restarts its time, and its new craft is made the first tick
the place is clear of that craft (never inside it); and in Enhanced a craft
whose time is up waits up to 2 s for a player's soldier standing in its place (see
[vehicles.md](vehicles.md)). No record kind was added. A `bfe-sim-45` peer got
the update message. The following release kept protocol 5 and used `bfe-sim-47`. A
2005 walker's walk clips no longer move the nodes its guns turn and slide (each
section's turret, aimer and barrel node), which start from the model's own rest
pose and move only with the aim and the recoil, so the AT-TE's main cannon sits
on its turret and fires from there, and the AT-AT's head and chin guns face
forward; and a power-up is taken when it touches the taker's own collision body
(a soldier's or droideka's by posture), not the narrower body that rounds hit,
so one resting against a wall can be picked up. No record kind was added. A
`bfe-sim-46` peer got the update message.

**Dedicated server fair play fix for 2004 and 2005.** `bfe-sim-48` keeps
protocol 5, the input tables, adapter, decoder, record layouts and own
correction format. The dedicated host owns action timing and random draws,
can limit view age and sampled aim, and restricts snapshot contents per
recipient. A private `player-report` event uses the existing reliable JSON lane.
The 2004 source traffic limit now matches 2005. A `bfe-sim-47` peer gets the
update message. Update clients and dedicated servers together.

**Walkers.** In `bfe-sim-62`, a walker moves only along its own heading, and
a 2004 walker turns at twice its class's `StoppedTurnSpeed`. The driver's view
turns with the hull on both ends. Update clients and servers together.
Protocol 5 and the record layouts are unchanged.

**Battlefront II spears.** In `bfe-sim-62`, a thrown spear stops at the
first soldier, vehicle or building it hits before cover. It deals direct damage
once using the appropriate health scale. Update clients and servers together.
Protocol 5 and record layouts are unchanged.

**Vehicle, bot and spawn fixes.** `bfe-sim-49` changes how bots
approach vehicles and navigate around obstacles, how spawns are checked
for clearance, how walkers turn out of wall contacts and how a soldier
reaches a landed craft. Protocol 5 and the record layouts stay the same.
Update clients and dedicated servers together.

**Battlefront II recon droids.** In `bfe-sim-62`, a droid with a radial
self-destruct charge stops when armed. Its pilot regains control of the
soldier when the charge completes. The host applies the blast at the droid's
position and publishes its effects. Update clients and servers together.

**Aircraft and infantry fixes.** `bfe-sim-50` applies the 2004 aircraft
collision settings, enables pilot missile acquisition and changes 2005
combat and control rules. Protocol 5 and the own correction format stay
the same. Update clients and dedicated servers together.

**Battlefront II winged flight.** In `bfe-sim-62`, the authority and the
predicting client use 20 for any soldier class that omits `JetAcceleration`.
An explicit value, including zero, takes precedence over that default.
The required 2005 soldier body record advances
to revision 2 for this prediction change. The byte layout is unchanged.
Upgrade clients and servers together.

**Walkers, mounted guns, flight bounds and bot paths.** Revision
`bfe-sim-61` changes these results:
- A person's walker keeps its look inside the class's arc and has no side
  speed. Hulls hurt the soldiers they run into, and feet those they come down
  on.
- A person's Battlefront II vehicle and turret guns aim at the first surface
  that stops a bolt. Each seat numbers its own weapons from 0, and a seated
  shooter's kills never count for the gun he carries.
- Battlefront (2004) starfighters ignore manual roll, and only bots turn back
  at the box round a map's collision.
- Instant Action connects the player to ship seats in every Battlefront II
  mode with craft.
- A repair record names a vehicle by its entity id (`v12`) instead of its
  place in the list of vehicles.
- Battlefront II soldiers continue a barrier search for the way out of their
  first planning hub, in Classic and Enhanced.

Update clients and servers together. Protocol 5, record layouts and prepared
content stay the same.

**Battlefront II charged turrets.** In `bfe-sim-62`, a stationary turret
reads each bolt's `NextCharge` as a fraction of the maximum hold time.
Direct damage blends linearly between steps. Each bolt keeps the damage
set at release through any salvo delay and flight. The Hoth dish deals
1,250 direct damage after one second and 1,800 after two, plus the same
blast on impact. Update clients and servers together.

**Parked ships in Battlefront II.** Revision `bfe-sim-60` lets shots pass
through a landed ship where nothing is drawn, such as a gunship's open bay,
and moves a soldier closed inside a landed ship out of it. Battles set to
Classic keep the original hulls. A bot's tauntaun that is stuck backs off
slowly and for three seconds at most. In both games the server also aims a
player's vehicle guns from the view that player is using, so shots land where
the reticle points. Bots aim as before. Update clients and servers together.
Protocol 5 and the record layouts are unchanged.

**Battlefront II launcher poses.** In `bfe-sim-62`, launchers that use throw
timing but stay in hand (`HideOnFire` set to zero) publish a `shot` without
the extra `weaponAction` that starts a hand throw. This shifts later combat
record IDs and changes the publication digest. Hand throws keep their
preparation event. Charge, release and ammunition use are unchanged.
Update clients and servers together. Protocol 5 and the record layouts
are unchanged.

**Battlefront II knockdowns.** Revision `bfe-sim-59` lets a living soldier
resume falling after sliding off a roof. The server and the predicting client
use the same slide timeout. The server records the hit on the tick it happens
and reports at least one health point for a living soldier with fractional
health. A complete snapshot also clears any temporary knockdown a client saw
in an incomplete update. Update clients and servers together. Protocol 5 and
the record layouts are unchanged.

**Networked vehicle fire.** Revision `bfe-sim-58` lets the server check hits
for a pilot or gunner against the view the player saw at firing time. The
server bounds that view by the same history window and life checks used for
infantry. The client can show a throw or muzzle flash immediately. The server
still decides which shots fire and what they hit. Update clients and dedicated
servers together. Protocol 5 and the record layouts are unchanged.

**Battlefront II infantry and Conquest.** Revision `bfe-sim-57` changes bot
movement near ledges, the handling of blast and melee hits, the Bothan Spy's
weapons and Conquest reinforcement accounting. The server checks each
Incinerator pulse at the height it crosses the target's body. It also
controls the Spy's energy use, concealment and visibility to bots. An
optional snapshot field (`CLOAK`, kind 41, revision 1) carries each affected
soldier's slot, life generation, fade level and active and hidden flags.
An empty page clears stale entries when a soldier becomes visible again.
The active flag is set from the press itself, so clients play the device's
fire sound and clip for other soldiers when it goes from clear to set.
Update clients and dedicated servers together.

**Locking on.** Revision `bfe-sim-56` changes how both games find and keep a target.
In 2005 battles the lock control marks a target, in every seat and on foot, and
launchers charge on the marked target only. In 2004 battles a launcher counts its
target's size when it searches. The server decides both, the client predicts its own
player's mark, and the correction of a player who holds one ends with it. A pilot or
gunner a missile is chasing also receives its distance. Update both together.

**Blasts and falls.** Revision `bfe-sim-55` changes how explosions move soldiers, as
the original games do. In 2005 battles an ordinary explosion throws only the soldiers
it kills or finds dead. In 2004 battles a thrown soldier who lands tumbles or slides
crouched, then gets up, and cannot act until he stands. Server and client predict
this alike, so update both together.

**Capital ships online.** Revision `bfe-sim-54` sends the pictures of the two
capital ships and which mark shows each critical system, so an online Space
Assault battle has the ship status display. It also changes what bots aboard
the ships do ([ai-enhanced.md](ai-enhanced.md)).

**Scripted space traffic.** Revision `bfe-sim-53` adds moving asteroid fields
and mission-controlled flyer routes. Clients and servers reproduce each
field from the same mission setup, seed and tick. Prepare the Battlefront II
library and its mods with generation 22 to include the models and path groups.

Scripted asteroids share one `WORLD_ANIM` field (kind 35, schema `0x0223`,
ID 1). Revision 2 adds this field and keeps the ID 0 animation clocks.
Clients can still read revision 1 recordings with clocks alone. A mission
with scripted asteroids requires revision 2 at join so every player sees
the same obstacles disappear. On other maps the field remains optional.
The first six bytes of the asteroid field are the
revision, first building index and count, each a little-endian 16-bit
integer. Each following byte holds four two-bit states, lowest index first.
States 0, 1 and 2 mean built, destroyed and unbuilt. State 3 is invalid.
Unused bits must be zero. A 200-object field takes 56 bytes before delta
compression. A late join gets the current state even if every destruction
event has expired. Other buildings keep their usual records and IDs.

For space props controlled by mission scripts, the mode in schema 7 is
`hidden` when a script hides the model and `null` when it shows it again.
A change in visibility leaves the object's health and collision intact.

**Space repairs.** With revision `bfe-sim-67`, Enhanced Battlefront II
pilots roaming on foot in Space Assault can repair or rebuild ammo and
medical droids. The local game and the dedicated server use the same
cutter and station rules. Classic behavior and the wire layout are unchanged.

**Gunners and scripted health.** Both games raise the AT-TE gun barrel
with the gunner’s elevation before firing. The existing seat angles also
drive the remote gun pose. This change to shot direction is part of
`bfe-sim-53` and requires matching clients and servers.

In the 2004 release tests, the gun change affects only Geonosis at tick
2,400. The recorded checkpoints also catch up with the seat yaw fix
shipped in Preview 479. It wraps headings beyond a half turn in vehicle
snapshots, which changed the publications at ticks 1,200, 1,800 and
2,400 on Geonosis, Kashyyyk and Naboo.

In Battlefront II, `SOLDIER_DISPLAY` revision 2 can append a little-endian
16-bit maximum health to the ordinary pose when a script changes it. The
flag (bit 4) is cleared on reset, including on the idle record for a droideka
whose maximum changed earlier in the same life. A client recovering
from a lost delta can then restore the class default from a keyframe.
Revision 1 recordings still use the class maximum.

**Modded missions.** Revision `bfe-sim-52` changes mission admission, active
navigation layers, campaign events, vehicle selection and bot behavior.
Team death callbacks now also run outside campaigns, including Death Star
Conquest. Endor bots honor the mission’s turret assignment rule.
In space, the hull, pilot and gunners share a single out-of-bounds timer.
Passengers can cross a boundary ahead of the hull during a turn.
The hull's position determines when the countdown starts and ends.
Server and client must use the same revision. Prepare the Battlefront II
library and its mods with generation 21 before comparing gameplay fingerprints.

**Space battles.** Since `bfe-sim-51`, the Battlefront II server suppresses ship
weapons in landing regions and offers eligible landed transports as spawn
points. It sends the mission's landing regions to clients for flight
prediction. Update clients and dedicated servers together.

A 2005 match names itself and its record
revisions in a `battle` descriptor in the signed server hello, and a joining
client names the match it asks for and the revisions it implements; a client
that lacks a required revision is refused for that match alone. Every 2005
record names its kind and revision on its carrier, so a reader skips an
optional kind it does not implement by the carrier's extent. Its records are
the roll and block press and release actions and the soldier's own holds, the
own-body correction `0x82`, the display field `0x0203` and a scripted battle's
mission (state, systems, notices and roster), with per-map position boxes, the whole 512-slot entity domain and up to 256 parts a
snapshot ([network-two-games.md](network-two-games.md)). A 2005 match admits
a client without its verified content to sit the battle out with chat and the
score table. Clients and servers on `bfe-sim-29` must update together: each
refuses the other with the existing version text. No content generation
changes.

Desktop releases package `bfeserver` and `bfe-client` from the same workspace.
The desktop boot updater installs the paired release before online play. The
dedicated server updater stages the same release, waits for an empty server,
then checks its advertised contract and advancing ticks before keeping the
update. During that wait, updated clients cannot join an older server. Hosts
using the standalone archive must install the matching release themselves. See
[server-updates.md](server-updates.md).
