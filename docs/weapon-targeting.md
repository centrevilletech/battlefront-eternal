# Weapon cursors, launcher locks and salvos

How the port draws weapon cursors, acquires and keeps launcher locks, and
schedules salvos, following the original game's behavior. No retail code or
assets are included here.

## Original behavior

- A textured reticle with positive class `LockOffAngle` draws **eight radial
  ticks at the aiming anchor**, not a circle at the target. Each tick extends
  five interface units. Radii are `width * angleRadians * zoom / horizontalFov`
  and `height * angleRadians * zoom / (horizontalFov * .75)`.
- The target diamond is drawn only while the launcher is acquiring a lock on a
  target. Its half-size is `32 - 24 * progress`; alpha is
  `floor(15 + 240 * progress²)`. Target projection is separate from the
  aiming anchor. The reticle texture keeps its original pixel size in
  interface units.
- `LockOnRange`, `LockOnAngle` and target masks belong to the base weapon
  class. Their presence does not grant launcher behavior. Stock rifles and
  pistols contain range and lock-time fields too.
- Missile launchers acquire a target automatically, advance the timer without
  a held trigger, and reset progress on target/subtarget changes. Completed
  acquisition gates the target passed into a projectile.
- `ClearLockOnFire` defaults to true, `LockTime` to zero. The lock is cleared
  when leaving the firing state when configured. A non-positive lock duration
  uses `MaxPressedTime` as its fallback.
- A completed lock is retained in `LockOffAngle`; before completion the
  acquisition cone is used and candidates are compared. A completed valid
  target receives score zero, preventing another candidate from stealing it.
  Range eligibility uses distance to the target bounds, not merely axial
  distance. Both retention and acquisition perform visibility checks and
  target-mask tests.
- A weapon initializes its salvo count and initial delay; delayed salvos
  advance each update, emit `ShotsPerSalvo` rounds, spend ammo and add heat
  per round, and add spread per salvo. Deselecting cancels pending salvos.
  `SalvoCount` is not a synonym for `ShotsPerSalvo`.
- A guided missile recomputes its desired direction from the target point
  each update, with authored turning and waver ramp. If its target reference
  is lost it keeps the last desired direction.
- Every candidate is scored with one cone test: the target's point is the
  centre of its bounding box, its radius half that box's diagonal. A candidate
  passes when it lies ahead, within the range plus that radius, and its
  distance from the view line is at most `t * angle + radius` (t its distance
  along the line); the score is `16 d^2 + t`. `LockOnAngle` is stored in
  radians; `AutoAimSize` writes the same field as `AutoAimSize * 0.072`, so
  the later of the two keys wins. While the channel's trigger is held, a not
  yet locked current target is kept in `LockOnAngle + 45` degrees.

The rules above are Battlefront's (2004). Battlefront II replaced the
launcher's search with the player's own choice, below.

## Battlefront II: the marked target

In Battlefront II (2005) no player's launcher looks for a target. The
player, a soldier or a droideka or in a seat, marks one enemy with the lock
control, whatever he holds, and his weapon works on that one
(`units::target_lock`).

