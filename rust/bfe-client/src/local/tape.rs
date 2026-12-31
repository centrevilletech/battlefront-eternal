//! Fixed-tick player commands as consumed by the local authority.
use super::thread::WorldMessage;
use crate::generated_input::{ClientCommand, ClientFlightCommand, ClientLook};
use bfe_sim::{
    space::{flight::SpacePilotInput, local::PilotControls},
    units::infantry::Controls,
};
use std::io::{self, Read, Write};

pub const CHECK: u8 = 6;
const VIEW: u8 = 7;
const STEP: u8 = 1;
const SPAWN: u8 = 2;
const RESPAWN: u8 = 3;
const FRIENDLY: u8 = 4;
const DECLINE: u8 = 5;
const SPECTATE: u8 = 8;
const ACCEPT: u8 = 9;
const CHANGE: u8 = 10;
const FAKE_CONSOLE: u8 = 11;
const WORDS: usize = ClientCommand::WORDS + ClientLook::WORDS + ClientFlightCommand::WORDS;

fn bad() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid Instant Action tape command.",
    )
}
fn put_text(out: &mut impl Write, s: &str) -> io::Result<()> {
    out.write_all(&u16::try_from(s.len()).map_err(|_| bad())?.to_le_bytes())?;
    out.write_all(s.as_bytes())
}
fn text(input: &mut &[u8]) -> io::Result<String> {
    let length = u16::from_le_bytes(read(input)?);
    let (s, tail) = input.split_at_checked(length as usize).ok_or_else(bad)?;
    *input = tail;
    std::str::from_utf8(s).map(str::to_owned).map_err(|_| bad())
}
fn read<const N: usize>(input: &mut &[u8]) -> io::Result<[u8; N]> {
    let mut buf = [0; N];
    input.read_exact(&mut buf)?;
    Ok(buf)
}
fn scalar(input: &mut &[u8]) -> io::Result<f64> {
    Ok(f64::from_le_bytes(read(input)?))
}
fn flags(values: &[bool]) -> u8 {
    values
        .iter()
        .enumerate()
        .fold(0, |bits, (i, &set)| bits | (u8::from(set) << i))
}
fn bit(bits: u8, shift: u8) -> bool {
    bits & (1 << shift) != 0
}

pub fn encode(message: &WorldMessage, out: &mut impl Write) -> io::Result<Option<u8>> {
    Ok(Some(match message {
        WorldMessage::Step {
            infantry,
            pilot,
            command,
            look,
            flight,
            view_tick,
            fire_aim,
            flight_mode,
        } => {
            let mut words = [0.; WORDS];
            let (cmd, rest) = words.split_at_mut(ClientCommand::WORDS);
            let (turn, fly) = rest.split_at_mut(ClientLook::WORDS);
            let mut heap = Vec::new();
            command.put(cmd, &mut heap);
            look.put(turn, &mut heap);
            flight.put(fly, &mut heap);
            for word in words {
                out.write_all(&word.to_le_bytes())?;
            }
            out.write_all(&view_tick.to_le_bytes())?;
            out.write_all(&[flags(&[
                *flight_mode,
                fire_aim.is_some(),
                infantry.is_some(),
                pilot.is_some(),
            ])])?;
            if let Some(aim) = fire_aim {
                for v in aim {
                    out.write_all(&v.to_le_bytes())?;
                }
            }
            if let Some(c) = infantry {
                out.write_all(&[
                    flags(&[
                        c.sprint,
                        c.roll,
                        c.block,
                        c.block_pressed,
                        c.hold_to_block,
                        c.offhand_pressed,
                        c.lock_pressed,
                        c.lock_held,
                    ]),
                    c.melee_held,
                    c.melee_pressed,
                ])?;
            }
            if let Some(p) = pilot {
                let f = p.flight;
                out.write_all(&[
                    flags(&[
                        p.use_pressed,
                        f.roll_lock,
                        f.boost,
                        f.takeoff_or_land,
                        f.eject_held,
                        f.fire_primary,
                        f.fire_secondary,
                        f.lock_target,
                    ]),
                    p.cycle_weapon as u8,
                    p.terminal_cycle as u8,
                    f.trick_roll as u8,
                    f.trick_flip as u8,
                    flags(&[
                        f.weapon_index.is_some(),
                        f.aim.is_some(),
                        f.spread_scale.is_some(),
                    ]),
                ])?;
                for v in [
                    p.turret_look[0],
                    p.turret_look[1],
                    p.turret_turn,
                    p.mouse[0],
                    p.mouse[1],
                    f.throttle,
                    f.stick_x,
                    f.stick_y,
                    f.roll,
                ] {
                    out.write_all(&v.to_le_bytes())?;
                }
                if let Some(v) = f.weapon_index {
                    out.write_all(&[v])?;
                }
                if let Some(aim) = f.aim {
                    for v in aim {
                        out.write_all(&v.to_le_bytes())?;
                    }
                }
                if let Some(v) = f.spread_scale {
                    out.write_all(&v.to_le_bytes())?;
                }
            }
            STEP
        }
        WorldMessage::Spawn {
            team,
            class_name,
            post_name,
        } => {
            out.write_all(&[*team])?;
            put_text(out, class_name)?;
            put_text(out, post_name)?;
            SPAWN
        }
        WorldMessage::Respawn => RESPAWN,
        WorldMessage::Spectate => SPECTATE,
        WorldMessage::FakeConsole(request) => {
            let bits = flags(&[request.health, request.ammo, request.energy, request.cool]);
            if bits == 0 {
                return Err(bad());
            }
            for word in request.life {
                out.write_all(&word.to_le_bytes())?;
            }
            out.write_all(&[bits])?;
            FAKE_CONSOLE
        }
        WorldMessage::FriendlyFire(on) => {
            out.write_all(&[u8::from(*on)])?;
            FRIENDLY
        }
        WorldMessage::DeclineHero(place) => {
            out.write_all(&u32::try_from(*place).map_err(|_| bad())?.to_le_bytes())?;
            DECLINE
        }
        WorldMessage::AcceptHero(place) => {
            out.write_all(&u32::try_from(*place).map_err(|_| bad())?.to_le_bytes())?;
            ACCEPT
        }
        WorldMessage::ChangeUnit { team, class_name } => {
            out.write_all(&[*team])?;
            put_text(out, class_name)?;
            CHANGE
        }
        WorldMessage::Pause(_) | WorldMessage::Suspend(_) | WorldMessage::Shutdown => {
            return Ok(None)
        }
    }))
}

