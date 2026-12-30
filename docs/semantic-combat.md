# Semantic combat replication

The shared `Ordnance` simulation owns trajectories, collision, lag compensation,
damage, ammunition and explosions. Networking observes `onLaunch`, `onImpact`,
`onProjectile` and `onExplode`;
it does not implement a second firing simulation. `SimEvents` supplies damage and
death notifications. Observation failures are reported through `drainFaults()` and
never interrupt a shared simulation step.

Kind 8 records (`rust/sim` (`wire`)) carry combat. Schema 1 describes one bolt;
schema 2 terminates it. Every projectile gets its own ID, including pellets and
repeated automatic shots. The input fire ID is only a predicted-effect identity.
Position, direction, visual offset, speed, remaining lifetime and merge distance
are float64 values. Lag-compensated launches retain their original sampled tick.

On dedicated Battlefront II servers, one schema 8 `shot` notice supplies the muzzle flash and firing sound for
an infantry blast. The pellets share a shooter, weapon, trigger, tick and
firing point. Their trajectories, impacts and damage remain separate.
The notice omits the default mount, seat, repair, melee and swing fields.
A client who is not the shooter gets the notice of a blast of several
pellets a second time, in a later packet within 8 ticks, when everything else
has been sent and there is still room. The copy has the same record ID, so the
client ignores it if the first one arrived. Server recordings keep one notice.
Instant Action keeps its
per-round notices.

Launch and terminal records share an ID. A terminal wins even at the same tick
and remains remembered until the original flight expiry plus 120 ticks. Cosmetic
impact effects are limited to 18 ticks, but that limit does not remove terminal
identity. The receiver advances an independent monotonic expiry frontier, so an
old packet cannot revive an expired projectile after garbage collection. Session
epoch changes clear identity state. Capture and presentation have explicit
capacity limits; the scheduler must separately bound bytes and retained IDs.

