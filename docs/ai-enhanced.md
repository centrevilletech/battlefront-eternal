# Enhanced AI

Runtime ownership is described in [Native AI ownership](sim-ai.md). Bot policy
runs in `rust/sim/src/ai/`. Function names are the Rust names;
object-shaped examples document the behavioral contract.


Enhanced is the second battle AI, next to Classic. Classic ([ai.md](ai.md))
is the 2004 game's AI, quirks included.
Enhanced keeps Classic's machinery (navigation, the sight scan, weapons,
vehicles, class jobs, squad commands, chatter) and replaces the decisions
players asked to change: weak allies, bots that never reach their command
post, and aim that differs by team. This is its first slice, not the whole
of the planned design (see "Not yet").

Choose it in Options, Game, BATTLE AI (OFF, CLASSIC, ENHANCED; it applies on
Restart battle). DIFFICULTY's EASY, NORMAL and ELITE
are Enhanced's Easy, Normal and Hard.

Classic is unchanged. Enhanced is a flag on the same native core: it
selects the Enhanced difficulty, objective selector, objective agents, aim
and spawn-post choice where Classic's would run (`Difficulty`,
`Objectives::enhanced`, `CombatAi`'s Enhanced combat). A Classic battle with a given seed plays exactly as
it did before Enhanced was added (checked by comparing whole headless battles).

## Files

| File | What |
| --- | --- |
| `rust/sim` | `createNativeAI("enhanced", ...)` sets the native owner's `enhanced` flag |
| `rust/sim/src/ai/control/difficulty.rs` | the Enhanced flavor of `Difficulty`: one skill for both teams; decision cycle by tier |
| `rust/sim/src/ai/control/goals.rs`, `control/mod.rs` | `Objectives` with `enhanced` set (the objective draw, defense, recruitment), `Core::enhanced_objectives_tick` |
| `rust/sim/src/ai/control/assault.rs` | attacks on a held post: reports from the soldiers on their way, the group sent round, the gathering and push, the cover a taken post keeps |
| `rust/sim/src/ai/nav/lanes.rs` | the search for a way to a post that keeps clear of given places, over the planning graph of either game |
| `rust/sim/src/host/attacks.rs` | a record of every attack in a battle, for comparing builds |
| `rust/sim/src/battle/spawning.rs` | the Enhanced spawn-post choice |
| `rust/sim/src/ai/control/mod.rs` | Trooper, scout and repair agents that keep going for their post |
| `rust/sim/src/ai/combat/enhanced.rs` | `EnhancedAimer`, the player's spread rules for bots, the combat overrides (`EnhancedCombat`) |
| `rust/sim/src/ai/owned/tests/phase.rs` | tests (threat window and defense exception, Enhanced memory, aim keys and reaction draw order, acceptance policies) |

## What Enhanced changes

### Equal teams

Classic gives the AI on the player's team one skill and every other team
another: Easy 6/4, Medium 4/14, Hard 4/17 (player's team/enemy), and mission
scripts can move them further apart. So in Classic the player's allies aim
worst on Medium and Hard. Enhanced gives both teams the tier's skill (Easy
8, Normal 14, Hard 17) and ignores the missions' difficulty calls and the
Advanced Training bonus. The skill still feeds the Classic pieces Enhanced
shares (the attack-pattern table and the grenade warning delay); aim has its
own profiles (below).

How often a bot decides, in updates: Easy 15 as Classic, Normal 10 (Classic
Medium 15), Hard 6 (Classic Hard 3, which costs the most on big battles);
line-of-sight tests per update 6, 9 and 12 (Classic 6, 6 and 12).

### Objectives

Classic draws a bot's post from every post its team cannot spawn at,
weighted only by the map's authored values, so a bot is sent to the nearest
one about one time in three, typically 160 to 240 m away when the nearest is
90 to 150 m. Enhanced keeps the same candidates and the authored values (a
post the map weighs 0 is still never chosen) and multiplies in:

| Factor | Value |
| --- | --- |
| Nearness | (nearest candidate's distance / this one's)^2; distances under 20 m count as 20 m. Measured from the bot when it is alive, else from the nearest post its team spawns at. In a 2004 battle it is the length of the map's own route on foot, so a post on the deck above is as far as the ramp makes it; without a route, and in 2005 battles, the flat distance |
| Neutral post | x1.5 |
| Standing destructible enemy objective (Hoth's generator, Geonosis' ships, Endor's bunker) | x2 |
| Crowding | past 6 teammates already sent there who can take it, weight / (1 + (n - 6) / 6). At a post not the team's own that soldiers of that side came within 60 m of in the last 20 s without meeting an enemy, from 4 teammates on, weight / (n - 2): an open post takes an attack, not the whole team |
| A post that threw back two pushes (below) | x0.3 for 30 s |
| A friendly post whose capture meter runs against its owner, and for 8 s after unless it gets another owner | a candidate at x2 (authored value, or 100 when it has none) |

With nothing worth drawing it falls back to Classic's uniform pick.

Wherever Enhanced counts soldiers for a post, it counts as the capture rule
does: living, on foot, not grabbed, of a class that takes posts and not kept
from this one by the mission's script (`CapturePosts` for one soldier,
`AICanCaptureCP` for a team's bots). The heroes of the 2004 game and the crews
of vehicles go along, but never fill a soldier's place. Nor does a soldier who
cannot come: one under a player's order (follow, hold, get in or get out), or a
2005 bot whose mission goal has him elsewhere.

A post under attack also calls in soldiers within 80 m until 4 defend it (6
within 120 m in a 2005 battle), nearest first: free to come as above, not
fighting, not standing in another post's capture region and not defending
another post under attack. The owner's team and its friends share these places.
As many heroes, and friends who do not take posts for the owner's side, may
come beside them. Each of the two calls is made again after 10 s at the
earliest, and neither delays the other. The capture meter is what the player
sees on the HUD; no hidden enemy count is read.

The patrol asks every 5 s whether its post is now a spawn point, and draws
another when it is. At a post under attack the same number of defenders stay
instead, those nearest to it (`Core::enhanced_holds`). The others go to
another post, or stay too if there is none to take. Everyone moves on once the
attack is over.

Classic only answers once the post has gone neutral: up to 5 of the first 10
bots found within 60 m, for each team friendly to the last owner. Enhanced
answers once for the side that lost it (`Core::enhanced_recapture`). It looks
past those ten, leaves the bots who are taking or defending another post to it,
and sends up to 5 soldiers who take posts for that side. Up to 5 heroes or
crews may go with them. Locals friendly to both armies take posts for nobody,
so they are not sent.

A bot under a player's order keeps it through all of this. A post he is given
meanwhile waits until the order ends. Bots also board vehicles on their own and
call each other aboard. Those orders give way to a new post, as in Classic.

### Attacks on a held post

The bots of a side attack a post from what their own soldiers met on the way
(`rust/sim/src/ai/control/assault.rs`), in both games:

- **Reports.** Once a second each soldier sent to a post tells of the enemy he
  sees within 60 m of it. He is held up when he has stood and fought for 2 s. A
  soldier who falls on his way reports the place, for the post he was sent to
  and not the one drawn for his next life. The held place lies up to 15 m in
  front of the enemy, outside the capture region. An enemy on the far side of
  the post from him holds no part of his way. Reports last 20 s. Nothing else is
  known: no unseen enemy, no spawn and no count of defenders.
- **The way is held** when at least two such reports stand, one of them from a
  soldier held up or fallen, and nobody of the side who can take the post is in
  it.
- **Going round.** `MapNavigation::survey` searches the map's planning graph
  back from the post, for the usual way and for one that stays 10 m clear of the
  held places. A teammate already on a link adds 4 m. The second way is taken
  when it is no longer than the usual one plus 70 m, 20 m more per soldier held
  up and 40 m more per soldier fallen (120 m at most), and no longer than 220 m
  in all. Only a soldier whose usual way is held is sent round. One who comes by
  a clear way already goes on. Many 2004 planning graphs draw a deck far from
  its real height (Cloud City's upper one 17 m too low), so held places,
  soldiers and points of the way are compared at the height the graph gives
  their floor. With at least three attackers outside but within 130 m and two
  who can go, a third of the attackers go, two to four, nearest by that way
  first and those not in a fight before the others. The rest keep the enemy busy
  in front.
- **Commitment.** They break off an ordinary fight to go. Nobody is sent whose
  enemy is within 15 m, or while a player's order, a mission's target, a repair,
  a vehicle or a step out of danger holds him. They walk the way link by link,
  so the route tables of the game cannot lead them back to the held door. They
  stop only for an enemy within 15 m, go on when that fight has carried them
  farther apart, and have the way's length at 5 m/s plus 20 s, 30 to 100 s in
  all, to get in. When more than half are lost, the rest rejoin. A way that
  cannot be walked is reported as held for 45 s.
- **One way in.** With no such second way, or fewer than two who can take it,
  soldiers wait 25 m short of the held place, facing the post, until four of
  them (or all) are there, 14 s at most. One more than 80 m from that place is
  not called back to it. Those in a fight break it off for this, unless their
  enemy is within 15 m (25 m in the 2005 game). Then they and those at the door
  go in together for 22 s. With fewer than two who can fall back, all within 130
  m of the post go in from where they are. They stop only for an enemy within 10
  m (12 m in the 2005 game), and go on when he is farther than that. A gathering
  that ends with nobody free to go in is no push. If nobody gets in on two
  successive pushes, the nearest four keep attacking. Of the others, only the
  farthest soldier more than 60 m away and out of combat draws another post.
- **A post taken past an enemy** in the last 20 s keeps its nearest soldiers for
  25 s, 3 in the 2004 game and 4 in the 2005 game. The others go on at once. A
  post nobody defended keeps nobody.

All of this is for posts that soldiers take by standing in them. A target to destroy
and a craft that spawns troops keep the choice above alone.

Only soldiers who count for the post, as above, are sent round, gather or
cover. Heroes who take no posts go by the usual way, and so do snipers and
droidekas. A player's order or a mission goal ends a bot's part at the next
look, and a post under attack does not call soldiers who are going round. The
extra weight and the walks change no speed, damage or sight. A map without a planning
graph has no second way to offer and plays as before.

`AttackTrace` samples each attack six times a second. It records first contact,
entry direction, the meter, capture, how long the side held the post and losses.
`taken_after_observed_flank_entry` counts captures after the trace saw a flanker
inside the enemy post. `taken_without_observed_flank_entry` counts the other
captures on attacks with a flank assigned. A soldier can enter between samples
just before the post changes hands. Neither count shows who caused the capture.

Run the same battles and seeds on two builds.

```sh
BFE_ATTACKS=bes2,mus1:cw:con BFE_ATTACK_SEEDS=1,2 \
  cargo test --release -p bfe-client --test world_digest attack_trace -- --ignored --nocapture
```

### Posts on two floors (2004)

Enhanced measures the walk to a post's capture centre. Before deployment it
measures from friendly capture centres too. On Kashyyyk Docks a marker at
the far end of a dock can put the route on the upper walkway, even when
bots can walk straight from the capture area to the beach. A post without a
capture area uses its marker. If there is no route, the flat distance still
uses the markers.

Bespin's Cloud City stacks its posts: decks 17 m above the corridors that
pass under them. The original walks straight to any place within 50 m on the
map, whatever its height, and draws its point in a capture region without
asking which floor the point's route ends on, so a bot could end up standing
under its post. Classic keeps that. Enhanced takes the route when the place is
more than 8 m higher or lower, and draws the point again, up to three times
and then the region's centre, when the walk to it from the centre is 150 m or
more.

### Spawning

At first deployment and on respawn, a bot normally uses the friendly post
nearest its objective on the map. On Cloud City that brings part of an attack
in on the lower floor. Choosing the shortest walk for deployment kept sending
both teams back to fight on the same deck. In both
games, bots in even roster slots can instead deploy near an empty vehicle
their team can board. The vehicle must be within 40 m of a friendly spawn
with no soldier bot on foot within 15 m of the vehicle. Classic picks a
post at random. The player's own spawn choice is unchanged.

### Space Assault

The missions give every soldier the same goal: roam and fight. In Classic he
does just that, and about three in four deploy as pilots, for half as many
craft. In Enhanced each roster slot has a duty, the same in both teams:

- **Pilots**, half of the team, deploy as a pilot class on their own ship,
  never at a transport landed in the enemy hangar, and take a starfighter.
  While roaming on foot, a pilot without a seat claim can stop to repair a
  nearby friendly or neutral ammo or medical droid with a walking route
  from his deck. He can rebuild a wreck if his cutter supports it. One
  pilot claims the job, gives way to combat and resumes his usual duties
  when the droid is back at full health. If the walk fails or takes more
  than 20 seconds, he releases the job and skips that droid for 30 seconds.
- **Guards**, a quarter, deploy as marines on their own ship and take no
  craft. They walk between its critical systems, crew its guns and go for any
  enemy who came aboard.
- **Boarders**, a quarter, deploy as marines at a transport landed in the enemy
  hangar, or ride one over. A transport waits for its free seats to fill, up to
  30 s. Aboard the enemy ship each picks one of the critical systems he can
  walk to and makes for it, shooting at soldiers on the move without stopping
  for a fight. The ship's own guns in the passages come first: he stops at 60 m
  from one that sees him and brings it down, usually with a rocket, and it stays
  down for those who follow. After 12 s in reach of a system without doing it
  damage, or 60 s in all, he leaves it for 12 s, then picks again. In test
  battles boarders did up to two fifths of a team's damage to the systems, and
  starfighters the rest.

Those guns miss a bot on foot six times as wide as in Classic, where they cut
down everyone who comes. They aim at players as in Classic. A soldier who
attacks a building, in any Enhanced 2005 battle, takes the weapon that hurts it
most.

Space battles without critical systems (Capture the Flag) keep the missions'
own roles.

### Rounds and parked craft

Not a bot rule, but chosen by the same setting: it holds in a 2005 Space
battle with Enhanced bots or with no bots (`ai=enhanced`, `ai=off`), and not in
a Classic one. A server whose `config.json` names no `ai` is Classic.

The 2005 game's own hull for a craft can close an opening that is drawn open:
the Republic gunship's troop bay is sealed by a surface nobody sees. Classic
keeps that hull, and rounds stop on it from either side. (In the original
program a hull made of a mesh stops only rounds that meet its outer face, so a
man in the bay could shoot out and nobody could shoot in. Classic does not
reproduce that.) Everywhere else:

- a craft that stands landed stops rounds where it is drawn (`ParkedShots`,
  `rust/sim/src/space/flight.rs`): what is seen through an open bay can be shot
  through it, in and out. Glass stops rounds. A craft taking off, flying or
  landing, and every soldier's footing against one, keep the original hull;
- a soldier's crosshair ray meets the hull his rounds meet;
- nobody stays closed in that hull. A soldier inside a craft that stands
  landed, because it landed on him, was made round him or he got in, is put
  where a person getting out of it stands, or on its top if no side is clear,
  and never inside that craft or one beside it.

A library or a mod without craft rigs, or with a rig that cannot be posed,
keeps the game's hull. The content fingerprint leaves the rigs out: online the
server alone decides what a round strikes, and a client uses the drawn hull
only for names over people and the reticle's colour. A recording of an Instant
Action battle is simulated again, so it keeps a digest of what its battle took
from the rigs, and does not play with others.

### Objective focus

On the objective run (walking to the post, or the patrol taking a post that
is not yet the team's), the trooper, scout and repair agents:

- stop to fight a seen enemy only within 20 m (Classic: anyone the sight scan
  picks up, out to about 60 m). Farther ones they shoot at as they walk:
  Classic's objective agents already track, aim and fire on the move, so
  nothing new was needed for that;
- check a heard enemy only within 12 m (Classic hears moving and firing
  enemies through walls, out to its weapon's range, and turns to look);
- answer a shot or a hit only from within 25 m, and otherwise turn toward the
  shooter for 2.5 s so their own scan can find him;
- inside the capture region, stay: they fight from where they stand.

A bot whose class takes no command posts (the heroes of the 2004 game) has
nothing to hold still for: inside an enemy post's capture region it answers
enemies as Classic does, and with nobody to fight it moves to another point of
the region every 3 to 6 s instead of waiting for a capture it cannot make.
Classic keeps the game's wait.

Off the run (defending a friendly post, sniping, laying mines) Classic's
policies apply, except that a heard enemy checked in the last 10 s is not
checked again (the Mos Eisley look-round). Grenades are always dodged.

### Infantry rockets

Against a vehicle a soldier can prefer a missile launcher over a larger
magazine or the 2004 grenade roll. The loaded launcher must be in its
preferred range, pass the target checks and score more damage than the
ordinary choice. The target must also be farther away than the blast
reaches, so a mod's launcher with a very wide blast is not picked only to
be held at the trigger. The 2005 AI can also make this choice against turrets
and buildings. Stock 2004 infantry torpedoes exclude the building category.

At the trigger the bot needs a live target, ammunition and a clear line
from the eye to the aim point. The bot estimates the blast centre 0.2 m
outside the first surface of the target on that line. If the ray meets no
solid body it uses the aim point. The bot holds fire if the blast could reach
the shooter, a friendly soldier or a friendly droideka, even with team
damage off. A close shot outside that blast can still be the only useful
choice inside the launcher's preferred minimum range.

`FireControl::rocket_hold` records the check that stopped a press this
tick. It does not predict motion during the wind-up or flight, change
locks, reloads or guidance, or cancel a salvo already underway.

Mine placement still uses the [class job](ai-classes.md) and requires a
minefield hint. A map without one offers that helper no placement sites.

### Aim

Classic filters each bot's gun through the side's skill curves: an
acceleration limit and damping that make low skills slow to settle, extra
spread per shot (2.7 times a player's at skill 4) and extra sniper error.
Enhanced replaces that filter with one model, the same for every bot:

- **Reaction:** a new target is not fired at until a reaction time has passed:
  log-normal around the tier's median, never under its floor. A target lost
  for under 1.5 s and found again needs no new reaction.
- **Error:** the gun points off the body's aim by a wandering angle,
  correlated over 0.25 s, of size `sigma25 x (0.7 + 0.3 x clamp(d / 25, 0, 4))
  x (1 + 0.5 x own speed fraction)`, halved through a zoomed sniper scope.
  At acquisition a bias of 2.5 sigma is added, fading over the convergence
  time.
- **Slew:** the gun turns no faster than the tier's rate.
- **Weapons:** the player's rules. No extra spread per shot (curve B) or
  sniper error (curve S), and the player's spread floor (a player's kick
  starts at, and recovers to, minus SpreadThreshold; a Classic bot's never
  goes below zero), so a bot's first shots are as tight as a player's.
- Each bot gets a stable +-10% skill variation for the match.

| Tier | Reaction median / floor | Convergence | sigma25 | Slew |
| --- | --- | --- | --- | --- |
| Easy | 450 / 300 ms | 650 ms | 3.0 deg | 120 deg/s |
| Normal | 330 / 220 ms | 480 ms | 1.6 deg | 160 deg/s |
| Hard | 250 / 170 ms | 350 ms | 1.0 deg | 200 deg/s |

Reaction, convergence and slew are the design's initial values. sigma25 was
tuned by measurement (next section).

## Tuning

The initial sigma25 (1.2, 0.8 and 0.5 deg for Easy, Normal and Hard) proved
too deadly once bots had the player's spread rules: Normal bots hit with 30%
of their rifle rounds, against 18% for Classic Medium's enemies, and killed
half again as often. The goal chosen instead: **Enhanced Normal's bots, on
both teams, shoot about as well
as Classic Medium's enemies**, so switching to Enhanced does not make the
enemy deadlier than the player knows it, it makes his allies as good. Hard is
a step past Classic Hard's enemies, Easy about Classic Medium's allies.
Sweeping the error scale over four maps (Theed, Mos Eisley, Hoth, Kashyyyk
Docks; 3 minutes each):

| Error scale (x initial sigma25) | Normal rifle hits/shot (allies / enemies) | Sniper |
| --- | --- | --- |
| 1 | 31% / 28% | 22% / 16% |
| 1.75 | 22% / 17% | 6% / 5% |
| 2.5 | 18% / 13% | 6% / 4% |

Scaling hurt snipers far more than rifles (their shots are long), so a zoomed
scope now halves the error, as a player's scope shrinks his. A second sweep
per tier at twice the initial error, over those maps plus Cloud City and Yavin
Temple, gave Normal 20% / 16% rifle hits, Hard 25% / 21% and Easy 18% / 13%;
Easy was widened a little more for the table above. These are starting
points for play-testing, all in the aim profiles and model
(`rust/sim/src/ai/combat/enhanced.rs`, `profile` and the model constants)
and the Enhanced objective and focus numbers (`control/mod.rs`).

## Measuring

The results below predate the native AI. Those measurements ran
whole headless battles, the player idle at his post, every bot sampled once a
game second, and printed, per side: where bots spend their time, the lives that
ever stood in their objective's capture region, captures per minute, hits per
shot by weapon family (damage events on enemies per round, on-foot bots), and
interrupts per minute by cause.

Results over Theed, Mos Eisley, Cloud City, Yavin Temple, Kashyyyk Docks,
Hoth, Geonosis and Rhen Var Harbor, seeds 1 and 2, 5 minutes each (80
battle-minutes per row), with `--endless`. Each pair is the player's team /
the other team:

| AI, tier | Lives reaching their objective | Captures a minute | Neutralized a minute | Time on objective | Time in combat | Rifle hits/shot | Kills a minute |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Classic Easy | 2% / 4% | 0.11 / 0.11 | 0.11 | 44% / 48% | 32% / 28% | 13% / 11% | 17 / 15 |
| Enhanced Easy | 13% / 18% | 0.34 / 0.29 | 0.53 | 53% / 54% | 26% / 24% | 12% / 11% | 19 / 17 |
| Classic Medium | 4% / 4% | 0.15 / 0.12 | 0.19 | 45% / 48% | 29% / 26% | 11% / 18% | 15 / 17 |
| Enhanced Normal | 13% / 17% | 0.42 / 0.44 | 0.75 | 59% / 58% | 20% / 19% | 19% / 16% | 23 / 21 |
| Classic Hard | 2% / 7% | 0.07 / 0.20 | 0.15 | 45% / 50% | 32% / 27% | 7% / 20% | 13 / 22 |
| Enhanced Hard | 15% / 16% | 0.36 / 0.40 | 0.69 | 62% / 62% | 18% / 17% | 24% / 21% | 23 / 23 |

"Time on objective" includes sniping, mining and repair jobs; the rest is
vehicles, boarding and recovery. Posts change hands about three times as
often, and the player's allies shoot as well as the enemy. Bots also kill
30 to 40% more often at the same hit rate, because more of them meet at the
same posts, so tickets run down sooner: a point for play-testing.

Stuck bots (historical measurements, seed 1, 5 minutes, Normal against
Classic Medium), stuck bot-seconds a minute: Theed 1.4 against 0, Mos Eisley
18.6 against 32.6, Cloud City 24.4 against 46, Hoth 6.4 against 15. More bots
walk, so stuck-recovery starts more often (7 to 12 a minute against 3 to 10),
but fewer stay stuck.

## Not yet

The planned Enhanced design goes further. Still to build:

- a team commander that allocates squads between attack, threatened posts
  and a reserve by travel time and ticket value, instead of each bot drawing
  its own post;
- perception limited to what a bot could see or hear (no hearing through
  walls, rain and fog), threat-aware routes for bots who are not sent round a
  held post, cover, and small fireteams;
- Enhanced vehicle and turret behavior, and Enhanced killable heroes;
- an Expert tier, and calibration against human players' win rates.