pub fn decode(kind: u8, mut input: &[u8]) -> io::Result<WorldMessage> {
    let source = &mut input;
    let result = match kind {
        STEP => {
            let mut words = [0.; WORDS];
            for v in &mut words {
                *v = scalar(source)?;
            }
            let (cmd, rest) = words.split_at(ClientCommand::WORDS);
            let (look, flight) = rest.split_at(ClientLook::WORDS);
            let view_tick = scalar(source)?;
            let [mode] = read(source)?;
            let fire_aim = if bit(mode, 1) {
                Some([scalar(source)?, scalar(source)?])
            } else {
                None
            };
            let infantry = if bit(mode, 2) {
                let [v, melee_held, melee_pressed] = read(source)?;
                Some(Controls {
                    sprint: bit(v, 0),
                    roll: bit(v, 1),
                    block: bit(v, 2),
                    block_pressed: bit(v, 3),
                    hold_to_block: bit(v, 4),
                    offhand_pressed: bit(v, 5),
                    lock_pressed: bit(v, 6),
                    lock_held: bit(v, 7),
                    melee_held,
                    melee_pressed,
                })
            } else {
                None
            };
            let pilot = if bit(mode, 3) {
                let [v, cycle, terminal, roll, flip, optional] = read(source)?;
                let turret_look = [scalar(source)?, scalar(source)?];
                let turret_turn = scalar(source)?;
                let mouse = [scalar(source)?, scalar(source)?];
                let f = SpacePilotInput {
                    throttle: scalar(source)?,
                    stick_x: scalar(source)?,
                    stick_y: scalar(source)?,
                    roll: scalar(source)?,
                    roll_lock: bit(v, 1),
                    boost: bit(v, 2),
                    takeoff_or_land: bit(v, 3),
                    eject_held: bit(v, 4),
                    fire_primary: bit(v, 5),
                    fire_secondary: bit(v, 6),
                    lock_target: bit(v, 7),
                    trick_roll: roll as i8,
                    trick_flip: flip as i8,
                    weapon_index: if bit(optional, 0) {
                        Some(read::<1>(source)?[0])
                    } else {
                        None
                    },
                    aim: if bit(optional, 1) {
                        Some([scalar(source)?, scalar(source)?, scalar(source)?])
                    } else {
                        None
                    },
                    spread_scale: if bit(optional, 2) {
                        Some(scalar(source)?)
                    } else {
                        None
                    },
                };
                Some(PilotControls {
                    use_pressed: bit(v, 0),
                    cycle_weapon: cycle as i8,
                    terminal_cycle: terminal as i8,
                    turret_look,
                    turret_turn,
                    mouse,
                    flight: f,
                    used: false,
                })
            } else {
                None
            };
            WorldMessage::Step {
                command: ClientCommand::take(cmd, &[]),
                look: ClientLook::take(look, &[]),
                flight: ClientFlightCommand::take(flight, &[]),
                view_tick,
                fire_aim,
                flight_mode: bit(mode, 0),
                infantry,
                pilot,
            }
        }
        SPAWN => WorldMessage::Spawn {
            team: read::<1>(source)?[0],
            class_name: text(source)?,
            post_name: text(source)?,
        },
        RESPAWN => WorldMessage::Respawn,
        SPECTATE => WorldMessage::Spectate,
        FAKE_CONSOLE => {
            let life = [u32::from_le_bytes(read(source)?), u32::from_le_bytes(read(source)?)];
            let [bits] = read(source)?;
            if !(1..=15).contains(&bits) {
                return Err(bad());
            }
            WorldMessage::FakeConsole(bfe_sim::units::infantry::fake_console::Request {
                life,
                health: bit(bits, 0),
                ammo: bit(bits, 1),
                energy: bit(bits, 2),
                cool: bit(bits, 3),
            })
        }
        FRIENDLY => WorldMessage::FriendlyFire(read::<1>(source)?[0] != 0),
        DECLINE => WorldMessage::DeclineHero(u32::from_le_bytes(read(source)?) as usize),
        ACCEPT => WorldMessage::AcceptHero(u32::from_le_bytes(read(source)?) as usize),
        CHANGE => WorldMessage::ChangeUnit {
            team: read::<1>(source)?[0],
            class_name: text(source)?,
        },
        _ => return Err(bad()),
    };
    if !input.is_empty() {
        return Err(bad());
    }
    Ok(result)
}

