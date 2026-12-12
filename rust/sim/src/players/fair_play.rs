//! Server-only state for a connection. Never copied into a snapshot or a replay.
//! The simulation gets entropy at admission. It never reads the OS clock or RNG.
use super::owner::{NetworkFacts, ONLINE_PLAYOUT_MAX_TICKS};
use crate::world::owner::World;
use sha2::{Digest, Sha256};
use three::Vector3;

fn direction(yaw: f64, pitch: f64) -> Vector3 {
    let (sy, cy) = v8math::sin_cos(yaw);
    let (sp, cp) = v8math::sin_cos(pitch);
    Vector3::new(sy * cp, sp, cy * cp)
}

/// One server-applied look, qualified by entity slot and generation.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    tick: f64,
    slot: u32,
    life: f64,
    forward: Vector3,
    near: Option<Vector3>,
}

impl Look {
    pub(crate) fn capture(
        w: &mut World,
        unit: crate::store::Ref<crate::gen::Unit>,
        tick: f64,
    ) -> Option<Self> {
        let u = w.sim.store.unit.get_mut(unit)?;
        if !u.alive || u.seat.is_some() {
            return None;
        }
        let near =
            crate::combat::combat::nearest_crosshair(u, crate::combat::module::defs_ref(&w.combat));
        Some(Self {
            tick,
            slot: unit.slot,
            life: u.generation,
            forward: direction(u.aim_yaw(), u.aim_pitch()),
            near,
        })
    }

    fn permits(&self, candidate: Vector3) -> bool {
        // About six degrees of prediction/quantization tolerance. In third
        // person allow the entire arc from the closest convergence to infinity,
        // without trusting a client-supplied target or reach.
        const MIN_DOT: f64 = 0.9945;
        let f = candidate.dot(&self.forward);
        if f >= MIN_DOT {
            return true;
        }
        let Some(near) = self.near else { return false };
        let n = candidate.dot(&near);
        if n >= MIN_DOT {
            return true;
        }
        let c = near.dot(&self.forward);
        // Interior maximum of dot(candidate, normalize(a*forward + b*near)),
        // a,b >= 0. Endpoints above also cover a degenerate camera ray.
        c > 0.
            && c < 1.
            && f >= n * c
            && n >= f * c
            && f * f + n * n - 2. * c * f * n >= MIN_DOT * MIN_DOT * (1. - c * c)
    }
}

/// Cumulative observations, never a ban decision. Counters saturate on long matches.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Decisions {
    pub accepted: u32,
    pub rejected: u32,
    pub future: u32,
    pub stale_life: u32,
    pub p50_ticks: u32,
    pub p99_ticks: u32,
    pub presses: u32,
    pub late: u32,
    pub views: u32,
    pub limited_views: u32,
    pub divergent_aim: u32,
    pub budget: f64,
    pub enforcing: bool,
}

pub(crate) struct Policy {
    secret: [u8; 32],
    looks: [Option<Look>; 32],
    requested: [u32; 50],
    // Minimum of the transport's fresh ACK samples in this and the previous two-second window.
    period: f64,
    best: Option<f64>,
    previous: Option<f64>,
    lead_at: f64,
    now: f64,
    pub(crate) counts: Decisions,
}

impl Policy {
    fn new(secret: [u8; 32], enforcing: bool) -> Self {
        Self {
            secret,
            looks: [None; 32],
            requested: [0; 50],
            period: 0.,
            best: None,
            previous: None,
            lead_at: 0.,
            now: 0.,
            counts: Decisions {
                enforcing,
                ..Default::default()
            },
        }
    }

    fn observe(&mut self, now: f64, rtt: Option<f64>) {
        if !now.is_finite() || now < self.now {
            return;
        }
        self.now = now;
        let period = v8math::floor(now / 2000.);
        if period > self.period {
            self.previous = if period == self.period + 1. {
                self.best
            } else {
                None
            };
            self.best = None;
            self.period = period;
        }
        if let Some(sample) = rtt.filter(|r| r.is_finite() && *r >= 0.) {
            self.best = Some(v8math::min(sample, self.best.unwrap_or(sample)));
        }
    }