- **A press marks** the best placed enemy: alive, in sight, within 100 m (the
  weapon's `TargetLockMaxDistance`, when it has one) and about 37 degrees of
  the aim (cosine 0.8). The nearest wins, but one within about 11 degrees of the aim (cosine 0.98) comes before any other, and one
  within about 4 (cosine 0.998) before those. A further press takes the next
  enemy not shown yet; when all had their turn it starts over. Once a target
  has been marked for half a second, the next press compares all others again.
- **Holding** the control for more than 0.3 seconds lets the target go.
- **What can be marked** follows the target flags of the weapon in hand
  (person, animal, droid, vehicle, building). A rocket launcher marks vehicles
  only; most guns mark soldiers, heroes among them. Only enemies are marked,
  never a neutral or a friend.
- **The mark ends** when the target dies, changes sides or is no target for
  the weapon now in hand, or after two seconds in a row out of sight, past
  110 m (the weapon's `TargetLockMaxDistanceLose`) or behind the player
  (cosine below 0.1). A soldier who boards a vehicle or a craft hands the mark
  to it. A droideka loses its mark as it folds up and marks nothing while it
  rolls.
- **In a seat** of a vehicle, walker, turret or craft the same control marks for
  the seat's first weapon, from the seat's own sight line, and boarding keeps a
  mark that weapon allows. Drivers and gunners keep a mark at any angle. A pilot
  marks enemies all around him and keeps one ten seconds out of sight or range.
  No stock vehicle weapon of a ground battle locks: there the mark only tells
  the player about his target. Space battles have their own ranges and
  launchers ([vehicles.md](vehicles.md)).
- **In a Space battle** a player on foot marks enemy craft too, parked or
  flying, by the same rules, and his launcher's rockets follow them. As with a
  fighter's missile, a barrel roll moves the point the rocket steers for 17 m to
  the side the craft slides away from, and a loop moves it 10 m down.
- **A missile launcher** locks by itself on the marked target while that is
  within about 26 degrees of its line (cosine 0.9) and in sight. The lock takes
  `LockTime` and starts over when either fails or the target changes. A rocket
  fired before then flies straight. `LockOnRange`, `LockOnAngle` and
  `LockOffAngle` play no part for these launchers.
- **The battle screens** read the mark from the player's own record, in local
  and online battles alike: `Hud::marked` is the target, `Hud::lock_target`
  the launcher's lock on it, with its progress and its trigger.
- Zooming changes nothing. Bots do not mark: their launchers take the target
  their controller chose, as in Battlefront.

A repair tool needs no mark: it works on what the player aims at.

The original has an option that marks the first enemy a player hits. It is a
setting of the player's profile, off by default, and counts only outside
multiplayer. It is not reproduced.

## The lock cone (port)

**A person's launcher in 2004**, on foot or in the seat of a vehicle or craft,
uses the original's search with the cone test and score above
(`targeting::lock_pick_swbf1` on foot):

- A finished lock is kept inside `LockOffAngle`, whatever else is in view.
  An unfinished one is kept inside `LockOnAngle`, opened by 45 degrees while
  its trigger is held, but a target with a lower score still takes it.
- Every living unit in view competes, soldiers before hulls and buildings.
  One the weapon cannot lock wins the search on a lower score like any other,
  and then there is no lock: a soldier of either side in front of a tank
  prevents a new lock on it. Once the leader is lockable, the others drop out.
- The search goes out to the longer of the weapon's own range (its rounds'
  speed times their life) and `LockOnRange`. What stands past `LockOnRange`
  cannot be locked, but it still competes and can prevent a lock.
- Only the ground, scenery and buildings hide a target. Vehicles and soldiers
  never do. The sight line ends one target radius short of the target.
- The ball about a hull is generous close by: a tank 6.66 m in radius locks
  from 15 m with the reticle 30 degrees off its centre, as in the original.

The 2004 reticle and enemy health bar use the same search. In both games,
the HUD checks sight all the way to a soldier's or droideka's centre, since
the targeting sphere can reach through a wall. If cover hides the centre,
the reticle can still identify an exposed head. The weapon's aim must
intersect a body part. The HUD follows that ray to the hit or the depth
of the unit's centre, whichever is farther, then checks the short line
back to the centre. Both segments must be clear so a hit shape poking
through a wall cannot reveal the soldier. These checks also apply while
a weapon holds a lock. The lock and its diamond keep their own rules.

**Everything else** (2005 battles, and turrets in both games) takes the hull
itself: `span` measures the smallest angle between the reticle line and
any point of the target (a vehicle is its collision box in its own frame,
anything else its bounding sphere). Acquisition needs that angle within
`LockOnAngle`, a completed lock is kept within `LockOffAngle`, and the
nearest point must lie within `LockOnRange` and be in sight. Among candidates
the one nearest the line wins, then the nearer.

The cone runs along the reticle line, from the weapon's origin through the
point under the crosshair: a soldier's `shotDir`, a vehicle seat's
`reticleRay` (through the seat's target, which a chase camera's crosshair
places), a turret's crosshair point. The native targeting owner serves soldiers, vehicle seats and turrets
for the player, bots and network humans. A bot's launcher takes its controller's masked target
(`botLockTarget`); a human's, local or networked, only what his view puts
in the cone, so a pooled body's stale bot target can never lock for him.

## Port changes

`rust/sim` (`combat`) separates missile-launcher capability from the
ordinary reticle's target-colour selection. Infantry, vehicle seats and
manned turrets feed eligible targets into the native acquisition phase. AI weapons
use their controller's masked target instead of acquiring through a human
crosshair. Dead, changed-generation, obscured and out-of-cone targets lose
the lock; switching weapons clears acquisition.

Lock identity, generation, elapsed time and completion are simulation
fields. Shots capture their guidance identity, so later weapon changes
cannot retarget already-fired missiles. The entity protocol's weapon state
carries these fields and pending salvo timing. Rendering never advances
acquisition. It projects the diamond against the current rendered
camera and follows interpolated target poses, including chase view.

The HUD draws the original reticle texture, the eight aiming ticks and the
separate fading diamond. The inferred range-plus-time marker has been
removed. In particular, ordinary rifles, pistols and the EMP cannon do not
receive missile lock diamonds. A tow-cable weapon's range and timing do
not by themselves enable this launcher cursor either. Reticle dimensions
retain their native size if the raster upgrade replaces their source image.

The Rebel torpedo launcher authors `SalvoCount=2`, `ShotsPerSalvo=1`,
`InitialSalvoDelay=.25`, `SalvoDelay=.25`, `ShotDelay=0`, and a two-round
clip. One trigger now emits rockets at .25 and .50 seconds, including when
the trigger is released in between. ARC/Republic, CIS and Imperial
launchers retain their own one-salvo schedules. Salvos preserve shot
patterns, per-round ammunition/heat and per-salvo spread. Zero-delay
bottomless automatic weapons are bounded to one trigger sequence per
update to prevent an infinite loop.

## Checks and limits

### Tank missile gameplay

The fighter tanks' (the Republic IFT-X and the Imperial IFT-T, which
carry the same concussion missile) and the Rebel combat speeder's missile
channels use the shared launcher acquisition and homing path. Their retail
definitions are unguided cannon/bullet weapons with targeting disabled; the
runtime applies an explicit gameplay override when constructing vehicle
seats. Acquisition takes one second within 150 metres, with a six-degree
acquisition cone and ten-degree retention cone, against enemy vehicles.
Projectile speed, damage, ammunition and firing schedules remain authored.
The override also supplies AI target masks, since extracted AI records
otherwise override weapon flags. The Hailfire keeps its existing authored
launcher settings.