use super::thread::PublicationSlot;
use bfe_storage::replay::{Recorder, Records, INTERVAL};

pub enum Track {
    Record(Recorder),
    Play(Records),
}
impl Track {
    pub fn record(&mut self, tick: u32, message: &WorldMessage) -> Result<(), String> {
        let Self::Record(writer) = self else {
            return Ok(());
        };
        let mut buffer = [0; 4096];
        let mut rest = &mut buffer[..];
        let kind = encode(message, &mut rest).map_err(|e| e.to_string())?;
        let used = 4096 - rest.len();
        if let Some(kind) = kind {
            writer
                .record(tick, kind, &buffer[..used])
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn next(&mut self, tick: u32) -> Result<Option<WorldMessage>, String> {
        let Self::Play(rows) = self else {
            return Ok(None);
        };
        let Some((at, kind)) = rows.peek().map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        if at > tick || kind == CHECK {
            return Ok(None);
        }
        if at != tick {
            return Err(format!("Unexpected replay command at tick {at}."));
        }
        let (_, _, bytes) = rows
            .take()
            .map_err(|e| e.to_string())?
            .ok_or("Missing replay command.")?;
        decode(kind, bytes).map(Some).map_err(|e| e.to_string())
    }

    pub fn checkpoint(&mut self, tick: u32, slot: &PublicationSlot) -> Result<(), String> {
        if tick % INTERVAL != 0 {
            return Ok(());
        }
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(&slot.bytes);
        for word in &slot.block.words {
            hash.update(word.to_le_bytes());
        }
        let digest = hash.finalize();
        match self {
            Self::Record(writer) => writer
                .segment(tick, true)
                .and_then(|()| writer.record(tick, CHECK, &digest))
                .map_err(|e| e.to_string()),
            Self::Play(rows) => {
                let record = rows.take().map_err(|e| e.to_string())?;
                if record == Some((tick, CHECK, digest.as_ref())) {
                    while rows.peek().map_err(|e| e.to_string())? == Some((tick, VIEW)) {
                        rows.take().map_err(|e| e.to_string())?;
                    }
                    Ok(())
                } else {
                    Err(format!(
                        "Replay differs from the recorded battle at tick {tick}."
                    ))
                }
            }
        }
    }

    pub fn finished(&self, tick: u32) -> bool {
        matches!(self, Self::Play(rows) if tick >= rows.tape.duration)
    }
}

/// Store the full public image beside the input checkpoint. The SHA is still
/// computed from the original player's complete, unmodified publication.
pub fn write_image(writer: &mut Recorder, tick: u32, parts: &[Vec<u8>]) -> Result<(), String> {
    bfe_storage::replay::stream::write_snapshot(writer, tick, VIEW, parts, true)
        .map_err(|e| e.to_string())
}

/// Read only the selected compressed segment. Older input tapes can still
/// reconstruct this position from admission when they have no camera image.
pub fn read_image(tape: bfe_storage::replay::Tape, tick: u32) -> Result<Vec<Vec<u8>>, String> {
    let mut parts = Vec::new();
    let Some(index) = tape.segments.iter().position(|s| s.key && s.tick == tick) else {
        return Ok(parts);
    };
    let mut rows = Records::new(tape);
    rows.restart(index);
    while let Some((at, kind)) = rows.peek().map_err(|e| e.to_string())? {
        if at != tick {
            break;
        }
        let (_, _, bytes) = rows
            .take()
            .map_err(|e| e.to_string())?
            .ok_or("Short camera keyframe.")?;
        if kind == VIEW {
            parts.push(bytes.to_vec());
        }
    }
    Ok(parts)
}
