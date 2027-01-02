# Parity harness

Battlefront Eternal aims to play by the original games' own numbers. The parity
harness turns that aim into a measurement: it reads every number the running
simulation uses and sets it beside the value the player's own game data states.
Its results are published as [parity.md](parity.md).

## What it measures

`rust/bfe-parity` sets battles up headless from a prepared content folder (the
files the client prepares from the player's own copy of the game), with no bots,
gives every soldier class the battle loads one body, and steps nothing. It then
reads the live world through `bfe_sim::parity`, a read-only module of the
simulation, for:

- weapons: fire rate, salvos, spread, clip and reload, heat, lock, zoom, throw;
- rounds: speed, life, gravity, direct damage, falloff and the damage scales per
  target type;
- blasts: damage, inner and outer radius, the damage scales;
- 2005 sabers: each blade edge's length and width as strikes use them, the damage
  scales, and the thrown blade's energy, flight, return, spin and damage;
- unit classes: health, run, strafe and turn speed, acceleration, jet pack;
- 2005 soldier movement: every `ControlSpeed` row, sprint, energy, jump and roll;
- vehicles and Space craft, including hull health, speeds, acceleration and turn rates;
- placed turret health and aim limits, including separate view and barrel limits on ground maps;
- command posts: capture and neutralize time and bleed value;
- mode rules: reinforcements and the bleed table.

Every number is read at the point of use: the definition's field after the
reading rule its consuming code applies. A field the data leaves out shows the
default that code falls back to, and an authored zero that the code reads as
"unset" shows the number that replaces it. Each row names that rule, so a
difference can be traced to the line that makes it.

## Verdicts

- **equal**: the data states a value and the simulation uses it, within one part
  in ten thousand. Two times (a reload, a shot delay) less than one 60 Hz step
  apart also count as equal, since the simulation cannot tell them apart, and so
  do a zoom of 0 and of 1 (both mean no magnification).
- **differs**: the data states a value and the simulation uses another.
- **not modelled**: the data states a gameplay value that the simulation reads
  nowhere. The simulation declares these itself (`UNREAD` rows in
  `rust/sim/src/parity.rs`).
- **no source**: the data states nothing, so the simulation uses its own
  default. Such a default still needs a source: the original game's behaviour,
  measured and described in plain words beside the constant (see "Sources for
  constants" below).

Within each class section, the last scalar of a name wins regardless of case.
A hull and its gunner have separate turn rates. Each weapon charge level has
its own salvo. Emitter damage runs from `Damage` at zero charge to `MaxDamage`
at full charge. A gun with zero kick strength never starts a kick timer.

The 2005 bolt comparison retains the class gravity in the data table. At about
180 to 200 metres, rifle and sniper impacts in the original game stayed on
the centre of the reticle. The expected vertical acceleration for a bolt is zero.

The 2005 mission rows compare the reinforcement count requested during script
setup with each team's tickets at battle start. Each mission has its own row,
including missions on the same map that set different counts.

## Behaviour

Some things data alone cannot give: how fast a soldier really runs once the
movement code has applied every factor, how far a roll carries, how long a
sprint's energy lasts. `rust/bfe-client/tests/client_suite/swbf2_parity_behaviour.rs` sets
up a 2005 battle headless, spawns a Republic clone rifleman and drives him with
the same commands a player's keys send: run, back off, strafe, crouch, sprint,
jump standing, running and sprinting, roll forward and sideways, and run the
energy bar out. It first finds the clearest heading from its post so walls stay
out of the measurements. Each measurement is set beside the same thing measured
in the original game from 60 fps captures of play with keyboard and mouse
(ground speeds and distances from the player's marker on the in-game map,
calibrated against fixed command posts; times from frame counts; energy from the
width of the energy bar), and a row is equal when ours falls within that
measurement's uncertainty. The original's numbers and how each was read are in
`rust/bfe-parity/src/behaviour.rs`.

## Running it

On a machine with prepared game files (never in public CI, which has none):

```sh
BFE_CONTENT_DIR=/path/to/prepared/2004 BFE_SWBF2_CONTENT=/path/to/prepared/swbf2/.content build/parity.sh
```

It runs the behaviour test on the maps the original was measured on, then the
harness over every 2004 map (once per era it has) and every offered 2005
mission, and writes `docs/parity.md`. A whole run takes a few minutes. The
harness alone is `cargo run --release -p bfe-parity`, with the same two
variables or `--swbf1` and `--swbf2`; `--maps nab2:rep,...` and
`--missions tat2:gcw:eli,...` narrow it, `--unmatched` names live classes the
data has no record of, `--from parity.json --page ../docs/parity.md` renders a
page from a table written before, and `--constants .` prints the constant
inventory below. The JSON table holds every row and stays on the machine that
made it; the page holds the totals, the differences and the behaviour rows.

The harness changes no battle: the simulation module only reads, and the
harness sets up battles of its own.

## Keeping the page current

The page ends with the digest of the harness that wrote it (the text of
`rust/sim/src/parity.rs` and of the harness's join, data readers, page and
behaviour reference in `rust/bfe-parity/src/`). The test
`rust/bfe-parity/tests/page.rs` runs in CI without game data and fails when the
harness has changed since the page was generated, so a change to what is
measured cannot land with a page that no longer describes it. The release
machine, which has the game files, regenerates the page as part of each release
and commits it with the release; a change to the simulation itself (a fix that
makes a difference disappear) shows on the page at the next release.

The harness's own tests (`cargo test -p bfe-parity`) run in CI on invented
records: the join, the verdicts, the readers of both games' data layouts and the
page.

## Sources for constants

Every gameplay number in the simulation either comes from loaded game data or
carries a doc comment that names where it came from, in a line that starts with
`Source:`:

- `Source: data KEY` when it stands in for a game data field the content may
  leave out (the default the game uses when a class names none), with what the
  original game does in plain words;
- `Source: measured` with the measured behaviour in plain words (what was done
  in the original game and what was read, for example "a forward roll ends 0.8 s
  after the press, counted on a 60 fps capture");
- `Source: rule` for a number that is part of the engine's own machinery, not of
  the game's behaviour (a tick length, a buffer size, a tolerance).

A number that has no source yet is named `PROVISIONAL_...` until it has one.
`rust/sim/src/movement/soldier/swbf2/classes.rs` is written this way.

`cargo run -p bfe-parity -- --constants .` (from `rust/`) counts, per crate,
per module of the simulation and per file, the decimal numbers written in the
source: named constants with a `Source:` line, with another comment, with none,
or named `PROVISIONAL_`; defaults a game data read falls back to; and numbers
written inline, with or without a comment. It reads the source as text, so it
directs the work of citing sources rather than proving anything.
