# Authoritative Network Replay Contract

Deterministic simulation replay requires the authoritative server and client
reconciliation loop to process player inputs in a reproducible order, apply
snapshots at a well-defined tick boundary, and isolate non-deterministic
presentation work from authoritative state.

---

## 1. Input Ordering & Tick Assignment

1. **Authoritative Tick Clock**
   - The server advances an integer `simTick` at a fixed timestep (`SIM_DT = 1/60s`).
   - Every client input command (`ClientInputPacket`) carries:
     - `clientTick`: the client's local prediction tick when the input was sampled.
     - `ackSnapshotTick`: the last authoritative snapshot tick the client had received.
     - `seq`: monotonically increasing per-client input sequence number.
     - Quantized control state: `moveX`, `moveZ`, `aimYaw`, `aimPitch`, `buttons` bitmask (`JUMP`, `CROUCH`, `PRONE`, `SPRINT`, `FIRE`, `SECONDARY`, `RELOAD`, `USE`, `SWITCH_WEAPON`, `ENTER_VEHICLE`, `SPOT`), `selectedWeaponSlot`, `requestedSpawnPointId`, `requestedClassIndex`.

2. **Server Input Scheduling**
   - Incoming client inputs are queued per slot (`0 .. maxPlayers - 1`) in `rust/sim` (`world::owner`).
   - At the start of authoritative `simTick`, for each active human slot:
     - If an input packet scheduled for `simTick` is available, consume it and record its `seq` as `lastProcessedInputSeq[slot]`.
     - If multiple packets arrived late, consume in ascending `seq` order up to the current tick window; discard packets older than `lastProcessedInputSeq[slot]`.
     - If no new packet arrived for `simTick` (jitter/drop up to `MAX_INPUT_HOLD_TICKS = 3`), repeat the last movement/orientation command with edge-triggered action bits (`FIRE_PRESSED`, `RELOAD`, `USE`, `ENTER_VEHICLE`, `JUMP_PRESSED`) cleared.
   - **Canonical Processing Order**: Player slots are stepped in ascending `slotIndex` order (`0 .. maxPlayers - 1`) before AI agents (`0 .. aiCount - 1`), vehicles (`0 .. vehicleCount - 1`), projectiles (`0 .. projectileCount - 1`), and command posts (`0 .. cpCount - 1`).

---

## 2. Authoritative Snapshot Schema (`WorldSnapshot`)

Every authoritative snapshot emitted at `simTick` contains:

- `simTick`: `u32` authoritative simulation tick.
- `baselineTick`: `u32` reference tick (`0` for full snapshot, `> 0` for delta snapshot).
- `stateHash`: `u32` FNV-1a deterministic state checksum over quantized authoritative fields.
- `matchState`:
  - `phase`: `u8` (`WARMUP`, `ACTIVE`, `VICTORY`, `DEFEAT`)
  - `tickets`: `[u16, u16]`
  - `bleedTimer`: `u16` (millisecond/centisecond quantized)
- `commandPosts[]` (ordered by `cpId`):
  - `ownerTeam`: `i8`
  - `controlProgress`: `i16` (quantized `[-1000, 1000]`)
  - `capturingTeam`: `i8`
- `players[]` (ordered by `slotIndex`):
  - `slotIndex`: `u8`, `team`: `u8`, `classIndex`: `u8`, `alive`: `bool`
  - `lastProcessedInputSeq`: `u32`
  - `pos`: `[i32, i32, i32]` (millimeter quantized `round(v * 1000)`)
  - `vel`: `[i16, i16, i16]` (cm/s quantized `round(v * 100)`)
  - `yaw`: `i16`, `pitch`: `i16` (0.001 rad quantized)
  - `stance`: `u8`, `jetpackFuel`: `u16`
  - `hp`: `u16`, `shield`: `u16`
  - `vehicleId`: `i16`, `seatIndex`: `i8`
  - `weaponSlot`: `u8`, `ammoInClip`: `u16`, `ammoReserve`: `u16`, `heat`: `u16`, `reloadingTimer`: `u16`
- `vehicles[]` (ordered by `vehicleId`):
  - `vehicleId`: `u16`, `alive`: `bool`, `hp`: `u16`, `respawnTimer`: `u16`
  - `pos`: `[i32, i32, i32]`, `quat`: `[i16, i16, i16, i16]`, `vel`: `[i16, i16, i16]`
  - `aimYaw`: `i16`, `aimPitch`: `i16`
  - `occupants`: `[i8; MAX_SEATS]`