A vehicle seat draws both channels' reticles at one anchor, each coloured by
its own weapon's target, as the original game does (docs/formats.md, "Seated");
the lock diamond is the seat's missile launcher's on whichever channel it is,
so it is visible before firing, and the enemy health panel follows channel
0's target.
`cargo test --locked --workspace` checks the overrides, extracted ground
launchers, moving-target guidance, target generation loss, HUD channel
selection, and the vehicle constructor plus player and AI firing paths.
Battlefront I aircraft use the same per-weapon search; Battlefront II ones over a ground map
keep the shared flight lock (docs/vehicles.md).

`cargo test --locked --workspace` checks projectile guidance and all four
infantry launcher schedules when local extracts exist. The synthetic frozen
weapon corpus checks 3,880 native timer, charge, lock-reset, salvo, spread and
shot checkpoints against recorded results.
Native acquisition and crew-team changes are exercised by
`cargo test --locked --workspace`; the client's scope alignment uses the
published basis, and the displayed aim stays aligned in both views while
authoritative packets are pending.

A vehicle's class can mark parts of its collision model for missiles to steer
for (`TargetableCollision`): the AT-ST's and AT-RT's head, the AT-AT's thighs
and shins, a point on the fighter tanks. A homing missile steers for the
middle of the marked part most nearly ahead of it, chosen anew each tick, in
both games. The 2004 game keeps the part a player's search found for the
whole flight; bots choose as here. A vehicle that marks none (the spider
walker and the AT-TE among them) is steered for at the middle of its
collision box, which on those walkers is inside the body. The original steers
for the middle of the model's bounding sphere there, within 1.3 m of it on
both. Locks, assists and bots' aim still use the middle of the box for every
vehicle. The parts' places come from preparation (`targets` in 2004
`vehicles.json`) or the 2005 class reader.

The bitmap itself is the extracted retail asset; line drawing uses the
port's HUD quad renderer rather than the original D3D line path.

Weapon and Arsenal now retain construction, selection, corrected state and HUD
accessors. The native simulation and ClientPrediction own firing and reload
advancement. Weapon.spread remains a read-only cursor geometry dependency; it
does not advance the weapon or select a shot.
