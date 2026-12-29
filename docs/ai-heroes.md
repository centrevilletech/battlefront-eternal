# Classic heroes and melee

The existing population service allocates heroes and preserves their class
on respawn. Hero content remains an ordinary soldier class; `character.hero`
sets `unit.hero`. The stock classes are Mace, Dooku, Luke, snow Luke and
Vader. Snow Luke is a content variant. No score meter, timed possession or
force powers are added.

## Gameplay

`rust/sim` (`combat`) supplies the shared combat implementation with:

- `regenerate(combat, dt)`: living actors recover authored `AddHealth` per
  second, clamped to `MaxHealth`. Stock heroes have both values set to
  1,000,000. Damage remains ordinary finite health subtraction. Dead actors
  cannot regenerate, including after force-death damage. Capture and boarding
  use their authored `CapturePosts=0` and `NoEnterVehicles=1`.
- `prepareMelee(arsenal)`: installs `MeleeSwing` on melee weapons while
  retaining their common Arsenal selection, input and AI interfaces. Melee
  has unlimited ammo and never reloads. A press starts a swing; presses
  during a swing and holding do not restart it. Swing entry spends an update
  setting its clock to zero. Hit fires once when `old <= hit < old + dt`;
  completion occurs strictly after duration. The stock swing lasts 0.7 s
  with a hit at 0.5 s. Its selected swing index chooses shoot/shoot2/shoot3.
- `meleeStrike(combat)`: up to ten local eligible objects within the box
  around origin + aim, each tested by its own strict-under-2-metre ray.
  Successful contacts deliver 1000 damage with unit type scales of 1 through
  the existing projectile damage callbacks, preserving credit and friendly
  fire settings. Several objects can be struck. There is no added team
  filter or world-occlusion rule in the swing itself. Soldiers use their
  existing hit shapes; vehicles and buildings use their collision BVHs.
- `attachBlade(...)`: core and glow under the existing held hilt, using its
  authored fire point and native local tip displacement `(0, 0.8, 0.5)`.
  Both textures run along the blade: 0.08 m (core) and 0.16 m (glow) to each
  side, with the rounded end as far again past the tip.
  Body visibility, pooling and animation thus also control blade visibility.

`PlayerCombat` runs these rules for human and bot inputs. Native melee asks
for a button press independently of the generic weapon's TriggerSingle
property. The port's `weaponAI` adapter routes melee fire requests through
its existing single-shot input consumer so continuous AI pursuit supplies
new presses. The exact cadence of this adapter is a port integration choice;
physical swing and hit timing follow the original game's conditions.

The existing extracted animation sets already include sabre actions and the
sabre → tool → pistol → rifle fallback. No shared animation pack is replaced.

## Defense compatibility

`tools/zero_weapons.py` records `canDeflectAuthored` separately from effective
`CanDeflect`. Absent values use `bf1-cloned-melee-cleared-v1`: effective zero,
as for all five stock sabers in the original game. Explicit values are read
the way the original game reads integer properties (leading integer prefix),
so true/false are zero.

Stock heroes consequently take normal projectile and melee damage; their
large finite health and regeneration make ordinary weapons ineffective.
The melee strike's block test (`block` in `rust/sim/src/units/f3_sensors.rs`)
supports an explicitly enabled melee block with no facing or swing-state
gate. Generic projectile reflection and the block pose/sounds
are not implemented; custom CanDeflect=1 classes therefore have only melee
blocking support. No stock class in the selected profile needs that missing
projectile behavior.

## Content extraction

`playable_units(side)` now includes mission hero classes and all faction
fallback hero variants. The player menu continues to use ordinary mission
rosters. `extract_side` includes the saber hilt, core/glow textures, hit and
deflect effects, plus hero body rigs. It writes model bounds and AISizeType
for navigation. `SwingTime` records retain their order, capped at three;
missing/negative hit times default to half duration. The stock malformed
Imperial numeric property `7.5.0` reads as 7.5 through numeric-prefix parsing.

Side-only refresh (preserves map and common outputs):

```sh
PYTHONPATH=tools python3 - <<'PY'
from extract import extract_side, playable_units, shared_archives
shared = shared_archives()
for side in ('rep', 'cis', 'all', 'imp'):
    extract_side(side, playable_units(side), shared)
PY
```

All retail-derived output remains under ignored `public/sides`. No binaries
or retail tables are tracked.

## Capes

Dooku and Vader wear the only `GeometryAddon` models in the original game's
sides. The cape is a skinned model hung on the body's `AddonAttachJoint`
(`bone_ribcage`). It has two clips of its own and no cloth simulation: it
plays `runforward` in step with the body while the body runs forward and
`idle` the rest of the time, blending over half a second. Preparation writes
it to `sides/<side>/addons`. It does not change body collision, AI or the
content fingerprint. Existing 2004 libraries get the capes and rider poses
in the menus through `prepare.py --additions`. Until the files arrive the
heroes appear without capes and the seats keep their previous poses.

## Remaining presentation limits

- The blade core blend is additive as an approximation of the original
  game's core blend mode. Glow reaches a fixed 0.16 m to each side
  rather than flickering from 0.12 to 0.2 every frame. Gameplay never consumes cosmetic random draws.
- Swing/hit sounds and defense poses still require audio/animation wiring.
  Swing events already include the authored sound name for that integration.
- The melee broadphase approximates the native object's axis-aligned bounds
  using the port target's bounding sphere against the query box. The exact
  per-object ray and ten-candidate cap remain in place.

## Verification

`cargo test --locked --workspace` covers finite regeneration and irreversible death,
strict swing timing, multiple victims, range and candidate caps, seeded
controller input through real `IntentControls` and `PlayerCombat` for repeated
swings, effective defense, blade geometry, and all five extracted stock
classes when local assets exist. `tests/test_ai_heroes_export.py` uses synthetic
properties to cover ordered swings and the defense compatibility parser.