    pub(crate) fn accepted_lead(&mut self, last: Option<f64>, lead: f64, now: f64) -> f64 {
        let elapsed = v8math::max(0., now - self.lead_at);
        self.lead_at = v8math::max(now, self.lead_at);
        v8math::max(v8math::min(lead, 6.), last.unwrap_or(0.) - elapsed * 0.006)
    }

    fn budget(&self, lead: Option<f64>) -> f64 {
        let rtt = match (self.best, self.previous) {
            (Some(a), Some(b)) => v8math::min(a, b),
            (Some(a), _) | (_, Some(a)) => a,
            _ => 100.,
        };
        let lead = v8math::max(
            0.,
            lead.unwrap_or(0.) - v8math::max(0., self.now - self.lead_at) * 0.006,
        );
        // 60 Hz, two ticks for delivery jitter and two for snapshot cadence.
        v8math::min(
            24.,
            ONLINE_PLAYOUT_MAX_TICKS + 4. + v8math::ceil(v8math::min(300., rtt) * 0.06 + lead),
        )
    }

    fn snapshot(&self) -> Decisions {
        let mut counts = self.counts;
        let mut sum = 0u32;
        let median = counts.views.div_ceil(2);
        let high = counts.views - counts.views / 100;
        for (ticks, n) in self.requested.iter().enumerate() {
            if sum < median {
                counts.p50_ticks = ticks as u32;
            }
            if sum < high {
                counts.p99_ticks = ticks as u32;
            }
            sum = sum.saturating_add(*n);
            if sum >= high {
                break;
            }
        }
        counts
    }

    fn check_view(&mut self, view: &mut Option<f64>, tick: f64) {
        let Some(at) = *view else { return };
        self.counts.views = self.counts.views.saturating_add(1);
        let oldest = v8math::max(0., tick - self.counts.budget);
        let valid = at.is_finite() && at >= 0. && at <= tick;
        // Bucket 49 includes invalid requests and anything older than history.
        let age = if valid {
            (v8math::ceil(tick - at) as usize).min(49)
        } else {
            49
        };
        self.requested[age] = self.requested[age].saturating_add(1);
        if !valid || at < oldest {
            self.counts.limited_views = self.counts.limited_views.saturating_add(1);
            if self.counts.enforcing {
                // An invalid edge must not fall back to a different, older held view.
                *view = Some(if valid { oldest } else { tick });
            }
        }
    }

    /// At most one press reaches each channel per authoritative tick. Indexing
    /// the private draw by this pair keeps refused attempts and skipped IDs
    /// from advancing the draws used by later actions.
    fn draw(&self, tick: f64, channel: usize) -> f64 {
        let digest = Sha256::new()
            .chain_update(b"BFE/dedicated/press/1")
            .chain_update(self.secret)
            .chain_update(tick.to_le_bytes())
            .chain_update([channel as u8])
            .finalize();
        let value = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
        f64::from(value.max(1))
    }

    pub(crate) fn resolve(&mut self, facts: &mut NetworkFacts, tick: f64, body: Option<Look>) {
        self.looks[tick as usize % 32] = body;
        self.counts.budget = self.budget(facts.lead);
        self.check_view(&mut facts.view, tick);
        for (channel, shot) in facts.shots.iter_mut().enumerate() {
            let Some(shot) = shot else { continue };
            self.counts.presses = self.counts.presses.saturating_add(1);
            if shot.late > 0. {
                self.counts.late = self.counts.late.saturating_add(1);
            }
            // Accept a delayed tap, but start the authored cooldown when it executes.
            shot.late = 0.;
            shot.draw = Some(self.draw(tick, channel));
            self.check_view(&mut shot.view_tick, tick);
            let (Some(body), Some(y), Some(p)) = (body, shot.aim_yaw, shot.aim_pitch) else {
                continue;
            };
            let prior = self.looks[shot.tick as usize % 32].filter(|look| {
                look.tick == shot.tick
                    && tick - look.tick <= self.counts.budget
                    && look.slot == body.slot
                    && look.life == body.life
            });
            let aim = direction(y, p);
            if v8math::abs(p) > std::f64::consts::FRAC_PI_2
                || !(body.permits(aim) || prior.is_some_and(|old| old.permits(aim)))
            {
                self.counts.divergent_aim = self.counts.divergent_aim.saturating_add(1);
                if self.counts.enforcing {
                    shot.aim_yaw = None;
                    shot.aim_pitch = None;
                }
            }
        }
    }
}

