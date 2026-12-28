//! File-backed delivery to the ordinary multiplayer receiver.
use super::{receiver::Receiver, replay::Replay};
use bfe_sim::wire::revisions::{self, Plan, Supports, Table};
use bfe_storage::replay::{
    stream::{Setup, COSMETIC, ENTITIES, GAMEPLAY},
    Records, Tape,
};

/// What a recording may name. It never holds a player's own soldier corrections, so one made before their
/// revision changed still opens.
fn supports() -> Supports {
    let mut supports = Supports::of(revisions::SUPPORTS);
    if let Some(soldier) = supports.kinds.iter_mut().find(|s| s.kind == revisions::SOLDIER) {
        soldier.min = 1;
    }
    supports
}

pub struct Player {
    rows: Records,
    setup: Setup,
    plan: Option<Plan>,
    cursor: f64,
    pub(crate) seeking: bool,
    last_ms: Option<f64>,
}
impl Player {
    pub fn new(tape: Tape, setup: Setup, tick: u32) -> Result<Self, String> {
        let n = tape
            .segments
            .iter()
            .rposition(|s| s.key && s.tick <= tick)
            .ok_or("Recording contains no complete snapshot.")?;
        let mut rows = Records::new(tape);
        rows.restart(n);
        let plan = setup
            .table
            .as_ref()
            .map(|s| {
                let table = Table::read(s).map_err(str::to_string)?;
                revisions::plan(&table, &supports()).map_err(|e| e.text())
            })
            .transpose()?;
        Ok(Self {
            rows,
            setup,
            plan,
            cursor: f64::from(tick),
            seeking: false,
            last_ms: None,
        })
    }
    pub(crate) fn seek(&mut self, tick: u32) {
        let Some(index) = self
            .rows
            .tape
            .segments
            .iter()
            .rposition(|s| s.key && s.tick <= tick)
        else {
            return;
        };
        self.rows.restart(index);
        self.cursor = f64::from(tick);
        self.last_ms = None;
        self.seeking = true;
    }
    pub fn configure(
        &self,
        receiver: &mut Receiver,
        replay: &Replay,
        bounds: bfe_sim::wire::PositionBounds,
    ) -> Result<(), String> {
        receiver.registry = false;
        receiver.welcomed = false;
        // A recording's deployed ids are its server's: they are used only
        // when its registry names this client's deployed paths.
        receiver.deployed_local = false;
        if let Some(plan) = &self.plan {
            receiver
                .network
                .borrow_mut()
                .check_records(Box::new(revisions::Checks::new(
                    plan.clone(),
                    replay.swbf2_classes.clone(),
                )));
            receiver.swbf2_plan = Some(plan.clone());
        }
        if let Some(space) = &replay.space {
            let meta = space.meta.clone();
            receiver.space = Some(crate::local::space::History::new(meta.counts));
            receiver.space_online = Some(Box::new(super::space_receiver::OnlineSpace::new(
                meta, bounds,
            )));
        }
        if self.setup.registry["type"] != "entity-registry" {
            return Err("Recording has no battle registry.".into());
        }
        let registry = serde_json::to_vec(&self.setup.registry).map_err(|e| e.to_string())?;
        receiver.message(true, &registry, 0.);
        if let Some(error) = receiver.error() {
            return Err(error);
        }
        if !receiver.registry {
            return Err("The recording's entity registry could not be read.".into());
        }
        receiver.welcomed = true;
        receiver.spectator = true;
        receiver.own.id = -1.;
        receiver.show_names = self.setup.show_names;
        Ok(())
    }
    pub fn poll(&mut self, receiver: &mut Receiver, now: f64) -> Result<usize, String> {
        if let Some(previous) = self.last_ms.replace(now) {
            self.cursor = (self.cursor + (now - previous).max(0.) * 0.06)
                .min(f64::from(self.rows.tape.duration));
        }
        let mut count = 0;
        while let Some((tick, _)) = self.rows.peek().map_err(|e| e.to_string())? {
            if f64::from(tick) > self.cursor {
                break;
            }
            let (_, kind, bytes) = self
                .rows
                .take()
                .map_err(|e| e.to_string())?
                .ok_or("Short replay frame.")?;
            match kind {
                ENTITIES
                    if bytes.starts_with(b"BNS1")
                        || bytes.len() == 21 && bytes.starts_with(b"BNO1") && bytes[20] == 0 =>
                {
                    receiver.message(false, bytes, now)
                }
                GAMEPLAY | COSMETIC => {
                    use bfe_presentation::network_layout::{net_kind as k, net_record as r};
                    let bounds = receiver.replay_bounds();
                    let mut emit = |meta: [f64; 4], payload: &[u8]| {
                        let mut row = [0.; r::STRIDE];
                        row[r::KIND] = f64::from(k::COMBAT);
                        [row[r::ID], row[r::GENERATION], row[r::TICK], row[r::SCHEMA]] = meta;
                        receiver.publications.push(&row, payload);
                    };
                    if kind == COSMETIC {
                        bfe_presentation::network::read::recorded_cosmetic(bytes, &bounds, emit)?;
                    } else {
                        let (head, payload) =
                            bytes.split_at_checked(14).ok_or("Invalid replay event.")?;
                        let at = |n: usize| {
                            f64::from(u32::from_le_bytes(head[n..n + 4].try_into().unwrap()))
                        };
                        emit(
                            [
                                at(0),
                                at(4),
                                at(8),
                                f64::from(u16::from_le_bytes([head[12], head[13]])),
                            ],
                            payload,
                        );
                    }
                }
                _ => return Err("Unsupported snapshot replay record.".into()),
            }
            if let Some(error) = receiver.error() {
                return Err(error);
            }
            count += 1;
        }
        Ok(count)
    }
    pub fn tick(&self) -> f64 {
        self.cursor.floor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_made_before_the_soldier_correction_changed_still_opens() {
        let mut table = Table::of(revisions::WRITES);
        let soldier = table.entries.iter_mut().find(|e| e.kind == revisions::SOLDIER).unwrap();
        assert!(soldier.revision > 1);
        soldier.revision = 1;
        assert!(revisions::plan(&table, &Supports::of(revisions::SUPPORTS)).is_err());
        assert!(revisions::plan(&table, &supports()).is_ok());
    }
}
