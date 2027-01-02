# Vehicles and the unified flight model

Every aircraft uses the same flight model, regardless of the map's source game.
Each craft flies as its own ODF has it in the 2004 game: its speeds, how fast
it turns and pitches, how it leans into a turn and levels its wings, its lift
off a pad and its landing (see [Movement](#movement)) and its pilot's chase
camera and fields of view (see [Camera](#camera)). Boost, tricks,
the landing prompt and the combat assists are the port's own tuning, shared
by class. Manual roll and roll lock are available only in Battlefront II.
Imported meshes, seats, hardpoints, weapons and collision geometry remain
assets.

## Changing ground vehicle seats

In Battlefront II an armed ground seat keeps its own aim when its occupant
leaves. An empty gun rides with the hull as it turns, pitches and banks.
The next occupant takes that direction. A hull steers to its driver's
heading, so a new driver keeps the gun's elevation and starts along the
hull. Steering and pending mouse input still end with the old driver. Each
viewer poses an empty gun directly from the seat angles, within each
barrel's limits. On the hull a player drives, those angles turn with the
hull as it is drawn. Target convergence and turn lag apply while the gun
is manned.

## Hover fins

A Battlefront II hover with a `FinAnimation` of nine poses uses the clip in
its side's animation bank. A clip can hold its last pose twice. Its forward and reverse motion selects a row
either side of neutral. Strafing and turning blend the poses across the
row. The client estimates both inputs from motion so passengers and
observers can see the same response. The fin clip leaves gun and barrel
nodes to the seat controls.

## Moving tracks

Battlefront II vehicle rigs keep the material names used by `WheelTexture`.
Two tracks can use the same image and move independently. No other material
name is written, so only a side whose vehicles have wheel sections
changes. Each wheel section scales signed travel along the hull and its
change in heading into texture offsets. Each drawn vehicle keeps its own offsets when stopped. An army
prepared before the names were kept draws its tracks still. The next step
of the preparation's generation repeats just those armies.

## Flight model

Aircraft integrate at 60 Hz and render interpolated position and quaternion;
ground vehicles keep their own implementation. Projected heading, pitch and
bank fields are read-only telemetry for shared seat and AI services. There is
one flight path: no handling selector, and unknown saved settings are
discarded when a profile loads.

## Module layout

A craft's flight is `rust/sim` (`flight`); a craft's tick runs there for the
world and for the pilot's prediction alike:

| Module | Responsibility |
| --- | --- |
| `rust/sim/src/flight/config.rs` | Four class configurations; a craft's class from its name; shared live tuning |
| `rust/sim/src/flight/model.rs` | One 1/60 s step: quaternion dynamics, flight states, tricks, swept contacts and boundaries |
| `rust/sim/src/flight/fly.rs` | A flyer's tick: its crew's aim and its flight |
| `rust/sim/src/flight/controls.rs` | A pilot's flight keys from held keys, queued actions and the game pad |
| `rust/sim/src/flight/targeting.rs` | A craft's assist target and lock, and missile navigation |
| `rust/sim/src/flight/ai.rs` | A bot pilot's stick and altitude stage, through the same model |
| `rust/sim/src/flight/gear.rs` | Landing gear, gear doors and S-foils from each craft's takeoff clip |
| `rust/sim/src/flight/pose.rs` | The craft's pose at the tick, leaned into its turn |
| `rust/sim/src/flight/pilotless.rs` | A craft in flight that nobody flies |
| `rust/sim/src/flight/state.rs`, `store.rs` | What a hull keeps for flight, between the store and the tick |
| `rust/bfe-presentation` (`cameras`) | Rolling chase and cockpit cameras, clearance and view blend |

The vehicles' phase of the world tick owns the fixed-step model and the
weapon and seat integration. The battle HUD (`rust/bfe-render`
(`hud_model`)) draws a craft's seat as it draws any vehicle's; see
[The HUD aboard a craft](#the-hud-aboard-a-craft). Flight missiles are
rounds of `rust/sim` (`ordnance`). The entity protocol carries the flight
state and quaternion (`rust/sim` (`wire`)); the client interpolates them
for drawing.

## Controls and behavior

Mouse X/Y drive a clamped, recentering virtual stick. The stick turns and
pitches the craft about its own axes; the craft turns flat, its frame level
and its drawn hull leaning into the turn. Starfighter sensitivity,
invert-Y and response curve are independent from infantry settings. As in both
games, moving the mouse up raises the nose; STARFIGHTER INVERT Y turns that over. The controls
menu rebinds flight keys, mouse buttons and seat-wheel directions. Pointer lock
uses the game's existing play-session pointer capture.

**STARFIGHTER > MOUSE CONTROL STYLE** (both games) chooses what the mouse does
in a pilot's seat. CLASSIC, the default, is described above. MODERN moves a
cursor held in a circle about the reticle, and the cursor stays where it is left.
The craft turns and pitches toward it, faster the farther out it is, and the
mouse never rolls. A ring marks the cursor, with dots leading to it. The cursor
starts at the centre on entering a craft. It is sent as a gamepad stick on the
same two axes, so the stick's dead zone applies, and a gamepad stick past it
steers instead. In MODERN, CURSOR BOUNDS (100% to 300%) takes the place of
STARFIGHTER RESPONSE: a wider circle needs more mouse travel to reach its edge.
The cursor steers through the standard response curve. Hovers, walkers, turrets
and gunners are unchanged.

| Action | Default |
| --- | --- |
| Roll (Battlefront II) | A / D |
| Throttle / brake; release returns to cruise | W / S |
| Boost | Shift + W |
| Barrel roll / loop | Alt or Right Ctrl + direction / double tap |
| Immelmann | Caps Lock |
| Hold roll lock (Battlefront II) | Z or middle mouse |
| Take off / land | Space |
| Target lock (Battlefront II: next target / hold to release) | Q or Mouse 4 |
| Primary / secondary | Left / right mouse |
| Cockpit / chase | V; profile remembers choice |
| Enter / exit | E; in flight E bails out |
| Next / previous seat | 1 / 2 or wheel |

Gamepad: left stick yaw/pitch, right stick X roll (Battlefront II) and Y throttle/brake,
right-stick click boost, button 0 trick. Normal difficulty enables small-cone
auto-target assistance, shot correction and sticky input; Elite disables them.

The states are `Landed → TakingOff → Flying → Landing → Landed`, and
`Destroyed`. Space works as in the 2004 game's flyer update (docs/formats.md
"Flyer takeoff and landing") and refuses nothing: landed, the craft lifts
off; flying, it starts down wherever it is, at any height or speed; late in a
takeoff (progress past 0.75) it goes back down, and late in a landing (under
0.25) back up. Only a space map keeps its zones: there a landing starts only
inside one (`landingZones`, the port's).

The takeoff is the 2004 game's lift (see [Movement](#movement)): straight up
to TakeoffHeight over the pad, then over to flight. A hull resting on a
sloping pad or ground has corners below its surface; the lift's sweeps look
past what it rests in (`restingTop`), so it is not mistaken for something
overhead, and past what lies inside the box the parked hull fills: a pad's
structure it already overlaps (on Bespin's gunship pad `_16` it reaches into
a corner of the box at mid-height) does not hold it down, as the original
lifts it out. Under a roof the lift slides along it on its way over to
flight; anything else in its way holds it there, TAKEOFF PATH BLOCKED, until
the way clears (a bot's crew leave a craft held over its pad; nobody aboard,
it sets back down).

The landing is the lift run back: the craft goes out of flight over its
LandingTime while it sinks at LandingSpeed and comes to rest on the ground
under its middle (gear on it, else 0.15 m over it), on ground flatter than
0.9375 (about 20 degrees). Going along, its whole hull meets what it runs
into; going down, what lies under its wings does not hold it up (the 2004
game's craft meet the ground with the spheres about the fuselage their ODF
names), nor does what it will rest in, but its fuselage stops on what it
comes down on top of (LANDING PATH BLOCKED). On a steeper slope or over water
(the surface holds a flyer's origin up) it stays on its way down until the
pilot lifts off again; a hull it comes down on sends it back up.

World metadata accepts `flight: {space, ceiling, bounds: {min, max},
landingZones: [{min, max, floorY}]}`. Explicit bounds turn back every pilot. No
stock map has them: a player's craft is never steered at the map's edge, as in
both original games. The map's own boundary shows LEAVING BATTLEFIELD, the
team's order to return is spoken, and the count destroys a craft that stays
outside (docs/formats.md, "Leaving the battlefield"). Bots alone are turned back
at the horizontal extent of the map's collision geometry. Space omits world-up
leveling.

In Battlefront I a craft takes damage from the speed into a surface before
it slides. The hull's `CollisionThreshold` and `CollisionScale` use the
same directional quadratic rule as soldiers. A TIE bomber hitting a wall
squarely at 50 m/s takes 1.5 × (50 − 5)² damage, enough to destroy it.
Skimming the same wall at 5 m/s along its normal costs no health.
A normal touchdown uses the landing sequence above.

## Tuning

Speeds are metres/second, angular rates radians/second, camera offsets metres.
A craft's speeds, handling, lift and camera are its own ODF's (see
[Movement](#movement) and [Camera](#camera)). The port's own tuning, shared by
class, has its mutable source of truth in `rust/sim` (`flight`). Add
`?flightDebug` to show live controls and diagnostic geometry; the controls'
commands carry tuning changes to the simulation.

| Class | Battlefront II A/D roll |
| --- | ---: |
| Multi-purpose fighter | 2.8 |
| Scout fighter | 3.4 |
| Bomber | 1.8 |
| Attack transport | 1.3 |

Shared values: stick return 3.5/s, response exponent 1.35. Boost holds
MaxSpeed at twice the craft's Acceleraton (it never passes MaxSpeed) and costs
38% of the turn and pitch rates. The landing prompt (TO LAND, and where a bot
presses the key) shows over ground within 18 m under the hull flatter than
0.9375, where a landing soon settles; the key lands anywhere. Power capacity 100, boost
drain 25/s, recharge 12/s; tricks cost 30, shared cooldown 1 s, input window
.3 s. Barrel roll .6 s with 12 m lateral displacement; loop 1.8 s; Immelmann
1.5 s. A 2004 pilot switches views immediately. A Battlefront II ground-map
flyer blends between chase and cockpit over .25 s.

In Battlefront I each of a craft's weapons finds its own target, by the same
search a soldier's launcher uses ([weapon targeting](weapon-targeting.md)),
in every seat that has one. There is no lock key: a launcher locks whatever
stays in its cone, by its own range, angles, time and target flags. The X-wing,
TIE bomber and Jedi starfighter track vehicles within 150 m and lock in 1 s, the
cloud car's gunner within 175 m in 3.5 s. The LAAT/i's missiles come from a plain
weapon, not a launcher: they home at once on the enemy under the crosshair,
soldier or vehicle, up to 250 m, and show no lock.
In Battlefront II craft over a ground map the pilot asks for a lock by key.
The general flight targeting defaults are 1600 m, 15°/25° and 1 s, with
.3 s grace for lost sight. A Battlefront I craft's missile is an ordinary one: it flies at its
ordnance's own speed, for its own life, and turns toward its target at its own turn rate, as the
original's does. Missiles from Battlefront II craft over a ground map use proportional navigation
gain 3.5, speed 180 m/s, turn cap 1.1 rad/s, lifetime 8 s, seeker half-angle 15°, toward the same
point of a vehicle as every other homing missile ([weapon targeting](weapon-targeting.md)). A powered roll
exceeding 8 rad/s inside 300 m breaks seeker tracking; tracking loss is irreversible.
This is the port's own counterplay tuning.

In Battlefront II space battles nothing is locked by itself. Each seat of a
craft, and each chair that works a ship's gun, holds one target
(`rust/sim/src/space/targeting.rs`):

- A press of the lock key picks the enemy under the sight, or else one that is
  near and near the aim. A pilot can pick any way round; a gunner's target has
  to be near the sight. Quick presses go round all of them, and holding the key
  for .3 s lets the target go.
- The target is kept wherever the seat aims, until it is gone or has been out of
  sight or range for 10 s (2 s for a gunner). The ranges are the ones the seat's
  first weapon states, 20 km for the fighters.
- A launcher locks on that target by itself, while it is loaded, sees the target
  and has it within 26 degrees of the aim. Outside that the lock starts over.
  Stinger missiles take .1 s, torpedoes 3 s. Holding the trigger keeps the
  lock for successive shots at the same craft. Once firing ends or the launcher
  reloads, it needs a fresh lock. A seat can also mark a ship's systems, but
  missiles lock on craft only.
- The corners around a ship show which target the seat picked. The launcher's
  mark closes and turns as it acquires that ship. Online it shows a full lock
  when the display reaches the update that confirms it, even if the whole
  acquisition fell between updates. Picking the same live ship again without
  dropping the lock keeps its progress.
- A missile speeds up from its own launch speed, reaches its full turn rate after
  a second and follows its target until one of them is gone. It steers at the
  middle of the craft. While the craft flips (a loop or an Immelmann) it steers
  10 m below it. For as long as the craft rolls it steers 17 m beside it, on the
  side it slides away from, so a roll at the right moment throws it off.

Bots keep their own rule for the locks of their weapons.

## Movement

Every vehicle's speeds come from its class's ODF, read the way the 2004 game
reads them (`rust/sim` (`vehicles::build`)). The client's local world thread, the
dedicated server and a client's prediction copies all build hulls
through it, so a vehicle is as fast online as offline, for the player and for
the AI. A key the ODF leaves unset takes the original's class default, and a
key authored after a later seat's section still belongs to the class (the
AT-ST's AnimationSpeed). The extractor keeps keys it can't name as their FNV-1a
hash (`MinSpeed` is `fbe2eb62`, `MidSpeed` `838bda20`); the runtime reads
either.

- **Flyers** (after the original's flyer update; the speeds and rates are per
  second of the update's own time step, so in m/s and rad/s as written). The
  stick sets a target speed: MidSpeed released, MaxSpeed held forward,
  MinSpeed held back, in proportion in between. The speed along the nose moves
  to it at a constant Acceleraton (m/s²) from the speed the craft is flying at
  along its nose, so a bump slows it and so does the takeoff. The port's W/S
  throttle and release to cruise drive this range. A MinSpeed below zero flies
  backward: the LAAT/i and the MAF hover at a MidSpeed of 0.
  - *Turning.* The mouse asks for a turn at TurnRate and a pitch at TurnRate
    too (the original gives a player on the mouse TurnRate for both; a
    bot's stick pitches at PitchRate). Each rate follows the stick at its
    filter, TurnFilter and PitchFilter: an update moves it the filter times
    the time step of the way. The craft turns about its own axes and its
    frame keeps its wings level, rolling back at LevelFilter (the roll rate is
    LevelFilter times the height of its side axis), so a turn is flat: the
    snowspeeder holds a 26.7 m circle at cruise (40 m/s at 1.5 rad/s) with
    the stick hard over, 13.3 m at MinSpeed. The drawn hull leans into the
    turn by BankAngle times the turn rate times the speed over MaxSpeed (38°
    for the snowspeeder turning hard at cruise, 69° at full speed), eased at
    BankFilter;
    the frame the craft flies by, which the chase camera follows, does not
    lean. In 2004 the wings level even when a roll key is held. In Battlefront II
    A/D roll the frame and the wings level again on release over a ground map.
    A direction still selects the side of a barrel trick in either game.
  - *The lift.* Space starts it: the craft rises at TakeoffSpeed, an eighth of
    it on its pad and all of it TakeoffHeight up. Once its origin is
    TakeoffHeight above where it rests (LandedHeight) it goes over to flight
    in TakeoffTime, its climb fading and its speed along the nose growing; it
    leaves slow (about 5 m/s) and speeds up at Acceleraton. The stick turns
    it as much as it has risen and pitches it as much as it has gone over
    (the original's own pitch leveling during the lift, added each update,
    is taken at the port's 60 Hz); its nose and wings level meanwhile. The
    snowspeeder rises 4 m and flies 2.2 s after Space, at cruise at 3.3 s.
  - *The landing* is the lift run back: its progress runs out
    over LandingTime, its speed along the nose fading with it, while it
    sinks at LandingSpeed, an eighth of it at the ground and all of it
    TakeoffHeight up; the stick turns and pitches it as in the lift. An
    X-wing (LandingTime 2, LandingSpeed 5) with the throttle released
    glides on about 50 m and sinks 5 m in its first 2 s, then comes
    straight down at 5 m/s.
  - *Defaults* for keys a class leaves unset: MinSpeed 10, MidSpeed 20,
    MaxSpeed 30, Acceleraton 5, TurnRate 2 (the original raises any lower
    TurnRate to 1.5, so every 2004 fighter turns at 1.5 rad/s), TurnFilter 10,
    PitchRate 1, PitchFilter 10, BankAngle .5, BankFilter 2, LevelFilter 3,
    TakeoffHeight 5, TakeoffTime 5, TakeoffSpeed 3, LandedHeight 0,
    LandingTime 5, LandingSpeed 3. The turn
    and pitch keys are the body section's own; a gunner's section has its
    own.
  - *Not ported:* StrafeSpeed and StrafeRollAngle (A/D slide and lean the
    craft sideways in the 2004 game; no fighter sets them, the LAAT/i and the
    MAF slide at 15 m/s in the original), ThrustPitchAngle (the
    nose leaning with the throttle; no 2004 flyer sets it), a gamepad's turn
    ramp (its yaw grows from PitchRate to TurnRate over a second of the stick
    held over), and the pull-up near the floor and ceiling (the port
    recovers from its flight ceiling instead).
- **Hovers** (and the Hailfire): the speed along the hull moves toward
  ForwardSpeed (ReverseSpeed backing up) and across it toward StrafeSpeed, at
  Acceleration with the stick held and Deceleration released. The hover's key
  is spelled `Acceleration`; flyers and walkers use `Acceleraton`. Defaults:
  ForwardSpeed 20, ReverseSpeed 10, StrafeSpeed 15, Acceleration 10,
  Deceleration 5.
- **Walkers and animals** (AT-AT, AT-TE, AT-ST, spider walker, tauntaun,
  kaadu): no speed key moves them. The hull follows DummyRoot's travel in the
  walk clips, each clip lasting its frame count at 30 fps over AnimationSpeed,
  so the pace is the two steps' travel over their frames at 30 fps, times
  AnimationSpeed. Backward plays the same steps in reverse at the same pace.
  The 2005 game does read MaxSpeed. Neither game's walker class reads
  MaxStrafeSpeed: a walker only moves along its heading, and A/D turn it
  ("Steering a walker"). Neither carries sideways speed through a turn: only what it
  slides along moves it off its heading. In 2004 MaxSpeed only tells the AI what to expect.
  How fast a walker starts and stops (its Acceleraton, and for an animal its
  gallop reached in 1/Acceleraton s) is the port's.

| Vehicle | Top speed | Released | Held back | Rate (m/s²) |
| --- | ---: | ---: | ---: | --- |
| X-wing, Geonosian fighter | 82 | 50 | 20 | 30 |
| Snowspeeder, TIE fighter, droid starfighter | 72 | 40 | 20 | 30 |
| Jedi starfighter | 72 | 45 | 20 | 30 |
| Cloud car | 72 | 20 | 20 | 8 |
| Y-wing | 60 | 35 | 20 | 15 |
| TIE bomber | 50 | 30 | 20 | 10 |
| LAAT/i gunship, MAF | 45 | 0 | -15 | 20 |
| Speeder bikes | 40 | 0 | 12 back | 30 / 40 |
| Hailfire | 30 | 0 | 16 back | 8 / 10 |
| STAP | 20 | 0 | 8 back, 4 aside | 8 / 10 |
| Gian speeder | 16 | 0 | 14 back, 8 aside | 5.5 / 9 |
| Skiff | 16 | 0 | 12 back, 4 aside | 5 / 8 |
| AAT, fighter tank | 12 | 0 | 10 back, 4.5 aside | 5.25 or 5.5 / 7 |
| Tauntaun, kaadu | 19.8, 19.5 | 0 | the same back | |
| AT-ST | 6.5 | 0 | the same back | |
| Spider walker | 3.0 | 0 | the same back | |
| AT-TE | 2.8 | 0 | the same back | |
| AT-AT | 2.2 | 0 | the same back | |

The flyers' handling (TurnRate as flown; the lift's TakeoffHeight /
TakeoffSpeed / TakeoffTime):

| Craft | Turn rate | TurnFilter | PitchRate (bot) | PitchFilter | BankAngle | BankFilter | LevelFilter | Lift | LandedHeight |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: |
| Snowspeeder | 1.5 | 5.75 | .8 | 2.75 | .8 | 4.5 | 5 | 2.5 / 3 / 1 | .5 |
| X-wing | 1.5 | 5.75 | 1 | 2.9 | .7 | 2.5 | 2 | 2.5 / 3 / 1 | 0 |
| Y-wing | 1.5 | 5.75 | 1 | 1.5 | .7 | 2.5 | 5 | 6 / 5 / 1 | 0 |
| TIE fighter | 1.5 | 5.75 | 1 | 2.9 | .4 | 2 | 2 | 2.5 / 3 / 1 | 0 |
| TIE bomber | 1.5 | 5.75 | 1.75 | 2.75 | .4 | 2.5 | 1 | 1 / 3 / 1 | 0 |
| Droid starfighter | 1.5 | 5.75 | 1 | 2.9 | .9 | 2 | 2 | 2.5 / 3 / 1 | 0 |
| Geonosian fighter | 1.5 | 5.75 | 1 | 2.9 | .8 | 2.5 | 2 | 2.5 / 3 / 1 | 0 |
| Jedi starfighter | 1.5 | 5.75 | 1 | 2.9 | .9 | 2 | 2 | 2.5 / 3 / 1 | 1.1 |
| Cloud car | 1.75 | 2 | 1.75 | 2.75 | .9 | 2.5 | 5 | 2.5 / 3 / 2.5 | 0 |
| LAAT/i gunship | 1.5 | 5.75 | .8 | 1.75 | .55 | 5.5 | 2 | 10 / 5 / 1.5 | 0 |
| MAF | 1.5 | 5.75 | .75 | 1.75 | .5 | 2.5 | 2 | 10 / 5 / 1 | 0 |

The tow cable needs the snowspeeder to circle inside 1.2 x CableLength of the
walker's leg (72 m). With the stick hard over it turns flat at 1.5 rad/s: a
26.7 m circle at cruise, 13.3 m holding S at 20 m/s, a circuit every 4.2 s
either way, so three circuits take 12.6 s.

## Camera

On Battlefront II terrain maps a debris declaration leaves the pilot's
control section active. Every later key of the class except the debris's own
still counts: cockpit eye, chase camera, speeds, acceleration, turning, energy,
guns and gunner seats. A gunner's section keeps its own settings.

The pilot's chase camera is the 2004 game's, on his section
(`rust/sim` (`flight`); the original's flyer camera, through its camera
section). It looks along the craft's nose with the craft's
up, pitched down by TiltValue, and turns toward that at AimTension (1/s); it
rests at TrackCenter in the craft's frame and TrackOffset (right, up, back) in
its own, walls pulling it in, and each of its axes eases there separately at
MoveTension (1/s: the share of the way an update moves it is 1 - e^(-rate x
step); MoveTensionX, Y and Z set one axis, a pair for its two ways). How far
that leaves it behind a moving craft depends on the step, so every frame keeps
the trail of 60 updates a second and the craft stays still in the picture at
any frame time. The frame
is the one the craft flies by, so the camera never leans with the drawn hull.
Its field of view is ThirdPersonFOV across, 48° unless the section sets one,
the vertical following the window's shape; it does not change with speed or
boost, and no motion blur is drawn aboard a craft. In the cockpit the eye is
EyePointOffset on the drawn hull, looking along the nose, at FirstPersonFOV.
In 2004 a view switch cuts directly to the eye or the unobstructed part
of the chase boom. Normal chase easing resumes from there. The pilot's reticle
marks where the nose points, above the middle of the screen by TiltValue.

| Craft | TrackCenter | TrackOffset | TiltValue | AimTension | MoveTension | FOV, chase / cockpit |
| --- | --- | --- | ---: | ---: | --- | --- |
| Snowspeeder | 0 3 -8 | 0 0 0 | 0 | 10 | 5.5 / 5.5, 2.5 up / 8.5 down, 6.5 | 48 / 60 |
| X-wing | 0 2 -4 | 0 2 6 | 5 | 20 | 4.25 | 48 / 52 |
| Y-wing | 0 2 -4 | 0 2 8 | 0 | 30 | 4.5 | 48 / 55 |
| TIE fighter | 0 8 0 | 0 0 14 | 5 | 20 | 6.5 | 48 / 52 |
| TIE bomber | 0 7 -10 | 0 0 14 | 7 | 20 | 8.5 | 48 / 56 |
| Droid starfighter | 0 2 -2 | 0 2 6 | 0 | 20 | 4.25 | 48 / 45 |
| Geonosian fighter | 0 15 13 | 0 -13 20 | 10 | 20 | 4.25 | 48 / 48 |
| Jedi starfighter | 0 1 -2.75 | 0 2.5 8 | 5 | 8 | 5 | 48 / 65 |
| Cloud car | 0 3.2 -10 | 0 0 0 | 5 | 20 | 8.5 | 48 / 48 |
| LAAT/i gunship | 0 10 -24 | 0 0 0 | 4 | 30 | 4.5 | 55 / 60 |
| MAF | 0 10 -40 | 0 0 0 | 0 | 20 | 4.25 | 48 / 48 |

## The HUD aboard a craft

A craft's seats show the battle HUD (`rust/bfe-render` (`hud_model`)) as any vehicle's do, as the
original has it (docs/formats.md, "Seated"): nothing in its HUD checks for a
flyer or for first person. The HUD reads the seat the client knows the
player holds afresh every frame (from the entity records' seat state,
`rust/sim` (`wire`)), so leaving a seat by any way takes its displays with
it.

- His own health stays on the top bar; the hull's goes in the panel under it
  with the class's `HealthTexture`, from any of its seats, over a pip per
  seat (his white, anyone else's green). Both fade with the group, as on
  foot.
- The seat's two channels fill the weapons panels; the seat's name
  (`VehiclePosition`: PILOT, MAIN GUNNER, BOMBADIER...) shows on both for
  2 s in place of the weapons' when he takes it. A cannon with no
  `IconTexture` (the TIE fighter's, the Jedi starfighter's) shows no icon.
- Both channels' reticles sit at one anchor: on the screen's centre line,
  at the height of the point 1024 m along the nose (as drawn: the frame the
  chase camera follows, `VehicleDriver.reticleDirection`), so above the
  middle by about `TiltValue` behind the craft and at it in the cockpit.
  Each is coloured by what its own weapon is on (the client targets channel 1
  apart); one with no art (the Jedi starfighter's
  cannon, the gunship's missiles) is four ticks out to its spread. A
  launcher adds its lock ticks and, locking, the diamond on its target and
  a green bar filling in its panel.
- The minimap turns with the craft's heading and reaches out to 250 m as it
  speeds up.
- Speed, power, altitude and boost have no display; the lock is the
  original's cursor alone; nothing is said on boarding, leaving or
  switching seats.

The port's own, for what its flight model needs, in the place and look of
the original's tool tips (white `gamefont_small` at 80%, centred in the
band from 80% to 95% down the screen, or above the instruments at 63% while
a cockpit is drawn; the PC game never shows a tool tip):
landed, the takeoff key and the original's `game.tooltips.flyertakeoff`
(SPACE TO TAKE OFF); low over ground the craft can settle on, the key and TO
LAND (the key lands it anywhere); a lift or descent held up, TAKEOFF PATH
BLOCKED or LANDING PATH BLOCKED while it is; a space map's NO LANDING ZONE
for 2 s; FLIGHT CEILING while the ceiling turns the nose down. All come
from the craft's plain state (`flightState`, `landingReason`,
`flightWarning`); the fade-in time is the HUD's own.

## Seat ownership and destruction

Mounted posing copies aircraft velocity into the soldier. Dismount clears
that velocity, airborne/dive/input state, mounted flags and aim overrides, and
resets interpolation. Release removes the driver, lease and unit seat links
idempotently, including hull destruction without a game callback. Destruction
still kills occupants through the normal combat rules. Respawn is infantry.

A seat change that arrives from the world runs full dismount cleanup. Lease
generations are validated after the state arrives, so old-life leases cannot
remount a respawned player while a valid seat for a new life in the same
packet remains valid. Releasing a seat also clears queued player actions. E in
flight bails out (below).

## Whose a vehicle is

A vehicle has one side, `Vehicle.team`, and everything asks that: damage and
friendly fire, blasts, repair, the hit marker, weapon medals, bots' and turrets'
targets, missile locks, mission scripts, the records sent to clients and the
driver's own prediction. `rust/sim` (`seats::hulls::lease_views`) sets it when the crew
changes:

- With anyone aboard, in any seat, it is the side of the first occupied seat.
- When the last of them is out, or before anyone boards, it is nobody's (0).
  A mobile command post (a class whose base is one of the `command` vehicles)
  keeps the side it had.
- A script may give an empty vehicle a side. It holds until the crew changes.

Both games have this rule.

`Vehicle.pad_team` is the side the pad sent it for. It changes in its life only when a
2005 post is captured whose pad makes the same vehicle for the new side (below).
Two rules ask that instead: a bot takes an empty vehicle only from a pad of its own
side, and the mission's destruction credit goes by it. A pad whose post is captured
sends its next vehicle for the new side.

## When an empty vehicle breaks down

After Preview 508 both games follow the originals' one rule (`rust/sim`,
`vehicles::abandoned`; the pads' part is `vehicles/module/f2/abandoned.rs`, the space
craft's `space/abandoned.rs`). Classic and Enhanced are the same. A pad's vehicle
that nobody sits in stands in one of three ways:

- **Kept**, its count of seconds at 0: inside the map's boundary, while it is
  somebody's (a mobile command post keeps its side) or its pad has no post.
- **At home**, its count resting: in its post's `ControlRegion` (not the capture
  region), while the pad makes the same class for whoever holds the post now. A 2005
  vehicle then counts as the new side's (`pad_team`); a 2004 one stays its first side's.
- **Left** otherwise. In the post's `ControlRegion` when the post makes another
  vehicle, or none because it is nobody's, it breaks down after 10 counted seconds.
  Anywhere else, with a destroyed post or outside the map, after 20.

The count goes up once a second, but not while a person on foot who could board stands
near: his sphere within 10 m of the vehicle's. Bots, droidekas and people in seats do not
hold it. Past the limit the vehicle loses `MaxHealth` / `DecayTime` (the pad's, 10 where it
names none) once a second, credited to nobody. A person near it stops that too, and somebody boarding
starts the count afresh. In 2004 the count is the pad's and outlasts the vehicle; in 2005
each vehicle has its own.

A pad's `ExpireTimeEnemy` and `ExpireTimeField` do nothing, as in the original.

The pad's next vehicle comes its `SpawnTime` after the last one was lost. When the post
changes hands, is lost to nobody or is destroyed in that time, the time starts afresh.

A 2005 mission's script can change who holds a post or destroy it on the first ticks.
Ground pads wait for that setup. They take back an empty vehicle placed for the wrong
side and can then make the new side's vehicle. A hangar pad has a single side and
class. If its post is lost, replacement craft wait until that side holds the post
again, then take the full spawn time.

## Boarding, leaving and seat controls

`rust/sim` (`seats::boarding`) holds the rules for everyone who sits in a vehicle: the
player (`VehicleDriver`), a network human (`rust/sim` (`wire`),
through `Vehicles.board` and his seat lease) and the bots (the Classic AI's
`canEnter` and `boardNow`, through `Vehicles.eligibleSeat` and
`Vehicles.board`).

- What E reaches (`mountInReach`): the nearest hull in reach ahead of him that
  he may board, else the turret he faces. In a jump, fall or jet he waits for
  his feet.
- Who may board (`boardingSeat`, as the original's eligibility test has it,
  docs/ai-vehicles.md): a hull anyone holds, in any seat, takes only that
  crew's friends (team relation above 0). An empty hull takes any person, from
  either side's pad, unless it is somebody's: an empty mobile command post takes
  only its own side's. A bot boards only an empty hull of its own side's pad or
  one its own side holds, and only a free seat. A person takes his last seat when it is free, else the earliest seat that is free
  or a bot holds; the bot moves on to the next free seat or gets out. Nobody
  takes a seat another person holds.
- Seat keys (`switchSeat`): on to the next seat that way that no other person
  holds; a bot there trades places with him. Leaving the pilot's seat lets go
  of the stick.
- Getting out (`mayLeave`, `Vehicles.vacate`, `VehicleDriver.exit`): a person
  may leave at any time. On the ground he is set down at a clear spot beside
  the hull, or stays aboard when boxed in. In flight he bails out beside the
  hull at its height (on the floor below when that is near), at rest and
  falling: the original's seat exit zeroes the soldier's velocity. The
  soldier's MaxFlyHeight push and the usual landing apply; a death region
  below kills him. A bot stays aboard a craft in flight. The last bot aboard
  takes the vacated seat; a person aboard is never moved.
- Killed on his seat (`leaveKilled`, for a bot or a network human through
  `Vehicles.vacate` with reason `killed`, for the player through
  `VehicleDriver.release`): he leaves it at once, where he rode. The original's
  death in a seat runs the seat exit without its search for a spot: the body
  stays at the seat, at rest, among soldiers again, and while the hull lives
  the last bot aboard takes the seat, as after an exit. The port drops the body
  from where it was drawn (under the pelvis, the soles where the lower foot
  was), its death clip under way, so the fall starts on the seat; the player's
  death camera starts as on foot. The original flings a dead rider (9 m/s along
  the round, lifted 0.4 to 0.7) only from a seat whose class sets hash
  `81bce0f9` to 0, which no retail class does, so nobody is flung. The hull
  stays for anyone: a hover with nobody at the controls slows to a stop at its
  Deceleration, as when its driver lets go of the keys.
- A craft nobody flies (`rust/sim/src/flight/pilotless.rs`): with anyone still aboard
  it holds its course with the stick let go. Empty, it comes down, its speed
  carried on and gravity bending its path, nose along the path, and is
  destroyed where it strikes the ground, a building, the water or a death
  region; its pad then builds a new one. The 2004 data has no `Eject*` keys,
  so this is the port's choice.
- Seat controls (`seatControl`, `seatInput`, `seatLook`, `seatScheme`): a
  craft's pilot flies it, the driver of anything else drives it, and every
  other seat only aims and fires. The key map (the flight bindings in every
  seat of a craft) and the keys are read for the seat held when they are
  read. The single player step, a network human's intent and the client's
  vehicle replay all build a seat's input with `seatInput`, so a seat change
  earlier in the tick (E, a seat key) cannot leave stale bindings behind.

`cargo test --locked --workspace` runs mounted movement, flight, boarding and turret
combat through the enclosing native world tick. `cargo test --locked --workspace`
covers the seat and input rules.

## Riders in the open

A rider shows on a seat with a pilot animation, and rounds meet him there
unless the section sets hash `2b60e217` to 0 (docs/formats.md "Riders"): the
speeder bikes, the STAP, the skiff's pilot and gunners, the fighter tank's
roof gunner, the gunship's passenger, the combat speeder's crew and the
AT-TE's main gunner, the tauntaun and kaadu riders. The snowspeeder's crew,
the cloud car's, the gunship's ball gunners and the fighters' pilots are out
of reach; the AT-ST, AT-AT, AAT and the other enclosed seats show nobody,
the player included: `VehicleDriver.presentRider` hides his body there every
frame, since each correction from the world shows it again (otherwise it
stands on top of the droid starfighter on Bespin: Platforms).

A hull seat can name a pilot animation the prepared banks lack: of the stock
2004 hulls only the gunship's passenger does (`standing`) without a stand-in
clip. Its rider plays his own standing idle, still on the deck whatever the
hull's speed and turns (`rust/bfe-presentation`, `units.rs`).

In both games, an enclosed first-person camera hides the exterior hull and
the protected riders aboard that particular vehicle. This keeps the rear
gunner out of the snowspeeder pilot's view. Open seats such as a roof gun
stay visible. Switching to chase view shows the crew again immediately,
even between network snapshots. Seat poses and hit detection keep running.

The seat's own `FirstPerson` model (cockpit, viewfinder, scope or camera frame)
is drawn over the view in both games, moved 1.5 m down and 1.5 m ahead in the
view's frame (a 2005 flyer's 1.7 m ahead). It follows the view's turn at
`CockpitTension` a second, so it lags a little in a turn. A model that closes
the whole 4:3 picture (a viewfinder, a walker's window) is widened to reach the
edges of a wider window. A 2004 walker's (not an
AT-AT's or AT-TE's) also moves with its steps, by a fifth of its body bone's
travel from its position on boarding or at rest. This fades with the walk,
so a standing walker's idle motion leaves the cockpit still. The travel
is taken along the map's axes, as in the original, so which way it sways
in the view depends on where the walker faces. Two movements of the originals
are not drawn: the walker pilot's own eye swaying with the steps, and a 2005
flyer's cockpit sliding closer with its speed. VIEWPOINT in the pause menu and the
perspective key change the same view, and each shows what the other chose.
A flown craft has its own view (STARFIGHTER COCKPIT VIEW). In Battlefront
(2004), leaving it keeps the view then in use. In Battlefront II, leaving
restores the view on foot. The next craft uses the last flight view.

In Battlefront II, press V, End or D-pad down as pilot to switch between
chase and first person. Without a cockpit model the pilot looks straight
out from the craft's eye, with the hull hidden and the flight HUD still
visible. A seat with a forced view keeps it.
The next battle starts in the view last used on foot (`groundFirstPerson` in the profile).

- What is struck (`Vehicle.exposedSeat`, `SeatLease.exposed`,
  `Unit.updateSpheres`): his body as his seat poses it, from the same clip
  and point in it that his seat draws (`riderSample`), carried down his
  own skeleton at the tick (`rust/bfe-pose/src/rig/rider.rs`): the head as a sphere (three
  times the damage, as on foot), the torso from the pelvis up to the neck,
  each thigh and shin, and each upper arm and forearm to the middle of the
  hand as capsules (a gunner's arms reach out to the grips well clear of his
  torso, where rounds that visibly hit them passed through). Nothing is
  read from the drawn bones, so the local world thread and a dedicated
  server, which pose no bodies, meet him where a client shows him. The original keeps the
  soldier's standing shapes on the seat's node, or for `human_drive` the
  `coll_drive` model's (a body cylinder and a head sphere); those miss the
  STAP's rider, drawn a metre back and up, and float over the animals'
  riders, hence the port's choice.
- Who strikes him: every round the registry's raycast serves (bolts, beams,
  rockets, missiles, shells, the fat ray's sweep), the lag-compensated rounds
  of network humans (`HitHistory`), and melee (the original's swing query
  takes the riders' list), from the player, bots, network humans, turrets and
  hulls. He takes damage and credit as on foot. A blast doesn't hurt a
  soldier in a vehicle (the hull takes it), as in the original. Sight tests
  (`los`, `unitsClear`) still leave everyone seated out.
- What shields him: the nearest hit wins, as in the original's single cast
  over every collision list, so his own hull's ordnance collision shields
  him where it lies in front of him (the combat speeder's canopy, the
  AT-TE's turret, the fighter tank's ring). A riding animal's doesn't: its
  class names no `OrdnanceCollision`, so every primitive it has stops rounds,
  the coarse spheres that keep it and its rider out of walls among them, and
  those swallow the rider on its back. The port lets a round on through the
  animal to him (`Vehicle.shieldsRiders`, `Ordnance.riderBehind`); the animal
  takes what misses him, and his dead body falls through it to the ground.
- A hull's own guns never strike the riders on it (the port's choice: their
  rounds already pass through the hull's own body).

A placed turret's gunner is struck by the same rules, and leaves his gun
the same way when killed there, with one difference the original makes:
a blast hurts him at the gun (docs/live-objects.md "Turret gunners").

`cargo test --locked --workspace` covers the shapes, the rounds, the deaths and
the seat; with an extract it fires rifle bolts at every seat of Tatooine's
and Hoth's hulls in the headless world. `cargo test --locked --workspace` does
the same for the turrets' gunners.

## Landing gear

The 2004 game reads a flyer's `AnimationName` as the name of an
animation bank and looks up its `takeoff` clip, whose first frame is the craft
landed and last the craft in flight. It poses the model at that first frame
once, when the hull is built, and never again: a 2004 craft shows its gear
down (and an X-wing its S-foils shut) landed and flying alike
(docs/formats.md "Flyer animation"). The port plays the clip by the flight
state instead, so the gear comes up into the hull on takeoff, stays stowed in
flight and comes down on landing.

The stock flyers on the 17 maps (`tools/zero_vehicle.py` exports the clips;
`tests/test_vehicle_retail.py` checks them against the retail archives):

| Craft | Bank | Takeoff clip | First frame (landed) | Last frame (flying) |
| --- | --- | --- | --- | --- |
| Jedi starfighter | `rep_fly_jedifighter` | 80 frames, 2.6 s | nose and side gear down, nose doors open | stowed, doors shut (the model's own pose) |
| X-wing | `all_fly_xwing` | 121 frames, 4 s | gear down, gear doors open, S-foils shut | gear folded, doors shut, each foil 15 degrees open |
| Y-wing | `all_fly_ywing` | 111 frames, 3.7 s | gear down, gear doors open (the model's own pose) | gear folded, doors shut |
| MAF | `cis_fly_maf` | 68 frames, 2.2 s | the gear leg down | the leg in, side flaps 20 degrees down |
| Cloud car | `bes_fly_cloudcar` | 76 frames | moves only bones its model lacks: nothing drawn | |
| Snowspeeder | `all_fly_snowspeeder` | none (one other clip) | modelled pose | |
| TIE fighter, TIE bomber, droid fighter, Geonosian fighter, LAAT/i | none | | modelled pose | |

`rust/sim` (`flight`) draws the clip at the craft's gear (`gear`, 1 down and 0
stowed; `rust/sim` (`flight`)): held down through the lift, stowed over
`TakeoffTime` once the craft is `TakeoffHeight` above where it rests (as the
original's takeoff progress runs), and down again over `LandingTime` as the
landing's progress runs out. Every takeoff clip also lifts `DummyRoot` by a constant that seats the
original's model on its origin; the port seats a hull by its collision and
leaves that track out.

- **Hosts.** The world poses the clip too, at the craft's own gear: its aim
  tick does (rust/sim `flight/gear.rs`) before the aimers turn and
  the fire points are read, and so does the render pass that `Vehicles.update`
  runs on every host after it. The gear is the craft's flight state there and
  in the pilot's own replay (`rust/sim/src/client/hulls.rs`) and
  correction. For other pilots and bots, the client translates the flight
  state in each vehicle record into the animation state. A craft first seen
  flying starts with its gear stowed. During takeoff the gear follows the
  same ground check and timing as the pilot's. The ray skips the craft's
  own hull. The gear lowers over `LandingTime`. When the pilot leaves the
  seat, the animation continues from the last predicted gear position.
  A replacement craft starts from its own flight state. The gear position
  itself never goes on the wire.
- **Content.** The clips are in each battle's vehicle pack, after every
  walker's so their offsets are unchanged, and the network fingerprint leaves a
  flyer's clips out (`rust/sim` (`wire`)): a pack prepared before
  them plays with one prepared after. The world reads them too (where a landed
  craft stands, below), but it is the authority on that: a peer without them
  only replays its own craft's landing elsewhere and is corrected.
- **Muzzles.** Rounds leave the fire points where the gear puts them: in
  flight the X-wing's lasers leave its open S-foils' tips (15 degrees out) and
  the MAF's pilot cannons (`hp_cannon1` and `hp_cannon2`, on its side flaps,
  20 degrees down) theirs. The world's and the pilot's client's points agree
  (his predicted bolts leave from his drawn tips): on Bespin: Platforms in
  flight, the X-wing's four laser points and the MAF's two flap cannons are
  0.000 m apart. No other gun of a stock craft hangs from a bone the
  clip moves (the MAF's clip also holds `bone_root`, under its turrets, at
  its own pose). The original's foils never open, so its rounds leave the
  shut foils' tips.
- **Standing on the gear.** A craft with a takeoff clip rests on its gear's
  feet, where it spawns and after a landing: its origin stands the depth of its
  lowest point at the clip's first frame (`gearFoot`, skinned from the class's
  own model batches as the client draws them) over the ground, its collision never
  in it (`standHeight` in `rust/sim` (`flight`)). On Bespin: Platforms every
  one's feet touch the pad. Every other craft rests with its collision 0.5 m
  (`SetAltitude`, unless set) over the ground where it spawns, 0.15 m after a
  landing.
  - The MAF's lowest point is 0.29 m above its origin, so it stands with its
    origin in the pad; its height over the ground (the 1024 m ray down that
    times the lift) starts 0.1 m over its feet instead. A standing craft's
    resting check (what its takeoff and landing sweeps leave out) looks down
    to just under its feet, so the Y-wing and the MAF, whose collision ends
    at their feet, are not kept from landing by the ground they land on.
  - The lift to `TakeoffHeight` is measured from the origin, as the original
    does, so it follows the resting heights: 0.7 m for the X-wing, 2.6 m for
    the Jedi starfighter, 4.7 m for the Y-wing and 10.3 m for the MAF.
  - Every host computes the foot from the same data with additions,
    multiplications and square roots only (no trigonometry), so the world,
    a client's replay of its own craft and every platform agree to the bit
    (the lesson of docs/desktop.md, where Windows' and glibc's `sin`, `cos`
    and `atan2` split the prepared content). The world parks and lands every
    craft; a client only draws where the records put it, and its own craft's
    replay lands it where the world will.

## Acceptance checks and limits

`cargo test --locked --workspace` runs the vehicle, collision and camera
modules through the scenarios below. These are automated engine checks; subjective
feel and audio quality still need human playtesting. No BF2 space-map assets
are used: hangars, pads and space boundaries use controlled collision fixtures,
not an imported capital-ship playthrough.

| # | Scenario | What it checks |
| --- | --- | --- |
| 1 | Single model | Each craft tops out at its own ODF MaxSpeed and turns and pitches at its own rates under the same class tuning |
| 2 | Hangar takeoff | Under a roof fixture the lift slides along it out to flight, full hull, then speeds up to cruise; a real Bespin fighter also launches unharmed |
| 3 | Cruise/brake/boost | Release returns to cruise, brake respects minimum, boost exhausts the meter |
| 4 | Vertical loop/camera | Full inversion; the camera's largest step stays near .025 rad (about 1.4°), no snap |
| 5 | Banked pull-up | A 90° roll makes local pitch turn horizontally |
| 6 | Flat turn/lean/level | A turn keeps the frame level and its height while the drawn hull leans; 2004 ignores manual roll, Battlefront II accepts it |
| 7 | Roll lock | Battlefront II holds orientation for two seconds, resumes leveling on release |
| 8 | Tricks | All three complete and spend power; Immelmann reverses level, including a smooth exit from a 90° bank |
| 9 | Collisions | A thin wall is hit by the sweep; glancing contact damages without killing, head-on destroys |
| 10 | Boundaries | The ceiling and an authored flight box recover gradually; the map boundary only warns and counts down |
| 11 | Landing | Lands at speed on flat ground, a pad and in a space map's zone, and from 120 m up; a space map refuses outside its zones |
| 12 | Lock/missiles | Explicit lock, dwell, LOS grace; at 250 m and full throttle (X-wing speeds), straight flight is hit and barrel and Immelmann evade (Battlefront II craft over a ground map) |
| 13 | Views | Immediate switch in 2004, .25 s blend on Battlefront II ground maps, near plane .03 m, chase pulls inside wall obstruction |
| 14 | Frame rates | Identical position, quaternion and power at 30/60/144 fps |

Further checks cover every locally extracted vehicle class (initialization,
movement and every equipped weapon channel); destruction on real Bespin
clearing seat, driver and mounted state and soldier velocity, with infantry
respawn moving normally afterwards; lifecycle order and generation tests;
dumbfire before lock and guidance after lock; gamepad, custom bindings,
power and cooldown; and AI landing from above the landing envelope with full
hull health.

The collision engine exposes rays rather than a spherecast. Hull translation
uses 27 continuous swept samples across its bounds; chase clearance uses five
rays. Very thin geometry between samples and rotation-only wing strikes remain
limitations. Cockpit view hides the exterior and draws the seat's own cockpit,
gun sight or camera frame (the `FirstPerson` of its section) in its place. Landing gear is drawn from each craft's takeoff clip (see
[Landing gear](#landing-gear)). Transport spawn
selection is available to friendly human players through the normal spawn UI.

## Seat weapons

Each seat section (`FLYERSECTION` or `WALKERSECTION`, BODY or TURRETn) of a
vehicle class builds its weapons the way the original's seat parser does: a
seat starts at its first weapon slot, `WEAPONSECTION n` selects slot n, and
`WeaponName` fills the current slot. A second `WeaponName` without a section of
its own renames that slot's weapon and its aimers carry on, so the gunship's
`TURRET1` is a single wing laser firing from both wings (barrels taking turns),
not one wing per trigger. A slot's trigger is its channel: the initial slot fires
with the left mouse button, the second with the right. No stock vehicle sets
`WeaponChannel` or uses a third slot.

Every seat weapon the original gives is extracted for every vehicle and turret
class across both eras of every stock map; each fires through the E key and the
world's command path (the code the local world thread and the server run). The AAT
has two weapons in the original as well: the pilot's LASER BLASTER (side guns)
and the gunner's LASER CANNON (main gun). It has no missile. The fighter tanks
and the Rebel combat speeder carry concussion missiles on the right mouse
button (docs/weapon-targeting.md).

A beam (`OrdnanceBeamClass`) is the one ordnance that reads
`ImpactEffect`: the effect it leaves wherever it touches, a hull or a
soldier as well as the ground (the spider walker's `spiderdroid_ord_exp`, the
gunship's wing and ball lasers, the MAF's and fighter tanks' beam cannons).
Bolts, rounds and grenades that name one ignore it, as the original does.

### Aimers and barrels

An aimer record holds every aimer key between one `NextAimer` and the next, in
whatever order they come: the AT-ST gunner's ODF gives each gun's
`AimerYawLimits` and `AimerPitchLimits` before its `AimerNodeName`, so keys
cannot be hung on the aimer named before them. Under an aimer, barrels take
turns (`BarrelNodeName`, `NextBarrel`, `BarrelRecoil`, `BarrelLength`): each
fires from its own `FirePointName` (`FireNodeName` is the same key), else from
the barrel node itself, `BarrelLength` along it. The barrel step moves to the
next barrel after every round and, past the last, to the next aimer of the
chain, skipping aimers with a `HierarchyLevel` above 0 (parent yaw nodes: the
AT-ST's `cube5`, the spider walker's `turret_y_*`).

- The AT-AT pilot's chin guns are two barrels under `aimer_head`; their tips
  are named by a key (0df83e75, "FirePoint") the original never reads, so
  the rounds leave `barrel_Lcannon` and `barrel_Rcannon`.
- The AT-ST pilot's twin guns fire from `hp_cannon_1` and `hp_cannon_2` in
  turn.
- A barrel that fires kicks back `BarrelRecoil` along its own z, decaying
  over a quarter second: in a world on the tick clock (its fire point moves
  with it, so a round fired during the kick leaves from further back), and
  in every client from the shot, on the client's own clock. A client's kick
  is drawn only: its own rounds leave from the resting fire point. On a
  Battlefront II fixed turret, the flash follows the drawn muzzle during recoil.
  A Battlefront II aimer that gives a recoil without naming a barrel (the
  AT-AT's chin guns, the combat speeder's guns) draws no kick, as in the
  original.
- A Battlefront II fixed gun with an aimer uses its named fire points.
  If none of them exist, a gun with a barrel length fires from each
  `BarrelNodeName` in turn, `BarrelLength` along its local Z axis. This
  puts Hoth's dish and laser shots at the tips specified by their classes.
  Without a length, the model's usual markers still apply.
  If the sight target is closer than the tip or the barrel crosses a wall,
  a soldier or a shield, both the simulation and the gunner's client start
  the round at the barrel base. Enhanced bots check for teammates along
  the aim from that base. Bots still judge visibility from the gun pivot.
- A Battlefront II fixed gun's recoil moves only the displayed barrel.
  A named barrel uses its stated `BarrelRecoil`, including zero. Without
  that setting it kicks by a quarter of its `BarrelLength`, or stays still
  if it has no length. A shot moves the barrel assigned to its fire point
  or the barrel that carries the point if it has no assignment.
  The client chooses the fire point nearest to the shot's start
  with the gun posed as it was on that tick. Capital ships in space draw
  none yet, since an online launch does not say which gun it left.
- A walker's turret, aimer and barrel nodes start from the model's rest pose
  on every frame, crewed or empty, standing, walking or dying: only the aim
  and the recoil move them, as the original draws them. Its clips' keys for
  these nodes are left out class by class, in both games: two classes may
  share a model and aim different nodes (`VehicleTemplate::clips_of`; the
  2005 loader gives such a class a model record of its own). The AT-AT's clips key
  its head half a turn round and its guns to match, so playing them put the
  guns metres away from a head that follows its gunner.
- `FireOutsideLimits` is per aimer (0 unless set): an aimer whose step had
  to be held back at its `AimerYawLimits` or `AimerPitchLimits` fires no
  round (the shot's turn still passes) unless it says 1. An axis
  whose limits are equal has no independent travel and never counts against
  this check. The AT-AT chin guns and the spider's laser set it.
- The AT-TE main gun splits the gunner's aim across a yaw-only turret and
  its direct child, the barrel pivot. Both independent aimer limits are
  zero. The barrel takes the seat's pitch (10° down and 15° up in 2004,
  15° each way in 2005). The muzzle moves with the barrel while the
  gunner stays level on the turret. At close range the shot can converge
  on the gunner's sight line when the point is ahead of the muzzle and
  within the seat's elevation limits measured in the turret parent's local
  frame (shared by simulation and client prediction). A camera with no
  defined pitch arc does not by itself move a fixed gun.
- Turret nodes are posed in the hull's local frame (accounting for hull
  pitch and roll on slopes and banking turns). A yaw-only turret ring
  (`PitchTurnFactor = 0`, non-split) applies a rate-limited yaw parallax
  correction (at most 1.5 rad/s) toward the sight hit, for a person's seat
  only, so pitch-only child guns stay aligned with the reticle without
  visible single-tick ring jumps. A bot's ring turns only at its seat's rate.
- A human seat's aim origin is shared between simulation and client
  prediction (`seat_aim_origin`): the seat's eye in first person, and the
  chase camera's rest position brought forward along the aim to the eye's
  plane in third person. Weapons with no aimer nodes converge onto that
  target when it lies ahead of the muzzle for human crew; bots keep firing
  along their seat aim.
- A player's guns aim at the first hit along the camera ray up to 512 m.
  The simulation and client prediction both use projectile collision for
  this ray. In Battlefront II a shield that stops bolts counts and a
  vehicle-only barrier does not. The 2004 game uses the same surfaces for
  both rays. Rounds still leave the muzzle and can hit intervening cover.
  Bots still aim from the seat eye at their target's aim point.
  The reticle sits on the screen's centre line at the height of the point
  1024 m along the view aim. Bolts fly straight.
  BODY `PitchTurnFactor` and `YawTurnFactor` (the AT-AT's 0.5)
  are read by nothing; only a turret seat's are.

### Standing on the ground

A walker with `LegPair` records (the AT-AT, the AT-TE and the spider walker two,
the AT-ST one; the riding animals stand by rules of their own) stands on its legs as the
original's leg rays and body update have it (`Vehicle.standOnLegs`): each foot
casts down from `LegRayHitLength` above its `TerrainLeft`/`TerrainRight`
primitive's bottom (16 m for the AT-AT, 5 for the AT-TE and the AT-ST, 10 for the spider), a
pair stands at its lower foot (drawn toward the higher once that is over half
the reach up), a four-legged walker pitches 0.01 of its front pair's height
over its back pair's each step (up to 0.2955) and rises to its first two pairs'
mean, the spider rolls toward its pairs' side difference over `WalkerWidth` 22,
and the AT-ST, with one pair, stays level and only rises and falls. Each pair's
side difference (`legSide`) draws that pair's legs toward `leftfoot_up` or
`rightfoot_up`, so on a slope both of an AT-ST's feet reach the snow; a client
works it out for the hulls it draws from the ground under them (`feelLegs`).

A 2005 walker with one leg pair (the AT-RT, the AT-ST) stands still while its
feet are up to 0.1 m below the floor, where the 2004 rule settles it to exactly
0.1 m every step (on uneven ground that rule made it twitch up and down several
times a second), and with its feet over the floor it falls by its speed, to be
lifted back by the next step, where the 2004 rule stops the fall at the floor.

In both games, a walker with leg records checks the terrain along two level
lines. They start 0.85 x `LegRayHitLength` above the hull's origin and extend
0.8 times that height along its heading and 0.7 times that height to either
side. When backing, it checks behind instead. A walker with two leg pairs
starts over the leading pair (the rear pair when backing) and extends both
lines 1.3 times as far. Each line pushes the hull back by its blocked part.
A line that starts inside a bank must emerge before it can hit terrain.

Viewed from the side of a level walker, the angle from its origin to the
ends of the lines is about 22 degrees for the AT-TE, 36 for the AT-AT, 42 for
the spider and 51 for the AT-ST. The slope a walker can climb also depends
on how its feet lift the hull. Without these checks the leg rays could lift
an AT-TE up the ridge on Rhen Var Harbor or make a walker bob up and down
by metres against roots and banks on Felucia.

A 2005 walker's leg rays meet a map triangle only from its front, as that
game's ray test does: a ray that starts inside a slab passes its underside.

A 2005 walker turns at most twice its class's `StoppedTurnSpeed` a second
while nothing pushes it, its `ForwardTurnSpeed` while its stick does (more than
a tenth of the way, along or across) and its `BoostTurnSpeed` while it boosts,
as that game does for players and bots alike. The class values: the AT-RT 0.8,
0.6 and 0.4, the AT-ST 0.5, 0.5 and 0.3, the AT-TE 0.13 and the AT-AT 0.05 and
0.03 radians a second.

A 2004 walker, animals among them, turns its hull at twice its `StoppedTurnSpeed` (0.1 where
its class names none), walking or not: the AT-ST at 1, the spider walker and the AT-TE at
0.2, the AT-AT at 0.1, the tauntaun and the kaadu at 2 radians a second. Its `MaxTurnSpeed` is
only how far past the arc a driver's look must go in a second to ask for all of it.

Against walls a ground hull is a chain of probe spheres in its collision box,
pushed out of what they meet (`Vehicle.pushWalls`; the port's own, not the
original's). A walker against another hull (a moving body) gives way only as
far as its own probe came toward it that step: the other hull answers for its
own motion. The spheres reach past a walker's body, so a hull stopped by that
body would still sit inside them, and the walker, pushed fully out every step,
would be driven along at the other hull's speed (on Geonosis a hailfire pushed
an AT-TE at 8 m/s). Hovers keep the full push.

### Steering a walker

A walker's driver looks about only as far as seat 0's `YawLimits` let him from
the hull's heading, and straight ahead where the class sets none (the 2004
AT-TE and riding animals). His guns take their aim from that look, so the
reticle stays where they can fire. A look past the limit turns the hull after
him, at most at its turn rate (`walker::steer_by_person`). His aim never
leaves the arc: his look keeps the turn he is still owed, up to two ticks of
it. The client's prediction runs the same rule and holds the look it has not sent yet to the
same arc. The hull is drawn between its last two ticks, and so is the turn it gives his view:
his camera does not step against the hull at high frame rates.

- **2004:** A/D turn the hull at its turn rate and the view rides along with
  it. The mouse shares what the key leaves over.
- **2005:** the hull turns until it walks where the stick points from the view,
  up to 87 degrees off it (`ThrustAngleToStrafe`), while the view stays where it looks as far as the
  arc allows. Backing, it turns its other flank. A or D alone is full pace
  ahead, once it has turned on the spot to within half its arc of the way it
  should go. An AT-TE, whose arc is 20 degrees, therefore keeps turning on the
  spot while A or D is held.

Bots keep their own steering: the hull follows their aim. Not done: the 2005
game narrows the arc while the mouse is pushed hard.

### What a moving vehicle does to a soldier

`rust/sim/src/vehicles/module/f2/strikes.rs`, on the authority, right after
the hulls move. Both games have the same two rules:

- A hull that runs into a soldier on foot hurts him by his own class's
  `CollisionThreshold` and `CollisionScale` (10 3 0 and 1 0 0 for every stock
  soldier): the square of how far the closing speed passes the threshold, times
  the vehicle's `CollisionInflict` (1 without one). His own pace along the
  ground does not count. A speeder at 25 m/s deals 225 where one at 15 deals
  25. The hull is followed along its tick's way, so a fast one cannot pass
  through him unnoticed. In 2005 the hull under his feet does not hurt him.
- A walker's foot that comes down on a soldier kills him. Where the feet are
  comes from the walk clips and the leg lift (`vehicles/feet.rs`), and each is
  as wide as the part of the collision mesh it stands for. Riding animals have
  no `LegPair` and tread on nobody.

The port is careful where the originals are not known. A hull hurts a soldier
once until the two part. A foot counts only in the full stride of a walker
that gets along, and only by what its walk cycle moves it: a walker that
stands, turns on the spot, stops or settles on a slope kills nobody. Both
follow the friendly fire setting.

The driver gets the credit. A soldier who lives through it stays on his feet:
neither game throws or knocks him down for a vehicle, only for blasts, melee
combos and a rolling droideka.

Not done: the original's leg blend weight comes from a foot-height table
calibrated at spawn, where the port uses the side value itself; and walkers do
not play `turnl`/`turnr` while turning on the spot.

## The snowspeeder's harpoon and tow cable

The rear seat of `all_fly_snowspeeder` (docs/feature-audit.md "Hoth") turns
the `towcablegun` node aft and fires `all_weap_fly_snowspeeder_reargun`
(base `towcableweapon`: LockOnRange 70, LockTime 0.4, TargetVehicle only, 20
rounds, ShotDelay 3) whose ordnance is a `towcable` with `CableLength 60`
(`tools/zero_weapons.py` exports the hashed key `d9b746b2`).

- The shot leaves the seat's turret node (`Vehicle.muzzleOfSeat`): the
  model has no `hp_fire`, and the hull's nose faced the wrong way.
- `Vehicles.launchTow` casts LockOnRange along the gun. It holds only a leg
  of an enemy command walker: `Vehicle.legAt` takes the hit in the walker's
  frame, refuses anything above the pelvis bones (`legTop`, 12.6 m on the
  AT-AT) and anchors on the nearest leg's column (the `bone_*_thigh`,
  `_calf` and `_foot` bones). A player's harpoon into the body glances off;
  a bot's is re-aimed at the nearest leg (`towAim` aims the bot's shot
  there at all).
- The cable's state is plain on the speeder (`towTarget`, `towLocal`, `towLeg`,
  `towAngle`, `towWinding`), so a client showing the world's battle draws it
  (`Vehicles.drawTethers`: the anchor, a point on the legs' circle per quarter
  circuit wound, then the sagging span to the gun). The tick (`updateTethers`)
  winds the angle round the walker; opposite turns unwind it; three complete
  circuits trip the walker (credited to the gunner); the cable snaps past 1.2 x
  CableLength. Nothing between the gun and the walker cuts it: the original's
  cable tests its run only against the walker it holds.
- While the cable holds, the gun takes no trigger (`Vehicle.towHeld`; the
  original's tow-cable weapon answers its fire test no while its cable is
  attached), so a second harpoon cannot release the existing cable and anchor again with
  the winding back at zero.
- The `towAttach` and `towRelease` sound events play the sound bank's
  `all_weap_fly_snowspeeder_towcable_attach` and `_release`
  (rust/audio-control).
- The HUD draws the extra aiming ticks only for a weapon with `LockOffAngle`
  and the target diamond only for a launcher in its acquisition state, as the
  original does. The stock tow weapon has neither, so no range-plus-time marker
  is drawn; see [weapon-targeting.md](weapon-targeting.md).
- The Classic AI flies the original's tow-cable run (pattern 15: an
  ellipse past the walker's legs, then a 25 m circle once `towTarget` says
  the cable holds) and its pilot selects the harpoon for his gunner on the
  pass that puts the walker behind; see docs/ai-vehicles.md "Pattern 15:
  the tow-cable run". A bot gunner rests aft in its arc and fires the
  harpoon only within its reach.

## Checks

`cargo test --locked --workspace` exercises every weapon channel separately on
every locally extracted vehicle class through `CommandControls`, including
release-to-fire weapons, and checks projectile direction and own-hull
exclusion.

`cargo test --locked --workspace` (the native client with extracted Hoth, Tatooine:
Dune Sea and Bespin: Platforms) boards ten kinds of hull and leaves each by
every way there is (E on the ground and in flight, a seat switch and E, the
hull destroyed, killed on the seat, shot off an open seat, each death
followed by a respawn): seated, the HUD's quads are the hull's; after each,
they are his own soldier's, with no hull icon, no craft prompt and no other
overlay over the game's. The tests also cover seat changes and reticle direction.
Native HUD fixtures and the [frozen HUD corpus](hud.md) cover panel geometry,
prompts, names, colours, map range, death and layer display ordering.

## Effects and sounds

What a hull shows and plays beyond its model, at Classic:
`rust/bfe-presentation` (`vehicle_effects`) (effects), `rust/audio-control (vehicles.rs)` (sounds) and
`rust/bfe-presentation (feet.rs)` (a walker's footfalls, for both). They run in the
client only and read nothing but what every host gives a hull: whether it is alive,
its health, flight state and velocity, who holds which seat, and the pose
drawn this frame. A battle whose world runs in the local world thread or on
a server therefore looks and sounds the same, and the world thread and the
server never draw or play anything. Each module keeps its per-hull state
beside the hull, never in it, so a copy of a hull's plain fields from
the world cannot wipe a playing handle
(`cargo test --locked --workspace`).
A new life of a hull (`aiTarget.generation`) starts both afresh.

### The data

`tools/zero_vehicle.py` `vehicle_fx` reads the whole class into each class's
`fx` in `vehicles.json`. The seat reader (`sections()`) stops at the initial
`CHUNKSECTION`, and the flyers keep their thrust, damage and blast keys after
their chunk sections, which is why none of these reached the game before.

| `fx` | From | Notes |
| --- | --- | --- |
| `thrust`, `speed` | `ThrustEffect` (four at most), `ThrustAttachPoint`, `ThrustAttachOffset`, `ThrustEffectMinScale`, `ThrustEffectMaxScale`, `ThrustEffectScaleStart`; `MinSpeed`, `MaxSpeed` (10 and 30 unless set) | The keys after a `ThrustEffect` belong to it |
| `damage` | `DamageStartPercent` (ten at most), `DamageStopPercent`, `DamageEffect`, `DamageEffectScale`, `DamageInheritVelocity`, `DamageAttachPoint`, `DamageAttachOffset` | A record opens at its start percentage; one without an effect is dropped |
| `water`, `wake`, `wakeNodes` | `WaterEffect`, `WakeEffect` (the last of each); the hull's `TerrainCollision` primitives | |
| `feet`, `stomp` | A walker's `TerrainCollision` primitives (bone and point in its frame, in order; `bottom`, where it meets the ground, and `turn`, its turn in that frame); `StompEffect`, `StompDetectionType` (0), `StompThreshold` (0.15), `HydraulicSoundHeight` (1) | `FootstepSound<i>` belongs to the i-th foot. `stomp` is set for every walker with feet (the tauntaun has no `StompEffect`, but its rules time its footsteps) |
| `deathDust` | `DeathDustEffect`, `DeathDustOffset`, `DeathDustDelay` | |
| `explosionOffset` | `ExplosionOffset` | Where the blast goes off, in the hull's frame |
| `chunks` | Each `CHUNKSECTION`'s `Chunk*` keys | `ChunkGeometryName` lower case, as the extras pack files it |
| `dying` (walker) | `DeathAnimationExplosion` (the initial four; `07fe74d0` before it was named), `DeathAnimationExplosionTime` (`871eb169`; 0.4 s unless set), `FinalExplosionOffset`; `span`: its `death01` clip's frames at 30 fps over its `AnimationSpeed` | Dropped for a walker without a death clip |

The death blast is `ExplosionName`, else `Explosion`, else `ExplosionDestruct`
(the flyers' name for it after their chunk sections). A walker's
`FinalExplosion` is the class's `finalExplosion`, resolved as the blast is.

`tools/zero_sound.py` also exports the class sound keys `TurningOffSound`,
`WindUpSound`, `WindDownSound`, `HydraulicSound` and `FootstepSound0` to `5`.
Older exports give some of them by hash; `rust/audio-control (vehicles.rs)` reads both.
In the sound configs a scope that follows another for the same object adds to
it: 46 objects are followed by an empty one, which must not wipe their name
and samples (the AT-ST's and AT-AT's head cannon `FireSound` among them).

### Effects

- Thrust burns from the moment a flyer starts to take off until it has landed
  (`TakingOff`, `Flying`, `Landing`), at its node and offset. Its particles
  are drawn at a scale that rests at `ThrustEffectMinScale` and, once the
  speed passes the point `ThrustEffectScaleStart` of the way from `MinSpeed`
  to `MaxSpeed`, grows in step with it to `ThrustEffectMaxScale` at
  `MaxSpeed`. The original does not stop the growth there, but its flyers
  never go much faster; the port's boost does, so the port stops at the
  maximum. The scale multiplies each particle's drawn size (`Effect.scale`,
  on the CPU and GPU particle paths alike).
- Each damage record burns while the health is at most its start share and
  above its stop share of `MaxHealth`, at its node and offset, drawn at
  `DamageEffectScale`, its particles carrying `DamageInheritVelocity` of the
  hull's velocity on top of their own (`Effect.inherit`). A node the model
  lacks falls back to the hull's root, as the original's attach points do.
- A hover's `WaterEffect` plays on the water's surface under it while it is
  within 4 m of it (the port's height). Its `WakeEffect` would play at its
  `TerrainCollision` primitives, but no retail hover has any, so no wake
  plays in the original either.
- A walker's `StompEffect` plays where a foot comes down, as the
  original's walker foot update plays it: at the foot, level
  with the walker's root, turned as the foot's primitive is (so a planted
  foot's dust rises from the ground, not from inside the foot). See
  [Walkers' feet](#walkers-feet) for when a foot comes down. The effect is
  each map's own: `walkerstomp` and `bigwalkerstomp` are packed into the
  worlds that field walkers, snow on Hoth (`hot1`) and Rhen Var (`rhn1`),
  sand on Tatooine, dark earth on Endor, reddish dust on Geonosis.
- When the hull is destroyed its effects stop, the blast goes off at
  `ExplosionOffset` and its chunks fly (`Debris`, with each one's trail and
  `ChunkSmokeEffect`). A chunk naming a node the model lacks starts at the
  hull's root (the spider walker's six name the model itself). A walker
  with a death animation is dying first (below): its chunks fly when it is
  gone.
- In a 2005 Space battle there is no ground, and the chunks of a wrecked hull,
  gun or ship part fly by the original's rule for that (`Drift` in `Debris`):
  under `ChunkGravity` (none for the frigates and most of their guns, the usual
  9.8 m/s2 for a class that gives none), out from the middle of the group and
  up by `ChunkUpFactor` of the way (0.25 without one), with
  `ChunkVelocityFactor` of the hull's velocity. A `ChunkSpeed` of 0 or more is
  the piece's own speed however small: a frigate's halves part at a few
  centimetres to a few metres a second. Without one, or with a negative one,
  the speed is 15 to 30 m/s divided by the radius of the hull's model, a
  quarter of that for a `LEAF`, and a piece still under 5 m/s is pushed off at
  4 to 6 m/s instead. Nothing stops a piece: it passes through a hull and a
  hangar. It is gone 8 s after its launch, a `STATIC` one after 53 s, or after
  its `ChunkLifetime`, and fades out over the last 2 s. The original lets
  pieces with `ChunkKeepSoldierCollision` bounce off objects; the port does
  not. A soldier's or droid's pieces keep the rule below.
- In a 2005 Space battle a destructible building with chunks (a frigate)
  throws them when the server destroys it, from where it was last drawn
  (`Pieces` in `Buildings`). One already gone when the player joined throws
  nothing. Ground buildings keep their existing destruction effects.
- Nearly every hull's chunks name no node: each is modelled in the hull's
  frame, metres from its origin. The port carries each one by its own
  middle (`Debris`, `centre`): it flies out from the hull along the way to
  that middle (tipped up by a quarter of the distance, at its `ChunkSpeed`),
  spins about it, and where it comes to rest it settles over 0.35 s onto
  its broad side, lying 0.15 m into the floor. Carried by the hull's
  origin, which is on the ground under a walker, every piece set off
  straight up, struck the floor in its first frame and lay in its standing
  place: an AT-TE on Rhen Var: Harbor fell, blew up and left a frozen
  outline of itself, two plates hanging 2 to 7 m in the air for 10 s. How
  the original moves a hull's pieces isn't known; this is the port's.
- A walker that played a death animation starts its pieces where its body
  lies: they are carried by its body bone (`bone_root`) from where its
  standing pose has it to where the clip left it (`bodyCarrier`), and none
  starts below the ground it stood on (the AT-TE's body ends 2.5 m lower).
- A dying walker sets off one of its `DeathAnimationExplosion` effects at a
  node of its model, both picked at random, each time another
  `DeathAnimationExplosionTime` has passed on its dying clock, and its
  `DeathDustEffect` rises at `DeathDustOffset` once `DeathDustDelay` has
  passed, if it is still dying then.

### Dying

A destroyed walker (the AT-AT, AT-ST, AT-TE, spider walker, and the
tauntaun and kaadu) plays out its death animation before it is gone, as the
original's walker class does:

1. At 0 health it is dead at once: its crew dies, its damage effects stop
   and `ExplosionName` goes off at `ExplosionOffset`, as for any hull; an
   animal has none and sets off nothing. In the port it is no target from then on,
   nothing boards it and its collision is off. A command vehicle's post goes
   with it then (docs/human-spawn.md, "Command vehicles").
   In the client, a crewman who rode hidden inside it (every seat without a
   pilot animation: the AT-TE's pilot and side gunner, the AT-AT's and
   AT-ST's whole crew) is never drawn again in that life
   (the presentation body batch, `rust/bfe-presentation (units.rs)`): he
   dies with it out of sight. His body still
   dies, falls and is thrown by the blast in the simulation (the AT-TE's
   blast throws its crew 6 m up, flailing over the walker); only its drawing
   is held back. A gunner in the open (the AT-TE's main gunner) dies
   in view as on foot; the blast lifts him about 1.3 m. Once his body is at
   rest and its records stop, it is drawn where it lies
   (`SoldierPresentation`).
2. It stays drawn in its `death01` clip, played at its `AnimationSpeed` (the
   walker class applies it to every one of its clips): 5.8 s for the AT-AT,
   5.37 s for the AT-ST, 4.02 s for the AT-TE, 1.53 s for the tauntaun, 1.7 s
   for the kaadu, 0.1 s for the spider walker, whose clip has 3 frames.
   Meanwhile one of its up to four `DeathAnimationExplosion` effects goes off
   at a random node of its model every `DeathAnimationExplosionTime` (1.5 s
   on the AT-AT, AT-ST and AT-TE, so three, three and two; 0.4 s unless set).
   They are particle effects, not explosion classes: they do no damage. Its
   `DeathDustEffect` clock runs only while it plays, so the AT-TE's
   (5.1 s) and the spider walker's never rise.
   The clip takes over from the pose it was last drawn in alive over its
   first 0.3 s (an eighth of a shorter clip; the port's), so a walker
   destroyed mid-stride doesn't snap its legs into the clip's first frame.
3. When the clip has played, `FinalExplosion` (else `ExplosionName` again:
   the spider walker's blast goes off twice, 0.1 s apart) goes off at
   `FinalExplosionOffset` in its frame, with its damage, and it is gone; its
   chunks fly. Its pad makes the next one only after that (the port's).

The AT-AT's `small_explosion` under the unread key `215ce4d0` is not one of
them.

In the port the simulation keeps the clock: `Vehicle.dying`, the seconds of
the clip left (a plain field), counted down by `Vehicle.dyingTick` in
`Vehicles.update` on every host, which sets off the final blast. Whoever
draws the hull poses it from that clock (in the client, whichever host
runs the world); `rust/bfe-presentation` (`vehicle_effects`) times its
dying explosions and dust from it too, so a slow client shows
the same count. Online the vehicle record says `Dying` and carries the
milliseconds left in its `power`; the client draws the dead hull until its
tombstone (docs/network-replay-contract.md).

### Sounds

- Turning on: someone takes the pilot's seat of a hull that is off or turning
  off. `TurnOnSound` plays and the engine starts.
- Turning off: the pilot's seat is empty and the hull is landed (a flyer still
  in the air keeps its engine). `TurningOffSound` plays (R2's whistle) and,
  `TurnOffTime` later (3 s unless set), `TurnOffSound`; the engine stops.
- A flyer that is on plays `TakeoffSound` (`WindUpSound`) as it starts to take
  off and `LandSound` (`WindDownSound`) as it starts to land.
- The engine, `EngineSound`, is a parameterized sound: each layer's gain and
  pitch is the product of every input bound to it, each through its graph.
  Speed is the speed over `MaxSpeed` (or `ForwardSpeed`), Health the share
  left, and Acceleration the change of speed. `TurnOnTime`, `TurnOffTime`,
  `WindUpTime` and `WindDownTime` count the seconds since the last of those
  sounds; an input the hull's state does not drive is passed as a raw 1,
  which leaves its layers alone, as the original does.
- `HurtSound` when a hit takes more than 2% of the health left;
  `DeathSound` when the hull is destroyed, and its engine stops at once.
- `VehicleCollisionSound` when the speed drops by more than
  `CollisionThreshold` (5 m/s unless set) in a simulation tick (1/60 s;
  a client drawing slowly measures the drop against the time it took),
  outside a flyer's takeoff and landing.
- A walker plays `FootstepSound<i>` where its i-th foot comes down and
  `HydraulicSound` as a foot lifts ([Walkers' feet](#walkers-feet)).
- Turret seats (every seat after the pilot's): `TurretActivateSound` as
  someone takes one and `TurretDeactivateSound` as it empties, as the
  original compares each turret's controller with the last frame's. While
  manned, the aim's turning whirs, with the seat's `TurnRate` and
  `PitchRate` as the top rates. Placed turrets are the same turret
  component in the original and go through the same code
  (docs/live-objects.md, "Turrets").
- An engine, the whirs and the footfalls sound only within the engine
  layers' reach of the camera (plus 10 m); the state keeps running out
  there, and an engine comes back without a `TurnOnSound`.

The 2% hurt share, the collision rule and the 4 m water height are the
port's readings; the original's own rules for them are not known. The
footstep, hydraulic and stomp moments are the original's
([Walkers' feet](#walkers-feet)).

### Walkers' feet

`rust/bfe-presentation (feet.rs)`, after the original's walker foot update (run while the
walker walks or turns; the class keys and their defaults are the original's):

- A foot is where its `TerrainCollision` primitive meets the ground: its
  centre less its up axis (the primitive's Y) times half the height it
  reports (a sphere's diameter, a cylinder's height, a box's second size),
  and its height is that point's over the walker's root.
- It comes down by the class's `StompDetectionType`. 0, the default: as it
  falls through `StompThreshold` (0.15 m unless set; the tauntaun's 0.5)
  above the lowest it has been. 1 (the AT-AT, AT-TE and spider walker):
  when, after falling more than 0.1 m in an update, it falls less. Standing
  still clears type 1's state, so as such a walker sets off every foot
  stomps at once. Coming down plays the stomp effect and
  `FootstepSound<i>`.
- It lifts as it rises past `HydraulicSoundHeight` (1 m unless set; 0.5 on
  the AT-AT and spider walker, 0.2 on the AT-ST), once a rise:
  `HydraulicSound`.

The rules read a foot's travel per update, so they hang on the frame rate,
and the original plays the walk cycle at one pace (`AnimationSpeed`). The
port reads them once per class at 60 updates a second over its walk clips,
the fall measured over any 1/60 s, as the phases of the cycle where each
foot comes down and lifts. A hull's walk phase as the client draws it
passing one of them is the step, at any frame rate and however its records
arrive; a type 1 foot comes down only once it has armed since it last
did. At 60 updates the AT-AT, AT-ST, spider walker, tauntaun and kaadu
step every foot every cycle; the AT-TE's front-left and back-right feet
never fall 0.1 m in 1/60 s (they come within 6%), so only its other two
stomp as it walks (all four as it sets off). At lower frame rates the
original stomps them too.

The walk cycle is drawn in the client by the hull phase of
`rust/bfe-presentation` (`vehicles.rs`), which poses every hull (the walk
cycle, the manned seats, the gear), the one the player drives included:
nothing in the client runs the world's aim tick, and no record poses the
player's own hull. His hull's prediction (`rust/sim/src/client/hulls.rs`) advances
its walk cycle with its ticks, as the world's `aimTick` does, and is drawn
between its last two ticks, legs and hull alike. The client also keeps the
hull's `age`, the clock of the idle clip, the repulsor's bob and a rider's
clip, which no record carries.

Not ported: the stomp's camera shake for the people aboard (four class keys
not yet named, `ba714b21`, `8aeb89da`, `3799c3f1` and `4e7dc4e6`; no stock
class sets them, and at their defaults it never shakes), `FootWaterSplashEffect`
(`watersplash_walker` unless set, an effect no level holds) and the water
ripples a foot makes, `HydraulicLowerSound` and `HydraulicLowerHeight` (no
stock class sets the sound), and the start and stop steps and turns on the
spot (the walker class's transition and turn clips, `idle_to_leftfoot`,
`turnl` and so on: the port blends between idle and the walk cycle and
plays no clip for a turn on the spot).

### Water

Walkers and the droideka are the only classes with water damage keys
(`WaterDamageInterval`, `WaterDamageAmount`; the droideka also
`UprightWaterDamageHeight` and `BallWaterDamageHeight`). Every stock walker
sets 1 s and 10: the AT-AT, AT-TE, spider walker and the three AT-STs.
Hovers and flyers have none. `rust/sim` (`vehicles::hull`) follows the original:

- **Wading:** a walker's leg rays meet terrain and buildings, not the water, so
  it walks in on the ground under the surface. The foot update counts a foot
  within 0.3 m of the surface, or under it, as a foot in the water (the splash
  itself, `FootWaterSplashEffect`, is not ported).
- **The test** (in the walker and droideka updates): over a water cell, with
  the surface at or above the origin's height plus a depth, a clock runs down
  from `WaterDamageInterval`. Below zero, every update deals
  `WaterDamageAmount` through an empty damage record (no one credited). Leaving
  the water sets the clock back to the interval; nothing else does, so after
  the initial second the amount comes every update, 600 a second at the
  original's 60 updates (the port deals that per second at any step). An AT-ST
  (no MaxHealth: 1000) in deep water lasts under three seconds, an AT-AT
  (30000) under a minute.
- **The depth:** a walker's is its model's bounding sphere radius: 5.5 m for
  the AT-ST, so the water has to reach its cockpit. The droideka's is
  `UprightWaterDamageHeight` standing (1.5) and `BallWaterDamageHeight` rolled
  (0.5); the class defaults are 1 s, 0 damage and 1.5 m.

Water is a terrain layer on Kamino, Kashyyyk: Islands and Docks, Naboo:
Theed, Yavin 4: Temple and Jabba's Palace. Walkers meet it on Kashyyyk:
Docks (the spider walker, the AT-ST) and Yavin 4: Temple (the AT-ST);
droidekas in the Clone Wars battles of all six.
The world applies the damage (the hulls' tick, and the units' for every
droideka); hull and soldier health travel as for any damage, and a client's
own predicted walker never deals itself damage (`rust/sim/src/client/hulls.rs`).
`cargo test --locked --workspace` covers the clock, the depths and an AT-ST
wading in and being worn down.

### Not drawn or played yet

- `StompDecal` footprints. The walker's draw adds its `StompDecal`
  (`decal_atat_footprint` on the AT-AT, `decal_atst_footprint` on the AT-ST,
  `decal_tauntaun_footprint` on the tauntaun and kaadu) at a foot that came
  down, `StompDecalSize` across, through the decal manager, which looks the
  name up among its `Decal` classes and adds nothing when it finds none. No
  level of the Steam copy defines one (no `Decal` configuration, and no class
  or texture of those names), so the original draws no footprints either, nor
  the explosions' `decal_explosion`.
- The camera shake the walker class reads for its dying (its keys are not
  named); the dying explosions' following of their node (they play where
  the node is when they go off).
- The vehicle music keys (`AllMusic`, `ImpMusic`, `RepMusic`, `CisMusic`,
  `MusicSpeed`, `MusicDelay`) and the speeder bikes' `BlurEffect`.
- `ChunkSmokeNodeName`: a chunk's smoke plays at the piece's origin.
- `FinAnimation` (`ef563a98`): the flaps' 9-pose clips of the snowspeeder
  (`all_snowspeeder_9pose`), both fighter tanks (`rep_fightertank_9pose`),
  both speeder bikes (`imp_speederbike_9pose`) and the skiff
  (`tat_skiff_9pose`). Each clip is in a small bank named after the hull
  (`all_fly_snowspeeder` in `SIDE/all.lvl`, `rep_hover_fightertank` and
  `imp_hover_speederbike` in `SIDE/imp.lvl` and `rep.lvl`,
  `tat_hover_skiff` in `TAT/tat1.lvl`), which `vehicle_fx`'s walker clip
  export could write the same way. The flyer and hover readers take the
  key; what drives the nine poses at runtime is not known yet.

## Hovers on the ground

The retail hover physics uses the class's `AddSpringBody` spheres. The
exported spheres carry individual travel and lift/pitch/roll factors. Gravity
and drive act before contacts and spring forces; the hull pitches and rolls
with its supports.
Grip depends on support and the hull's up vector. A fighter tank stalls and
slides on steep ground instead of driving up at its level-ground speed.
Without springs, the class uses its altitude lift spring and damping.
A class that leaves one of the six spring keys out gets `VelocitySpring` 15,
`VelocityDamp` 5, `OmegaXSpring` 3, `OmegaXDamp` 1, `OmegaZSpring` 3 and
`OmegaZDamp` 1. The AAC-1 names no `OmegaZDamp`, so without its default the
tank kept rolling from side to side.

Water presses a spring as ground does. A spring sunk past its travel in a hull
that is still sinking also halves the fall and takes a tenth of its speed and
turns. The springs take their turns: each lifts before the next meets the
water, so one that stops the sinking spares the rest the drag. Only Battlefront II
lets a class disable this response with `FloatsOnWater 0`.

A hover that hits something is hurt the same way in both games.
`CollisionThreshold` (default 7.5 2.5 0) and `CollisionScale` (default 1 0 0)
are read over those defaults, so one number sets only the first. For a contact
with normal n, limit and factor are `c0 + c1 * dot(up, n) + c2 * dot(forward, n)`
and the damage is `factor * (speed into the surface - limit)^2`, over the limit
only. Buildings, props and terrain hurt only through a spring pressed past its
travel (half its radius unless `BodySpringLength` sets it), so slow bumps and
kerbs below that hard core cost nothing, and ground hurts where a fast hull
bottoms out on it. The speed is lost in the hit, so leaning on a wall costs
nothing more. The exception is a class whose limit falls under zero there: a
speeder bike nosing under a leaning trunk is worn down once a tick. Nobody is
credited, and the rider is hurt only by the hull's destruction. The 2005
speeder bikes set 4 20 0 and 0 -0.0001 -0.1: a tenth of the squared excess
head-on, nothing from the ground.

Here the wall probes stop a hull a little before its springs would. Each
spring's core is therefore followed on along the way the hull was going to the
wall it would have met. In the original games two vehicles that collide also
hurt each other by this rule, whatever part touches; that is not done here yet.

Ground correction schema 10 carries tiltRate, rollRate and support along with
position, velocity and orientation. The extractor exports springs and walker
foot bottoms. Rhen Var Harbor has vehicles; Citadel does not.
The Hailfire collision-mesh centre remains a separate parity finding;
walkers' body pitch from their legs is in "Standing on the ground".

## 2005 ground craft

The hovers, walkers and ground flyers of a 2005 battle are hulls of the same simulation that runs a 2004
battle's: the same hover springs, walker legs and clips, seats, weapons, damage, bot drivers and boarding. At the
battle load the placed pads, the classes the two teams bring to them and each class's rig and collision are
turned once into the record that simulation reads (`rust/content/src/vehicle_swbf2.rs`); the battle then
constructs its hulls as a 2004 battle does, after the 2005 props' bodies.

- A pad names one class for each faction and role (`ClassRepATK`, `ClassCISDEF`, and so on). Team 1 takes
  its faction's attacking class and team 2 its defending one; a pad that names only the other role serves
  the team all the same. The pad's control zone names the command post whose owner it serves, its spawn time is
  the respawn time and its decay time is the hull's wearing-away time. A pad whose post
  has no owner field nothing until one captures it, as in 2004.
- A class's settings, seats, weapons, aimers and barrels are read from its authored property list in order, by
  the same rules the 2004 import follows (the earliest value of a setting wins, a seat's camera and aim keys are
  replaced by later ones). A hover's springs come from its `AddSpringBody` keys. A walker's leg pairs, the
  bottom of each foot, its dying (the death clip's length and the effects played over it) and its final blast
  come from its keys and its model's primitives. Each side's animation bank supplies its walkers' clips
  and the `takeoff` clip that moves a terrain flyer's landing gear and S-foils.
- A `CHUNKSECTION` only says which piece of debris the `Chunk*` keys after it describe. A hover's or walker's
  other keys count wherever they stand: a class may name its speed, camera, legs and weapons after its debris.
- A map with no terrain (the mesh worlds such as Mygeeto and Utapau) still fields its hulls here. The flyers and
  gunships of such a map belong to the space battlefield below, as do those of every space map.
- A vehicle's drawn parts are not part of the record (the simulation reads none): the preparation writes each
  flyer's, hover's and walker's model as a rig beside its side's units (`sides/<side>/craftrigs.*`). The client
  places rigid parts with that rig and keeps skinned vertices in model space. The map can supply a different
  skeleton under the same model name. The client matches each joint to the hull by name, following the nearest
  matching parent or the hull itself if the map lacks that joint. Turrets turn and legs step with their bones. An army
  prepared before these rigs is prepared again by the next preparation. The client's scene gives its battle the
  same pads and classes as the world's admission (the admitted mission names each team's faction), so it has
  the vehicle templates its hulls are drawn from.

What differs from a 2004 battle, put behind the family:

- The goal bots steer the pilot of a ground hull toward its goal as they steer a soldier on foot; the released
  seat policies still aim and fire its guns and board and leave.
- A hull's navigation uses the planning graph's corridors for its size and not the soldier's floor and wall
  probes, which would meet the craft's own body at its start. Where no corridor of its size reaches the goal,
  the craft steers toward it within the barriers, a leg of 20 m at a time.
- A class with no control sections keeps each seat under a vehicle position of its own: once a seat holds a weapon,
  a position of another role (`common.vehiclepositions.gunner` after `.pilot`) begins the next seat, so the AT-TE
  has a pilot, a gunner and a rear gunner and the AT-ST a pilot and a rocket seat. A position spelled
  `common.vehicleposition.*` belongs to a weapon, and a rider named for two positions before any weapon is one seat.
  No seat holds more than two weapons, the most a player's own mounted-control record carries.
- A player takes a seat with the use key, goes to the next seat with the next-weapon key and fires the seat's
  weapons on the two triggers, one weapon for each; a gun holds its fire while the seat's aim is outside its
  aimer's limits. A walker, tread or hover turns with the look, and a ground flyer needs its take-off first.
- The AT-ST's second seat fires a rocket its gunner steers, on the runtime of the rocket carried on foot (`rust/sim/src/recon`).
  It leaves past the muzzle by `FirePointExtraOffset`, or from the vehicle's center when something stands between, and
  never meets its own vehicle. While it flies, the gunner's controls are the rocket's (the primary trigger boosts, the
  secondary sets it off) and the seat fires nothing more. When it ends he has the seat again. If he lets go with the
  use key, dies or loses the vehicle, it blows up where it is without its critical blast.
  In Classic the bot skips this weapon, as in the original. In Enhanced the gunner follows the enemy he fired at
  with the rocket's own turn and pitch rates and boosts once lined up. If the target dies or the rocket passes it,
  the rocket flies straight on. Losing the gunner or the seat ends the flight.
- A soldier is set down on the next point of his post's spawn path that no living hull covers, and a pad whose
  turn has come waits while any soldier on foot stands where its hull would appear.
- A soldier who is told to board walks straight to the seat's reach, on his own side of the hull: a pad often lies
  off the planning graph, and a planned route to a point inside the hull's body does not exist.
- An empty hull breaks down by the rule of both games ("When an empty vehicle breaks down").

## 2005 space battlefields

On a 2005 map with no terrain, the simulation admits capital ships, their
systems and turrets, hangar doors, landing regions and a fixed set of fighter
slots. The released ground and vehicle simulation runs 2004 battles.

Ship systems use the placed building's current F4 life, hull, team and collision
look. That building's F3 entry holds its shield charge, capacity and recharge
rate. Native infantry hits and fighter weapons pass through the same building
mutation. A fully absorbed hit can notify mission rules. Passive recharge runs
once per tick. The mission assigns objective points.

A 2005 craft or ship system evaluates its damage records when its health
changes in its present life. Before any change, a system at full health shows
only the records whose band starts at 100 % and whose effect lasts (an emitter
without a particle limit): the shield generator's glass tank, beam and orb burn
from the mission's start, as the stock game shows them. A record whose effect
burns out after its bursts (a console's spark spray) stays out until the health
changes: it would have gone off unseen when the mission was built, and the
stock game's intact consoles show no sparks. From its earliest change on, each record burns while
the health share is below its start (plus one ten-thousandth) and, for a
positive stop, at or above its stop (minus one ten-thousandth), while any
health is left; a system mended back to full keeps a record whose band
reaches full health. The 2004 rule above is unchanged.

The content loader builds the triangles of a moving frigate or attached turret
in model space. Admission records each collision body, its model bounds and its
placement. Each tick the ship's animation supplies the transform, inverse and
world bounds. Hangar doors carry a lock, a proximity trigger and two opening
fractions for interpolation. A map-local opening clip binds to the model's
skeleton by bone CRC. Mission-controlled passage barriers can follow their door
through the named navigation interface.

A pilot boards a reachable parked craft. Seat input identifies both the fighter
life and the living occupant. The pilot controls flight, throttle, boost and
takeoff or landing. Each occupied seat controls its selected mounted weapons,
aim and lock. The flight profile reads chassis rates separately from turret
rates. Fighter collision sweeps use the hull and wing extremities. Hull contact damage uses the directional quadratic rule (`CollisionThreshold` and `CollisionScale` as three-component `[c0, c1, c2]` polynomials evaluated along `c0 + c1 * dot(up, normal) + c2 * dot(forward, normal)`): when normal impact speed into the surface exceeds `threshold`, hull damage is `scale * (impact_speed - threshold)^2` with no arbitrary speed-cliff instant kill. Each of a craft's collision bodies meets only what the pack marks it for: shots its ordnance bodies, and while it flies its flyer bodies too; soldiers its soldier bodies; other craft its building bodies. Ordnance retains its launch attribution, generation and previous position.

Soldiers' shots and bots' sight end at a craft's bodies for shots, parked or
flying; a bot aboard one sees past it, and past the craft its target is aboard.
A shot hurts the craft at the next step of the battlefield, by its scale for
vehicles and the friendly-fire rule; a craft it destroys loses its crew, to the
shooter's credit. The blasts of soldiers' weapons reach craft the same way, by
the same falloff, cover and friendly-fire rules as a craft round's own blast.
A thermal detonator that touches a craft holds to its hull as it does to a ground
vehicle's. It moves with the craft until its fuse runs out. If the craft is
destroyed first, the detonator comes loose and its fuse keeps running.

Ship self-turrets test range, line of sight, angle and warm-up before firing. A
ship gun's placed class, its weapon, the weapon's ordnance and the ordnance's
blast each take every field through the classes they inherit (a class's own
keys after its parent's), and the weapon is read as a craft's is. A gun no
player works looks for the targets its `AITarget*` flags name from `MinRange`
to `MaxRange`; its rounds go their `Velocity` for their `LifeSpan`, and a beam
reaches its ordnance's `Range`, whatever those ranges are. Such a gun aims
as the game's stationary bot controller aims it: at a craft's lead point
moved by the craft's sphere of miss (the sphere the 2005 soldier bots aim
with; a craft hands it a quarter of its box's diagonal across, doubled as a
flyer and doubled again as a diameter; it widens with the
craft's speed and sudden turns and narrows with the skill of the bots firing
at it), along a direction the gun's controller lets drift over the sphere. The
weapon takes `AIBubbleSizeMultiplier` of the sphere (default 1), which grows
by one for every `AIBubbleScaleDistDivider` metres (default 20) up to
`AIBubbleScaleClamp` times (default 10); a craft with nobody human aboard
takes three tenths of it. A ship object is aimed at exactly; a soldier is aimed
at by torso center with that soldier's own aim-error sphere. A ship gun's
effective pitch limits combine its down-positive seat `PitchLimits` with its
up-positive `AimerPitchLimits`, and its fire points (defaulting to `hp_fire`
when no `FirePointName` is authored) rotate around the aimer pivot with live
yaw and pitch. Destruction of a ship turret by infantry shots emits the same
building-destroyed event, death explosion and destroyed wreck look (locally and
online) as destruction by space ordnance, and expired flak bursts play their
`ExplosionExpire` effect in both local and online battles. A
bot in a craft's turret seat (a gunship's or a bomber's gun) aims the same way
with its seat's own drifting direction: the 2005 game builds those seats as the
same turret objects and gives their bots the same controller. A bot at a
remote turret chair aims the chair's gun so too, with that gun's own drifting
direction (the chair has no aim of its own; its gun's turret step is the only
one that turns it). A ship gun's fire-control alignment check requires its live barrel direction to lie within 22.5 degrees of the aimed point and, past 20 m range, within a perpendicular miss cap of 50 m for flyer targets or 20 m for non-flyer targets. A weapon's `BarrageMin`, `BarrageMax` and `BarrageDelay` count rounds emitted (finishing any in-progress multi-salvo shot once the round count runs out before starting `BarrageDelay`), pacing a bot's trigger in a craft, at a chair or in a gun of its own; a player's held trigger never pauses for them. An empty chair's gun runs on with its trigger up: its shot delay, cool-down and heat go on, and its kick falls.

A shot is `SalvoCount` salvos. The first goes `InitialSalvoDelay` after the shot
begins, in each shot of a held trigger anew, and the others `SalvoDelay` apart:
where the class gives two values, a random time between them. Only then does
`ShotDelay` count, from the next tick on (at once when the salvos follow each
other at once); the part of a tick a gun does not wait out counts towards its
next wait, so its rate does not depend on the tick. A capital ship's box turret
(four salvos 0.25 to 0.5 s apart, then a second) fires its four rounds in about
2.1 s. A shot begun is finished with the trigger up too, a ship gun's whose
target is gone the way it points; leaving or switching away from the gun,
emptying its clip or overheating it drops the rest.

A craft's round is pulled onto the best aligned enemy within its weapon's
auto-aim cone: `AutoAimSize` times 0.072 radians, as the weapon class keeps the
key (a size of 1 is about 4 degrees).

A salvo fires its `ShotsPerSalvo` rounds at once, each from the next fire point
and with its own share of the clip: the V-wing's cannon fires two salvos of
five. A tracer goes out with the first round and every
`SecondaryOrdnancePeriod`th after it, from a craft or a ship gun (the chairs'
chain guns, the V-wing's and the tri-fighter's cannons: every third). Each round leaves its aim by the gun's spread times the difference of two
uniform draws, pitch first, in the craft's or the gun mounting's frame. The
spread is `PitchSpread` and `YawSpread` in degrees, or `MaxSpread` at 0.025
(pitch) and 0.05 (yaw) of its value in radians, the later key winning on each
axis. The V-wing's cannon spreads 3 degrees each way, the tri-fighter's 0.25,
the turret chairs' chain guns 0.3. Each salvo also kicks: it adds
`SpreadPerShot` (degrees) to both spreads, up to `SpreadLimit` (a gun without
one gathers no kick). The kick falls by `SpreadRecoverRate` a second, to zero
for a bot and to minus `SpreadThreshold` for a player, so a player's first
salvos after a rest fly true. It does not fall while the gun warms up with its
trigger held, nor for `CoolDownTime` after the gun stops: its trigger let go,
or the gun overheated or reloading, its trigger held or not (the warmed share
of that time when the trigger is let go during the warm-up). The tri-fighter's
cannon kicks 0.1 degree a salvo up to 1.5, falls 1 degree a second, rests at
minus 1 for a player and cools for 1.25 s; the chain guns fall 0.75 a second.

A round strikes the first thing on its way: a craft, a soldier, a ship object or
a surface without health.

A beam stays active across its `LifeSpan`, re-anchoring to its live turret or craft muzzle and aim direction each tick (retiring immediately if its emitter dies, lands or loses its operator) and dealing `MaxDamage * (dt / LifeSpan)` per tick along its ray. A beam whose ordnance sets `PassThrough` goes on behind the craft and soldiers it strikes, hurting each once per tick, up to the first thing that is neither: terrain, a ship, a ship object, a door. The gunships' ball turret beams, the turret chairs' beam and the two long-range guns' beams set it, and no other ordnance in a space battle does. Any other beam ends at the first thing it strikes.

It deals its direct damage there, by the scale for what it struck.

It also sets off the blast its ordnance names (`ExplosionName`, `Explosion` or
`ExplosionImpact`, the last one given), 0.2 m off the surface. A beam sets off
none. A guided rocket is a craft of its own: it goes up by its class's
`ExplosionDestruct`, past its boost threshold by `ExplosionCritical`. A blast
does its `Damage` inside `DamageRadiusInner`, falling to nothing at
`DamageRadiusOuter` (`DamageRadius` is the outer radius alone), times
`HealthScale` to people, animals and droids, `ArmorScale` to vehicles and
buildings, the scales of their own after those, and `ShieldScale` to a shield.
The distance is to the centre of the bounding sphere of the thing's model (a
craft's prepared `sphere`) less half its radius, so a blast at the skin of
something big does not reach it. Terrain, buildings and live asteroid meshes
between the blast and that centre block splash. Craft and soldiers give no
cover. A rocket hitting a rock explodes just outside the impact face, so the
same rock shields targets on its far side. The bombs and
the V-wing's torpedo do 1,000 within 4.5 m, to 30 m; the gunship's missile and
the droid torpedo 500 to 30 m.

A Space round leaves along its gun's aim at its `Velocity`, without the
craft's own speed. A shell (the Y-wing, TIE bomber and Grievous fighter bombs,
the V-wing's torpedo) then falls straight down in the world at 9.8 m/s² for
each unit of its class's `Gravity` (1 when it names none), with no drag: a
Y-wing bomb (175 m/s, `Gravity` 2.5) dropped in level flight is 12 m down and
175 m out after a second, 110 m down and 525 m out after three. Bolts and
missiles do not fall; their `Gravity`, which most craft guns and torpedoes
name, is never read.

One that strikes nothing is gone after its `LifeSpan`.

Its last step is as long as the life left. There it bursts if its ordnance names
a blast for that (`ExplosionExpire`) and vanishes otherwise; a beam vanishes. Of
the weapons in a space battle only the capital ships' box turrets fire flak,
which bursts about 780 m out (150 within 80 m, falling to nothing at 120 m, to
craft and shields, with zero scale against buildings and soldiers). A guided
rocket goes up by the blast it would strike with; one
whose pilot has left or died goes up where it is, by the plain one.

The developer simulation provides previous and current fighter, projectile,
door and ship state to consumers. The battle client, mission host and navigation
system must connect their own inputs, drawing and planning to these interfaces.
The space event buffer reports overflow. Authoritative damage and admitted
detonations are processed independently of presentation event capacity.

On a prepared space map, an exterior portal belonging to the shield’s hangar sector defines the flyer opening. Its orientation, width and height place the window on the static shield triangles. Moving objects at the opening still collide with aircraft.
A shield's class sets `VehicleCollision` to CLEAR (or NONE), which leaves vehicles no collision with the object, and `UseVCollForFlyers` 1, which gives flyers that vehicle collision too: the game's craft fly through the whole shield, wherever its geometry lies against the portal. Preparation writes the object's static triangles with the vehicle and flyer bits of their collision mask cleared, and a craft's hull sweep passes every static triangle whose mask leaves flyers out.

### Starfighter flight and the pilot's camera

A seat with no pilot animation, or one that does not expose its pilot, hides
its soldier, who rides at the seat's pilot point; every Space Mygeeto craft
hides its crew this way, and a destroyed craft's crew stays hidden.

Turn and pitch rates move linearly toward the stick times the craft's rate, at
TurnFilter and PitchFilter while speeding up and at TurnFilterDecel and
PitchFilterDecel while slowing or reversing. Below 0.7 of full stick an axis
turns at the smaller of TurnRate and PitchRate, blending to its own rate at
full stick; a long full deflection builds up by the buildup multipliers; above
MaxSpeed the rates fall to 0.7 at BoostSpeed (0.5 for a command flyer). The velocity follows the nose at
MomentumFilter. During forward flight thrust keeps the forward speed at
the airspeed, so a hard turn slides a little. After a hangar wall stops the
craft, thrust restores only its forward speed. If an asteroid pushes the
craft backwards, the momentum filter brings it back into forward flight
gradually. This keeps a sustained push from dealing the initial impact
damage every tick. A and D roll past 0.3 of the key's travel, eased at
RollRateFilter, at RollRate; the craft stays rolled when they are let go, and
its wings level at LevelFilter only after 14 seconds without steering once a
yaw past 0.3 has started that wait. Roll lock turns the yaw axis into roll. The
drawn hull leans into a turn by BankAngle times the forward speed times the
yaw rate over the larger of MaxSpeed and BoostSpeed, eased at BankFilter; the
craft flies by the frame that does not lean. Nothing turns a craft back at the
battlefield's edge: a craft with anyone aboard that stays outside the boundary
(tested across the ground plane only; a map can ring each capital ship with
its own boundary path, and inside any of them is inside, as for the ground
maps' boundaries) for 6.5 seconds is destroyed, and the
time starts again whenever it is back inside; an empty craft is left alone. Bot
pilots turn back toward the middle themselves within 150 m of the edge, floor
or ceiling. The floor and ceiling are the mission's fly heights
(SetMinFlyHeight, SetMaxFlyHeight); a mission without them keeps the
battlefield's vertical extent, 1800 m either side of its middle unless the map
gives one. Within two seconds of either at the present climb, the
pitch stick is drawn toward the input that levels the nose, by one minus the
square of that time over two seconds, wholly at the limit, unless the nose
already points away from it.

In Battlefront II space battles the Classic pilot reticle stays on the centre
line at the height of the nose's aim. While the chase camera detaches during a
manoeuvre, the Enhanced reticle also follows that aim sideways. It disappears
when the nose points out of view. The cockpit and gunner sights keep their
usual aim.

The pilot's chase camera follows the frame that does not lean: TrackCenter
plus an offset that moves from FOVEFFectMinCamOffset3rd to
FOVEFFectMaxCamOffset3rd as the forward speed approaches the larger of MaxSpeed
and BoostSpeed, while the horizontal field of view moves from ThirdPersonFOV
to FOVEffect3rd (eased at 25 per second; the cockpit uses FirstPersonFOV and
FOVEffect1st). The position eases toward that point along each camera axis at
MoveTensionX, MoveTensionY and MoveTensionZ, so the camera trails further back
at speed. When a joined pilot's hull is drawn from his prediction, the camera
uses that prediction's lean and velocity too: the delayed snapshot's would make
the hull sway in his picture as he turns. A joined gunner's hull goes on at the
speed and turn the server last gave it, and his view eases into each correction
with it. The camera turns with the hull at once and
looks 0.0877 rad down; only a trick with a camera detach eases its aim, at 20
per second at full detach tightening to 50 as the detach decays at 0.9 per
second. Walls and decks pull
it in as the game's chase camera does: one ray a frame from 1.5 m over the
craft's middle toward the camera, cycling through five starts 0.4 m to its
sides; the nearest clear share of the last five rays is taken at once, a gain
of up to 0.15 is held while anything is still in the way, and the rest lets out
at 0.75 of the boom a second; the hit stops the near plane (0.3 m), and only a
jump past 250 m snaps the camera. While a seat steers a guided rocket the view
is the rocket's own chase camera, from the rocket class's camera keys, and it
comes back to the craft at once when the rocket is gone. Fields of view are horizontal at 4:3;
wider screens keep the vertical. Engine exhaust burns while a craft takes off,
flies and lands, at any speed, and rests only on the deck; its scale ramps from ThrustEffectScaleStart of the way from
MinSpeed to MaxSpeed up to the larger of MaxSpeed and BoostSpeed, clamped only
below. Contrails show only past MaxSpeed and a tenth of the way on to BoostSpeed
(in practice while boosting), growing from ContrailEffectMinScale to
ContrailEffectMaxScale at BoostSpeed; a contrail whose ContrailEffectMinSpeed is
under 0.5 is never drawn (the class default is 1.1). Exhausts, contrails and
damage effects ride a craft where the display draws it that frame (between its
two snapshots at the display's blend, the own craft at its predicted pose), so a
short flame stays on its nozzle at any frame rate.

A craft takes off and lands by the same rules as the 2004 game's craft: taking
off it rises at TakeoffSpeed, an eighth of it on
the deck and all of it TakeoffHeight up; once TakeoffHeight above where it rests
it goes over to flight in TakeoffTime, its climb fading and its speed along the
nose, which follows the throttle, growing. Landing, the lift runs out over
LandingTime while it sinks at LandingSpeed, an eighth of it at the deck and all
of it TakeoffHeight up. As in flight, the speed it moves toward the throttle's
target starts each update from the craft's own motion along its nose; while the
lift is partial that motion is only part of the speed, so the speed stays low
and a craft that lifts off and lands again settles a few metres from its pad.
Meanwhile the stick yaws it as much as it has risen and pitches it as much as it
is lifted, and its nose and wings level at LevelFilterLanding; it sets down on
the deck found by a ray straight down under it (the landing region's or the
pad's floor only where the ray finds nothing) once its up axis is within 0.9375
of straight up. A class without these keys takes the game's defaults
(TakeoffHeight 5, TakeoffTime 5, TakeoffSpeed 3, LandingTime 5, LandingSpeed 3).

Where a craft rests is its LandedHeight: the game makes a craft at its vehicle
spawn and raises it by that much, and takes off and sets down against it on the
same straight-down ray. The class reader sets LandedHeight from the model when it
reads GeometryName (minus the bottom of the model's box, its lowest point at bind
pose, read from the side's craft rigs) and a LandedHeight the class writes after
that replaces it: the ARC-170 1.1 m, the V-wing 0.9 m and the Jedi fighter
0.7 m; every other stock craft stands on the bottom of its model. The vehicle
spawns stand on the hangars' raised landing pads, up to 1.3 m over the floor the
soldiers walk on, and a craft is made on its pad, not on the floor under it
(the ARC-170's and V-wing's wings then reach out over the pad's edge). Content
prepared without craft rigs keeps the earlier rule: the hull collision's
underside 0.15 m clear of the deck. Some stock takeoff clips (the X-wing's and
the Y-wing's) lift the model's root by about the depth of its box on every
frame; the craft is drawn and its engine fire placed without that lift, as the
craft already stands that high.

A vehicle spawn keeps up to its SpawnCount craft out and makes the next one
SpawnTime after it has room, as the game's does. Its time holds only while a
craft it made itself still sits in its spawn box (the box of its craft class's
collision bounds at the spawn, turned by its heading, met by the craft's bounding
sphere), and counts on from where it stood once that craft has gone. A craft of
another spawn standing in the place, crewed or empty, holds neither the time nor
starts it again, but in both modes the new craft is made only once the place is
clear of it, the first tick it is (its collision box, seen from above and in
height, against the new craft's): ours cannot part two hulls made inside each
other, and a take-off from inside another craft would be held on the deck or
ground to pieces against it. A soldier standing in the place holds nothing in
Classic, and the craft is made round him (he is shoved out of the hull). Enhanced
adds one wait: a craft whose time is up waits up to 2 s while a player's soldier,
of either side, stands in its place, and comes the tick he steps out; a bot never
holds it.

Inside a landing region MinSpeed falls to a fifth of itself and at most 10,
MidSpeed to at most 20 and MaxSpeed to at most 60, and the craft slows three
times faster than it speeds up; with the throttle at rest it flies at MidSpeed
there too, so it never stops in the air. When a mission registers landing
regions, a pilot can start landing at any speed inside one. With no regions
the pilot can start a descent anywhere. Over open air the craft keeps
descending until it finds a surface under the gear.

Both triggers on a 2005 craft, including those in its gunner seats, work
only in flight with the craft's model sphere clear of every box the mission
registered with `AddLandingRegion`. This applies in either side's hangar,
even if the deck ray missed. Entering cancels pending salvos and stops
mounted beams. Rounds already launched keep flying. Reloads and cooling
continue. A held trigger can fire again once the sphere clears the box.
Capital-ship turrets and soldiers on foot keep their own fire rules.

### Seats in a craft

A craft's seats are its chassis (the pilot's) and then each seat section in
order (a gunship's co-pilot, its gunners and, on the droid gunship, two
passengers). Each section names its own weapons: `WeaponSection` n is the
seat's n-th weapon, the first fired by the primary attack and the second by
the secondary; there is no weapon to cycle. A person boarding a landed craft
takes the earliest seat that is free or that a bot holds; that bot moves on to
the next free seat after its own, or gets out. The seat keys (1 and 2, the
wheel) move him to the next seat that way that no other person holds, a bot
there trading places with him; the seat he leaves lets go of its controls. A
gunner's aim keeps to his seat's `YawLimits` and `PitchLimits` (yaw from the
nose, left positive; pitch down positive), and a bot gunner takes only targets
inside that arc. A gunner's camera hangs from his seat's turret node, else the
craft's origin, looking along his aim; `TrackCenter`, `TrackOffset`,
`EyePointOffset`, `TiltValue` and the fields of view are the seat's own. Bots
never fire a weapon that launches a steered craft (the gunships' guided
rocket).

### Bot pilots

In a 2005 space battle, bots fly (`rust/sim/src/space/pilots/`). The pilots
run once per fixed tick after the bot controller's phase and before the
soldier phase, and only while a space battlefield is attached; a 2004 battle
never reaches them. They write the intent of the bots they steer and send
craft controls through the seat input a player's controls use, so the next
tick's flight step consumes them. Nothing else of a craft is written.

- **Boarding.** A bot on foot weighs the four nearest free, intact, landed
  craft of its team within the mission's AI vehicle notify radius
  (`SetAIVehicleNotifyRadius`, which the mission host passes through
  `World::space_set_pilot_notify_radius`; without it the battle's bot
  controller's radius, 50 m when the mission sets none) and walks to the
  first it can reach in a straight line (one ray each), so a blocked nearest
  seat does not hide a reachable one. A human on foot heading for the free
  craft nearest them (closing on it, or standing at it) keeps that craft's
  pilot seat: no bot claims it, and a bot walking to it gives it up when the
  human is nearer. The released bot controller has no such rule; its bots
  may take any free craft. It claims the seat, walks to the nearest side of the hull and
  boards through the seat call's reach, team and occupancy check. Two bots
  never claim one seat. A walk that makes no progress for three seconds or
  lasts 25 s gives up; a craft taken or lost frees the bot to choose again. A
  second bot may take a free gunner seat of a craft whose pilot seat is taken,
  and on a transport any free seat; marines prefer riding a transport to
  flying a fighter.
- **A lost pilot.** When a pilot dies, leaves the match or ejects in
  flight, the last bot gunner in seat order takes the stick. It flies
  out of the home hangar, continues a transport's boarding run or joins
  the fight. Human passengers keep their seats and can trade with the bot.
  Switching seats without leaving the craft does not call for a relief
  pilot. A crewed craft still counts against its pad's limit.
- **Whose craft.** A hangar's vehicle spawn serves a team read in its
  properties' order: `Team` sets it and `ControlZone` sets it to the team of
  the command post it names (some maps' hangar spawns say team 0 and take
  their team from their hangar's post alone).
- **Leaving.** Half a second after boarding the pilot presses the action key;
  a transport pilot waits up to 30 s for crew first. Inside the landing region
  it turns at its slowest speed there (a craft never stops in the air; at rest
  throttle it would fly at its middle speed, on a turn twice as wide, as a
  craft coming in to land still does, the pace its approach is laid out for), crosses
  the hangar by short throttle taps and leaves along the track ahead of its pad
  (pads face their opening) straight out at the height it rose to, as the 2005
  game's pilots climb out of a hangar; only an opening too low or too high for
  its hull moves that height, to keep the hull inside it with 1 m to spare.
  (Aiming at the opening's middle, a few metres ahead and well above a craft
  off a low deck, pointed the avoidance at the hangar roof, which turned craft
  into the deck: Space Kashyyyk's CIS lost about a quarter of their take-offs.)
  Outside it chooses the least exposed destination among the four nearest
  launch paths that start beyond the opening. The mission can call
  `EnableFlyerPath(name, 1)` to give a named route or group priority, including
  on open pads. Pilots join within 450 m of the start, prefer a matching
  aircraft class, and visit nodes in authored order. A call with `0` also
  releases pilots already following the route. A pilot skips a node it
  cannot reach in 12 s.
  For 4 s after the path's end a fighter flies level or climbing, below boost
  (a rule of ours: Mygeeto's CIS paths end a few tens of metres over their own
  ship, and a first fight turn diving at boost speed struck its hull).
- **Fighting.** Every half second (staggered by unit slot, also when nothing
  is in view) a pilot picks among enemy craft it can see within 1,500 m and
  the other team's lockable ship systems, self-piloted guns and, while a
  ship's shared shield is up, the hull sections that carry it; objects stay
  destinations without sight. Objects with an AI damage floor are left alone:
  bots cannot destroy them. Each weapon is used on what its `AITarget*` flags
  allow, within its `MinRange` and `MaxRange`; a weapon that fires only on a
  lock counts only against objects the mission makes lockable. An object ranks
  by the distance to its surface, divided by what the pilot's weapons do to it
  a second in its present state (its shield while up, the object after), times
  its cover by its own team's guns that fire on craft, and nearer the less is
  left of its shield or hull; a
  craft that carries building-only ordnance (a bomber) prefers objects and
  counts a craft as four times farther.
- **Open platforms (Enhanced only).** With no hangar exits, landing regions
  or ship systems to patrol, a pilot without a target turns back toward the
  middle of the battlefield at the current height when more than 150 m away.
  An altitude warning alone leaves pursuit intact. Pilots turn back when
  outside the horizontal boundary or about to cross it within the room
  needed for a turn. Craft that hover at neutral throttle use at least half
  forward throttle in patrol and pursuit. A descending craft looks ahead
  by the time it takes to pitch one radian. If the projected path reaches
  a region that can hurt the pilot, it slows down and pulls up. Avoidance
  of nearby craft and solid obstacles still takes priority.
- **Attack runs.** A run on an object is laid out for the weapon that hurts it
  most: from far out on the first of six sides (above, below and the four
  level ways, nearest first) whose line toward the object's centre meets the
  object before anything else, the run aims at the point of the surface that
  line meets and starts that weapon's reach (at most 600 m) plus 150 m back
  along it. Run points ride in the object's own frame, so a run on a moving
  frigate moves with it, and the aim leads the object's motion. The pilot
  flies out to the start, then dives along the line; a dive with ordnance
  (bombs, lock-on missiles) is flown at the craft's least speed. It keeps to
  its object until it breaks off, 150 m out or farther when the craft needs
  more room to turn, then heads back out to the start for another pass; a body
  in the way other than the object (a friendly frigate beside the line) is
  steered round and the dive goes on. At a craft a pilot leads with the weapon
  that will fire, offset by one tenth of the target craft's sphere of miss
  along the shooter's drifting direction (zero when a human rides the shooter's
  craft, scaled by the weapon's `AIBubble*` keys and reduced to three tenths
  against bot-crewed craft), and fires it when its nose, along which rounds
  leave, lies within 2.6 degrees of that aim point or
  the target's angular size, and the line from the muzzle to the target meets
  no other body; at an object it fires when the path its rounds take from the
  muzzle (along the nose, falling by their gravity on the way) meets the
  object before anything else. Lock weapons hold the lock key inside their cone
  and range and fire when the lock is theirs. No round is fired with a craft of
  the shooter's team on the line. Bombs are released anywhere in their range.
  A pilot that has had no shot at a craft for 20 s (two craft circling each
  other) gives it up and leaves it alone for 15 s; an object no side reaches
  is left alone for as long. A sharp hull loss starts a barrel roll.
- **Flags (Enhanced only).** In one-flag and two-flag space battles, one
  bot per army flies for the flag. A carrier takes priority.
  Otherwise the nearest pilot in the fight goes for a free flag the team
  can take. Pilots repairing or evading fire stay on their current course.
  The other pilots continue fighting. To avoid circling a nearby flag, the
  pilot flies straight until the turn can pass through it, allowing 25%
  extra turning room. If both armies approach the same flag, the farther
  pilot gives way within 150 m. They trade priority after every ten seconds
  spent giving way. This is an Eternal steering rule. The mission still
  controls pickup, drops, returns and scoring.

  The carrier aims for the first active region named by the team's
  `CTFOffense` goals. A single active region marked for the team or for
  everyone takes priority over inactive goals. If no active region is
  marked directly, the pilot checks for a marked prop, as used in stock
  space missions after pickup. The pilot aims for the centre of the one
  active region containing the prop. A marker on the flag itself gives no
  delivery order. With no active destination, the pilot uses the first
  named goal or a single marked region. Without a destination the pilot
  keeps fighting. On a delivery run the pilot skips repairs and
  landing. A hull beyond the objective only diverts the craft when it needs
  room to turn. The pilot still avoids moving asteroids. Classic pilots
  keep their normal flight orders even if they happen to pick up a flag.
- **Avoidance.** One flyer ray a tick alternates between the flight path (from
  the centre or a hull edge in turn: its widest point either side, and its own
  top and bottom, which every craft's hull has further over its middle than
  under it) and the way the pilot wants to turn, and
  reaches 2.6 s of flight plus 1.6 turning radii; a surface there turns the
  craft along it and away from it at its slowest speed, and a traffic turn
  does not overrule that. Below the avoidance speed inside a hangar the craft
  keeps to its pad's clear track. Every tick the closest approach to each
  other craft within 150 m is tested, and a coming collision turns the craft
  away. A hull contact turns the craft away from the touched surface; contact
  lasting 45 ticks pins it, and it backs off and lines up again.
- **Mending and landing.** Below half its hull, after a sharp loss, or below
  three quarters inside the reach of enemy self-piloted guns that fire on
  craft (a gun that fires only on ship objects is no danger, however far it
  reaches), a pilot breaks off; inside the guns' reach it first flies clear of
  them (up to 8 s). Only a
  seated pilot of a repairing class mends a craft, on the deck as in flight,
  so such a pilot mends it flying away from the middle of the enemy's ship
  objects at full throttle and fights again at 90% hull; one that cannot
  repair gains nothing at home and fights on. Still under half its hull within
  150 m of its patrol point, a pilot heads home: to a
  line-up point out on its track, along the opening's axis by following the
  line, round again if off the axis halfway in, through the opening, and the
  action key at landing speed over a spot inside the landing region in the gap
  across the opening farthest from every pad track and parked craft, where
  its middle comes down on the hangar's deck (the first surface straight
  down from 4 m over the spot, where the craft stops to land, within 1.5 m
  of the middle height of what lies under all the spots weighed: a pad, up
  to 1.3 m proud, passes, a strut's or pillar's top does not; else the next
  roomiest, then 10 m further in;
  only the middle, as a gunship's wingtips over a hangar's side steps land
  well); the
  landing state brakes the craft. Reaching the spot's depth, or with the
  spot behind it, a pilot lands where it is beside the spot (within its
  hull's room plus 5 m), or further off only where nothing stands in the
  column its hull settles through (straight down from its middle and from
  each corner of its box, 1 m out, the first surfaces within 1.5 m of each
  other; another craft is left to the room rule), and the action key
  always waits until the first surface under the craft is the spot's
  deck: a craft that set down wherever it was, 17
  to 22 m to one side of its spot, came down on Space Tatooine's deck
  struts and against walls, called the landing off and was lost lifting
  off. It leaves again at 90% hull or after 45 s.
  Transports fly to the enemy hangar and land there; their crew leave and
  fight on foot.
- **Chairs and gunners.** A free bot with no waiting craft in reach takes a free
  remote turret chair on its own ship within the battle's AI vehicle notify
  radius (`SetAIVehicleNotifyRadius`), walking straight on the same deck when
  clear or routing through interior navigation up ramps and through proximity
  doors, for up to two minutes. Unless the mission keeps bots in turrets
  (`SetStayInTurrets`), as the 2005 game does it takes one only while its
  controller has a target that the chair's gun can turn to (inside the gun's
  yaw and pitch arcs; no range is asked), and leaves it after 10 s without a
  target (10,000 s when the mission keeps bots in turrets). A soldier's target
  is the soldier his controller fires at, or else the nearest enemy craft with
  someone aboard he sees as the 2005 game's sight has it: in front of him
  (within 77.5 degrees of his facing, or within 10 m), no farther than the
  craft's model sphere radius times 20 plus 30 m (twice that with someone human
  aboard), and a clear line from his eyes (a hangar's shield does not stop
  it). A craft he saw earlier is not remembered. A chair whose
  class sets a `PilotAnimation` and `IsPilotExposed` puts whoever works it at
  its `PilotPosition` node, as the 2005 game seats an exposed rider: the body
  is there, where shots meet it, and is drawn sitting in the `PilotAnimation`
  (the soldier bank's clip of that name); he gets up where he stood when he
  took the chair. Chairs and
  gunners choose among the nearest enemy craft in reach only those they can
  see, fire when their sight (for a chair, the gun's barrel) lies on its lead
  point and the line is clear, and let go of the trigger without a target. A
  gunner with no craft in reach whose gun may be used on ship objects takes
  the nearest enemy object in reach it can see. Both work their guns within the
  weapon's `MaxRange`, and they and pilots aim a beam, which strikes at once, at
  its target and not ahead of it.
- **Difficulty.** Aim follows the wanted line through the released bot aim
  filter with the battle's skill curves for the team, handed the chosen
  weapon as the released aim code expects: a guided rocket counts as remote
  (half the aim response, no spread scale); missiles and torpedoes count as
  launchers and every other weapon as a cannon, and the released code treats
  the two alike: the full aim response and the skill's spread scale. That
  scale reaches only the kick a weapon gathers shot by shot (`SpreadPerShot`
  times the scale each salvo, up to `SpreadLimit`): a weapon's own spread is
  the same in a bot's hands as in a player's. Each seat hands its guns the
  scale its aim filter returned (a chair hands it to its gun with the aim), so
  the tier changes the aim's acceleration and damping and how fast a kicking
  gun spreads in a burst. With no player in the battle every team has the
  enemy skill: a scale of 2.68 at easy, 1.6 at medium and 1.3 at hard (with a
  player, the player's team 2.46, 2.68 and 2.68). The bot aims along the
  filter's line itself.

Storage is reserved at admission (one row a unit slot, one claim row a craft)
and a warm tick allocates nothing. The scans state their limits: craft up to
the battle's admitted fighter slots, 256 ship objects rescanned twice a
second, four seats a choice and two candidates a sight choice; anything past
a limit is counted in the census. `World::space_pilot_view`,
`space_pilot_hold` (keep one soldier life on foot; it ends a walk to a seat
or chair, a stale reference is refused and the slot's next life starts
unheld), `space_pilot_rows`, `space_pilot_census`, `space_pilot_routes`,
`space_pilot_notify_radius`, `space_ray` and `space_walk_blocker` (the body a
soldier's straight walk meets, as the pilots test a walk to a seat) expose the
pilots to tools and to the goal bots. The distances, times and shares above are named `PROVISIONAL_`
constants until measurements of the 2005 game settle them. The headless test
`bfe-content-native/tests/space_pilots.rs` runs a prepared Space Assault
battle with them.

In the developer Space Assault battle, pilots come from the mission roster.
Set `BFE_DEV_SWBF2_SCRIPTED_PILOTS=1` before launch to use the two scripted
target pilots for a repeatable sortie. In that mode ordinary soldiers leave
the parked craft available to the player. The same mission script scores both modes.