/// Bind only an admitted dedicated player. Local play retains its deterministic inputs.
pub fn admit(w: &mut World, handle: u32, key: [u8; 32], enforce: bool) -> bool {
    let Some(player) = w.input.players.pool.get_mut(handle as usize) else {
        return false;
    };
    if player.policy.is_some() {
        return false;
    }
    player.policy = Some(Box::new(Policy::new(key, enforce)));
    true
}

/// A validated path change starts a new timing window, keeping the private
/// draw key and evidence counters associated with the player.
pub fn reset_path(w: &mut World, handle: u32) {
    if let Some(p) = w.input.players.pool.get_mut(handle as usize) {
        if let Some(policy) = p.policy.as_mut() {
            policy.looks.fill(None);
            policy.best = None;
            policy.previous = None;
            p.input_lead_ticks = None;
        }
    }
}

/// The transport measurement comes from the authenticated connection, never an application pong.
pub fn sample(w: &mut World, handle: u32, now_ms: f64, rtt: Option<f64>) -> Option<Decisions> {
    let policy = w
        .input
        .players
        .pool
        .get_mut(handle as usize)?
        .policy
        .as_mut()?;
    policy.observe(now_ms, rtt);
    Some(policy.snapshot())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::players::owner::Shot;

    fn look(tick: f64, yaw: f64) -> Look {
        Look {
            tick,
            slot: 1,
            life: 1.,
            forward: direction(yaw, 0.),
            near: None,
        }
    }

    #[test]
    fn percentiles_count_requests_before_clamping() {
        let mut p = Policy::new([1; 32], true);
        for i in 0..100 {
            let mut view = Some(match i {
                0 => -1.,
                1 => 70.,
                _ => 95.,
            });
            p.check_view(&mut view, 100.);
        }
        let d = p.snapshot();
        assert_eq!((d.p50_ticks, d.p99_ticks), (5, 30));
    }

    #[test]
    fn historical_look_is_life_bound_and_third_person_is_an_arc() {
        let mut p = Policy::new([3; 32], true);
        let third = Look {
            near: Some(direction(0.5, 0.)),
            ..look(100., 0.)
        };
        assert!(third.permits(direction(0.25, 0.)));
        assert!(!third.permits(direction(0.25, 0.25)));
        assert!(!look(100., 0.).permits(direction(0.25, 0.)));
        p.resolve(&mut NetworkFacts::default(), 100., Some(third));
        for life in [1., 2.] {
            let mut facts = shot(77., 95., 1., 0.25);
            facts.shots[0].as_mut().unwrap().tick = 100.;
            p.resolve(
                &mut facts,
                101.,
                Some(Look {
                    life,
                    ..look(101., 2.)
                }),
            );
            assert_eq!(facts.shots[0].unwrap().aim_yaw.is_some(), life == 1.);
        }
    }

    fn shot(id: f64, view: f64, late: f64, yaw: f64) -> NetworkFacts {
        NetworkFacts {
            view: Some(view),
            shots: [
                Some(Shot {
                    id,
                    aim_yaw: Some(yaw),
                    aim_pitch: Some(0.),
                    view_tick: Some(view),
                    late,
                    ..Default::default()
                }),
                None,
            ],
            ..Default::default()
        }
    }

    #[test]
    fn delayed_taps_never_shorten_the_next_wait_and_ids_only_correlate() {
        let mut a = Policy::new([7; 32], true);
        let mut b = Policy::new([7; 32], true);
        for i in 1..=200 {
            let mut x = shot(f64::from(i), 99., 0., 0.);
            let mut y = shot(f64::from(i * 811), 99., 14., 0.);
            a.resolve(&mut x, 100. + f64::from(i), None);
            b.resolve(&mut y, 100. + f64::from(i), None);
            let (x, y) = (x.shots[0].unwrap(), y.shots[0].unwrap());
            assert_eq!(x.draw, y.draw);
            assert_ne!(x.id, y.id);
            assert_eq!(y.late, 0.);
            assert!(y.draw.unwrap() > 0.);
        }
        a.resolve(&mut shot(888., 123., 0., 0.), 301., None);
        assert_eq!(a.draw(302., 0), b.draw(302., 0));
        assert_ne!(a.draw(302., 0), b.draw(302., 1));
        assert_ne!(a.draw(302., 0), b.draw(303., 0));
        assert_eq!(b.counts.late, 200);
        assert_eq!(a.counts.late, 0);
    }

    #[test]
    fn clamped_and_shadow_decisions_use_the_same_observations() {
        let mut enforce = Policy::new([1; 32], true);
        let mut observe = Policy::new([1; 32], false);
        let mut x = shot(17., 2., 0., 3.);
        let mut y = x;
        for (p, facts) in [(&mut enforce, &mut x), (&mut observe, &mut y)] {
            p.observe(100., Some(50.));
            p.observe(200., Some(5000.));
            p.resolve(facts, 100., Some(look(100., 0.)));
            assert_eq!(p.counts.limited_views, 2);
            assert_eq!(p.counts.divergent_aim, 1);
            assert_eq!(p.counts.budget, 17.);
        }
        assert_eq!(x.view, Some(83.));
        assert_eq!(x.shots[0].unwrap().view_tick, x.view);
        assert_eq!(x.shots[0].unwrap().aim_yaw, None);
        assert_eq!(y.shots[0].unwrap().aim_yaw, Some(3.));
        assert_eq!(y.view, Some(2.));
        let mut wrapped = shot(2., 102., 0., -3.13);
        enforce.resolve(&mut wrapped, 100., Some(look(100., 3.13)));
        assert_eq!(wrapped.view, Some(100.));
        assert!(wrapped.shots[0].unwrap().aim_yaw.is_some());
        enforce.observe(5000., Some(900.));
        assert_eq!(enforce.budget(None), 24.);
        enforce.observe(9100., None);
        assert_eq!(enforce.budget(None), 20.);
        assert_eq!(enforce.accepted_lead(None, 120., 9200.), 6.);
        assert_eq!(enforce.accepted_lead(Some(6.), 0., 10200.), 0.);
    }

    #[test]
    fn fuzz_view_invariants_with_reproducible_adversarial_sequences() {
        let mut p = Policy::new([17; 32], true);
        let mut seed = 0x854ad21bu32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            f64::from(seed) / f64::from(u32::MAX)
        };
        let iterations = std::env::var("BFE_FAIR_PLAY_CASES")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(20000)
            .clamp(20_000, 2_000_000);
        for i in 0..iterations {
            let tick = f64::from(i + 1000);
            let now = tick * 1000. / 60.;
            let view = match i % 31 {
                0 => f64::NAN,
                1 => f64::INFINITY,
                2 => -f64::MAX,
                _ => tick + next() * 180. - 120.,
            };
            p.observe(now, Some(next() * 500.));
            let mut f = shot(next() * 100000., view, next() * 30., next() * 12. - 6.);
            f.lead = Some(p.accepted_lead(None, next() * 120., now));
            p.resolve(&mut f, tick, Some(look(tick, 0.)));
            let s = f.shots[0].unwrap();
            assert!((tick - 24. ..=tick).contains(&f.view.unwrap()), "case {i}");
            assert_eq!(s.view_tick, f.view);
            assert_eq!(s.late, 0.);
            if let Some(y) = s.aim_yaw {
                assert!(v8math::cos(y) >= 0.5);
            }
        }
    }
}
