//! His own datagrams and the shared displays on their way to him, as his client receives them: the server writes each
//! publication's own datagram (his correction and his combo record, kind 38) against the newest tick it knows he
//! acknowledged, the codec sends the record only when it differs from that baseline's, the display leaves beside it,
//! and his session takes each part as the channel brings it (late, out of order, or not at all) and rebuilds the
//! record of each own datagram it takes as the newest from that datagram and its baseline. The record his prediction
//! gets is that rebuilt one, never the server's own value.
use crate::combat::combo::ComboState;
use crate::gen::{WireField, WireOwn, WireSnapshot};
use crate::wire::{buffered::Encoder, codec::own_datagram, own_melee::{OwnMelee, SCHEMA}, PositionBounds};
use bfe_presentation::network_layout::net_header as h;

/// Battle ticks on the wire are the table's plus this, so the table's tick 0 is a tick like any other (a baseline of
/// zero is none).
const WIRE: usize = 1000;
/// His soldier's slot and the record's id.
const SLOT: f64 = 0.;
const ID: f64 = 100_000.;

/// When a publication's own datagram and its display reach him (none: lost).
pub(super) type Arrivals<'a> = &'a dyn Fn(usize) -> (Option<usize>, Option<usize>);
/// The server's correction bytes and combo at a tick.
pub(super) type Sent<'a> = &'a dyn Fn(usize) -> (Vec<u8>, ComboState);

pub(super) struct RecordWay {
    session: bfe_presentation::network::Session,
    encoder: Encoder,
    publish: usize,
    /// The newest tick he had acknowledged by the end of each tick, as the server learns it a delay later.
    acks: Vec<Option<usize>>,
    /// Each publication's baseline once chosen (both its parts are encoded against it).
    baselines: Vec<Option<Option<usize>>>,
    /// The record his session rebuilt from each own datagram it took as the newest, by tick.
    records: Vec<Option<OwnMelee>>,
    newest: Option<usize>,
    /// What went wrong on the way: a part his session refused, a record it rebuilt otherwise than the server wrote it.
    pub(super) faults: Vec<String>,
}

impl RecordWay {
    pub(super) fn new(run: usize, publish: usize) -> Self {
        let mut session = bfe_presentation::network::Session::new();
        session.reserve_receive();
        session.admit_swbf2();
        Self {
            session, encoder: Encoder::new(8), publish, acks: vec![None; run], baselines: vec![None; run], records: vec![None; run],
            newest: None, faults: Vec::new(),
        }
    }

    /// The record his session rebuilt from the own datagram of tick `a`, when it took that datagram as the newest.
    pub(super) fn record(&self, a: usize) -> Option<OwnMelee> {
        self.records.get(a).copied().flatten()
    }

    /// Delivers every part that reaches him on tick `to`: by publication, its display then its own datagram.
    /// `arrivals` gives when publication `p`'s own datagram and display arrive (none: lost); `delay` is how long his
    /// acknowledgements take back to the server; `server` gives the server's correction bytes and combo at a tick.
    pub(super) fn deliver(&mut self, to: usize, delay: usize, arrivals: Arrivals<'_>, server: Sent<'_>) {
        for p in (0..=to).step_by(self.publish) {
            let (own, shown) = arrivals(p);
            if shown == Some(to) {
                let base = self.baseline(p, delay);
                let snapshot = |tick: usize| WireSnapshot { tick: (tick + WIRE) as f64, epoch: 1., slots: vec![], world: vec![] };
                let parts = self.encoder.encode(&snapshot(p), base.map(snapshot).as_ref(), self.publish as f64, PositionBounds::LEGACY.width()).unwrap().to_vec();
                for part in parts {
                    if let Err(e) = self.session.receive_with_bounds(&part, &PositionBounds::LEGACY) {
                        self.faults.push(format!("display of {p}: {e}"));
                    }
                }
            }
            if own == Some(to) {
                let base = self.baseline(p, delay);
                let field = |tick: usize, combo: &ComboState| {
                    let mut payload = Vec::new();
                    OwnMelee::of(combo, tick as f64).unwrap().encode_into(&mut payload);
                    WireField { id: ID, schema: SCHEMA, generation: 1., payload }
                };
                let (bytes, combo) = server(p);
                let based = base.map(server);
                let datagram = own_datagram(&WireOwn {
                    epoch: 1., tick: (p + WIRE) as f64, interval: self.publish as f64, baseline_tick: base.map_or(0., |b| (b + WIRE) as f64),
                    ack_input: (p + WIRE) as f64, own_parts: 1.,
                    correction: Some(WireField { id: SLOT, generation: 1., schema: 11., payload: bytes }),
                    baseline_payload: based.as_ref().map(|(bytes, _)| bytes.clone()),
                    summaries: Some(vec![field(p, &combo)]),
                    baseline_summaries: base.zip(based.as_ref()).map(|(b, (_, combo))| vec![field(b, combo)]),
                    ..Default::default()
                })
                .unwrap();
                if let Err(e) = self.session.receive_with_bounds(&datagram, &PositionBounds::LEGACY) {
                    self.faults.push(format!("own datagram of {p}: {e}"));
                }
                if self.newest.is_none_or(|n| p > n) {
                    self.newest = Some(p);
                    let rebuilt = self.session.own_field(SCHEMA as u16, ID as u32).and_then(|(_, bytes)| OwnMelee::decode(bytes));
                    if rebuilt != OwnMelee::of(&combo, p as f64) {
                        self.faults.push(format!("own datagram of {p} (on {base:?}): rebuilt {rebuilt:?}"));
                    }
                    self.records[p] = rebuilt;
                }
            }
        }
        let ack = self.session.header[h::ACK_TICK];
        self.acks[to] = (ack >= WIRE as f64).then(|| ack as usize - WIRE).or(to.checked_sub(1).and_then(|t| self.acks[t]));
    }

    /// The baseline publication `p` is encoded against: the newest tick the server knew he had acknowledged when it
    /// sent it, `delay` ticks after he did.
    fn baseline(&mut self, p: usize, delay: usize) -> Option<usize> {
        *self.baselines[p].get_or_insert_with(|| p.checked_sub(delay).and_then(|t| self.acks[t]))
    }
}