A bolt class with a `FadeOutTime` (the sniper rifles) stays drawn where it
stopped while that runs (`docs/formats.md`, "Bolts"; the ordnance phase's `draw_bolt`). Its
terminal does not end the client's bolt: the flight is cut at the terminal's point
and the phase's linear frame then reports it ended and fading. When the terminal has
replaced its launch before the client saw it (a round that struck within the tick
it was fired, or a lag-compensated shot that caught up to its target at once),
the client draws it from the shooter's gun as drawn there to the terminal's point,
starting at the launch tick the terminal carries. The player's own predicted
round is cut at the terminal's point the same way (`PredictedShots.stop`). This is
presentation only; the records are unchanged.

Schemas 3 and 4 carry hit feedback and kill notifications. They never change
health. Actor dead state drives persistent corpse animation, independently of
notification delivery. Generation checks prevent old damage/death notifications
from affecting a respawned body.

In Battlefront (2004), schema 3 also tells a player when their shot takes
health from an enemy command post building. The direct hit and its blast
share one marker per shooter life and post in a tick. Repairs, friendly
posts and scenery give no marker. The notice does not alert bots.

The client uses the ordnance presentation phase (`rust/bfe-presentation (ordnance.rs)`), animator, weapon flash and sound APIs.
It never calls `stepBolt`, collision, or a damage hook for replicated projectiles.
Matched local data defines the ordnance registry; the handshake compares sorted
content paths before accepting numeric IDs.

Tests exercise actual shared bolt launch and impact, cosmetic flight,
feedback, duplicate/reordered delivery, exact fractional lifetime, pellet identity,
expiry garbage collection and observer fault isolation. Existing local bolt
replication tests remain required.

Schema 5 carries short-lived explosions through shared `presentExplosion`, which
plays effects, sound and light without applying client damage. Schemas 6 and 7
carry dynamic projectile samples and removal. Grenades, missiles, shells and beams
use authoritative absolute position/velocity/orientation or beam endpoints; the
client does not replay collision, homing or random bounces. Thrown items (mines
and power-ups, which travel as item records, not combat schemas) are the one
explicit exception: their flight is deterministic, so a client flies its copy
with the world's own flight rules against its own collision and the server's
item records steer it (`rust/bfe-presentation (items.rs)`,
docs/snapshot-delta-design.md "Remote presentation"); the server alone decides
where an item ends up and who takes it. Samples retain at most
eight points, render three ticks behind, and extrapolate velocity by at most three
ticks. Dynamic records expire after 18 ticks and cannot resurrect after removal.
Their 81-byte sample payload is separate from the containing record/packet headers.

The combat schemas are part of the one mandatory simulation contract
([network-contract.md](network-contract.md)): a client that cannot decode them
is refused at the handshake, and no feature capability negotiation exists. Human
network flight also uses a fixed steering-assist policy so locally sampled remote
targets cannot change the shared flight simulation's steering gain; offline
flight and weapon assist retain their existing behavior.

When gameplay gains a mutable projectile field, determine whether it changes
simulation or only presentation. Keep simulation changes in shared Ordnance and
add an explicit semantic field or event only when the remote presentation needs
it. Own prediction recoil uses the shared recoil rule (`PlayerCombat.updateKick`,
ported in `rust/sim/src/combat/combat.rs`) on a private copied kick state; authoritative combat and weapon state remain untouched.

### Delivery and display timing

Capture retains both an undrained launch and its terminal, even at the same
tick. The per-client cosmetic outbox resends launches, first projectile samples,
terminals and explosions until snapshot acknowledgement, within expiry and
capacity bounds. Split own packets acknowledge only after both parts arrive.

Remote terminals shorten a bolt to its impact point; impacts and explosions
play at the displayed world clock, rather than receipt. A late launch can begin
at the drawn muzzle within 24 ticks of execution. Sniper streaks then fade at
the shortened endpoint. Own predicted hits retain immediate feedback. Dynamic
projectiles coast between samples and end at the terminal tick.

In both games, a predicted bolt can fly for its full `LifeSpan`. The client
traces that range for obstructions. A matching launch confirms the same
visible bolt and can shorten its flight to a nearer hit. The client keeps
even a short shot for one second to match a delayed launch. This does not
change how long the bolt is visible in either look.

For Battlefront II automatic infantry bolts with base spread, an online
player sees each shot as soon as the weapon fires in replay. The press uses
the battle's spread seed. Unseeded repeats sample the same spread locally,
using the shooter, life, channel and replay tick. The launch confirms one
predicted bolt. Its actual trajectory can differ, and the battle decides
hits and impacts. In Instant Action, a replay shot with zero angular offsets
leaves the visible bolt to the battle's launch.

Accepted explosion events wait for the visual clock, independently of newer
snapshot receipt. Once received within their wire lifetime, they display once
on the initial eligible rendered frame, including after a slow frame. Expired
retransmissions are still rejected; they cannot restart an explosion.

### Sniper rounds online

A sniper rifle's round is a 2000 m/s bolt and the head a 0.17 m sphere, so
lag compensation has to be exact. `cargo test --locked --workspace` models a
shooter whose client sees the target as history recorded it (round trip, input
lead and playout delay back), leads it by the round's flight and presses;
the target strafes at 7 m/s. Before these changes a strafing shooter's head
shots landed 3 to 10% of the time at any round trip, and a standing shooter's
fell from 80% to 13% between 0 and 160 ms with a 10-tick playout delay and
jitter. After them every case measured lands 97 to 100%.

- **The shooter is not rewound.** His client predicts his body ahead to the
  tick his press runs on and fires from there; the host moved his muzzle
  back to the view tick, shifting the round by his own movement over the
  round trip (`Ordnance.bolt`). Only the others are sampled at the view tick.
- **The rewind budget allows for the round trip.** The lead the host
  measures (`command.tick - server tick` on arrival) leaves out the transit,
  since the stamp follows the server clock as estimated one way behind it.
  `rewindBudgetTicks` now adds 18 ticks (300 ms) of round trip and the
  playout clock's 12-tick snap to the lead, playout maximum and 2, within the
  48 ticks kept. A view older than the budget is still clamped.
- **A late press is locked out from when it was pressed.** A press whose edge
  ran after its stamped tick (`late`) starts the single-shot lockout that
  much earlier (`rust/sim` (`combat::weapons`)), so the shooter's next
  on-time press, which his client drew and sounded, is not dropped as inside
  the lockout.
- **Scoped targets stay fresh.** Anything within 0.98 of the aim is sent every
  3 ticks out to 320 m (was 200 m), past the rifles' 300 m reach, so the body
  drawn under the reticle is not coasting between rare samples.
- **The hit marker is predicted.** A sniper round's cosmetic stops on the
  soldier as the client draws him (`PredictedShots`); that strike now shows the
  hit marker and, on a head, the Enhanced flourish at once. The host's damage
  feedback for the same target within 1.5 s is not shown again
  (`claimPredictedHit`); the host still decides the damage.