- `projectiles[]` (active authoritative ordnance, ordered by `netId`):
  - `netId`: `u32`, `typeId`: `u8`, `ownerSlot`: `i16`, `team`: `u8`
  - `pos`: `[i32, i32, i32]`, `vel`: `[i16, i16, i16]`, `ttl`: `u16`
- `events[]` (reliable combat/gameplay events emitted since `baselineTick`):
  - `HIT`, `KILL`, `EXPLOSION`, `VEHICLE_DESTROYED`, `CP_CAPTURED`, `SPAWN`, `PICKUP`

---

## 3. Client Prediction & Rollback Reconciliation

1. **Ring Buffer**:
   - Client maintains a circular buffer of the last `128` predicted ticks (`{ tick, inputSeq, input, predictedPlayerState }`) in `rust/sim` (`client` and `prediction`).

2. **Snapshot Application & Rollback**:
   - Upon receiving `WorldSnapshot` for `serverTick`:
     1. Apply authoritative remote entities (`commandPosts`, remote `players`, `vehicles`, `projectiles`, `matchState`).
     2. Look up local player's predicted state at `lastProcessedInputSeq`.
     3. Compare authoritative local player position/velocity/stance/state against the predicted record at `lastProcessedInputSeq`.
     4. If position error `> 0.01m` (`10mm`), velocity error `> 0.05m/s`, or discrete state (`stance`, `alive`, `vehicleId`, `weaponSlot`) differs:
        - Snap local player simulation state to authoritative state at `serverTick`.
        - Re-simulate all buffered local inputs with `seq > lastProcessedInputSeq` through the shared movement & weapon step function (`rust/sim`).
        - Accumulate visual smoothing offset (`visualErrorOffset`) so the camera/mesh interpolates smoothly over `50 to 100ms` without affecting simulation coordinates.

3. **When the connection goes silent** (`rust/bfe-client/src/online/input.rs`, both games):
   - The server releases a player's keys when it has received nothing from him for more than `500 ms`.
   - The client does the same for a soldier on foot. He stands still, on screen and in the commands sent, when nothing has arrived from the server for `33` ticks, or when its states show for half a second that his commands are being lost. He moves again with the first state that arrives, or the first that reports a new command.
   - Silence is timed from the last arrival, not from the estimated server tick. A stalled server gives up ticks, which leaves that estimate too high for a few seconds.
   - Vehicles, turrets, ships, remotes and local battles do not use this rule.
   - The two conditions are judged separately. A state that arrives alone does not hide the next silence, and a further gap does not restart the half second while no new command has been reported.
   - His triggers are released as well. The server refuses a press stamped more than `30` ticks ago and the whole hold with it, and stamps are held back during a silence. They stay up for three more commands after states return.
   - A trigger held through that counts as let go. Only a gun that fires, or a repair tool that works, for as long as it is held starts again by itself, with a new press and a new stamp. Single shot and charged guns, thrown weapons, packs, rockets, blades, shields, stealth fields and powers wait until the player lets go and presses again. The release itself fires a charged gun or throws a pack, as the server's own release does.
   - A press made while the triggers are up is sent when they go down, if it is still held or was let go of less than `20` commands before. Changing that weapon or leaving on-foot control cancels its waiting press. A fresh press works normally in the new seat or with the new weapon.
   - The tests play this on flat ground with a rifle, a single shot gun, a charged gun, a grenade and a 2005 pack, at one fixed delay, with silences of half a second, a second and a half and two seconds. In the two seconds after a silence the rifle's rounds as shown are those the server fired. A round shown in the first half second of a silence can still be one the server never receives.
   - An acknowledgement that waited more than `250 ms` at the other end is not used to measure the round trip. If the peer reports such waits three times over two seconds with no better one between them, they are used, less at most `40 ms`.
   - When no new measure comes in, the server keeps the one it made last (the handshake's at first), both for the ping limit and for how far back a shot may be judged. Missing measures neither end the time above the limit nor bring back a default.

---

## 4. Replay Log & Verification Harness

A deterministic network replay log (`NetworkReplayLog`) records:
- `seed`: `u32` PRNG seed
- `mapId`: `string`
- `tickRate`: `60`
- `inputsByTick`: array of `{ tick, slotIndex, seq, input }`
- `checkpoints`: periodic `{ tick, stateHash }`

**Invariant**: Running the authoritative world loop twice with the same `NetworkReplayLog`, or running a client reconciliation loop against the emitted snapshots, must produce identical `stateHash` values at every tick (`cargo test --locked -p sim`).
