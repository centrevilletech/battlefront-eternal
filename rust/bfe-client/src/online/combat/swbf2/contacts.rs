//! A saber strike has two presentations. The battle publishes a named effect and
//! a contact with the weapon hash. Either may arrive first or alone online.
use super::{group, Groups, Value};
use bfe_content::zero_hash::{fnv1a, fnv1a_hex};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy, Default)]
struct Blade {
    hit: Option<usize>,
    guard: Option<usize>,
    thrown: Option<usize>,
}

#[derive(Clone, Copy)]
struct Flash {
    tick: f64,
    point: [f64; 3],
    group: usize,
    named: bool,
}

// Four full contact journals, bounded even if only one presentation arrives.
const HISTORY: usize = 128;
pub(in crate::online::combat) struct Contacts {
    weapons: BTreeMap<u32, Blade>,
    groups: BTreeSet<usize>,
    recent: VecDeque<Flash>,
}

impl Contacts {
    pub(super) fn new<'a>(
        bindings: &Groups,
        classes: impl Iterator<Item = &'a Value>,
        names: &[(String, usize)],
    ) -> Self {
        let mut weapons = BTreeMap::<u32, Blade>::new();
        for (path, props) in bindings {
            let Some(class) = path.strip_prefix("wpnc/") else { continue };
            let field = |key: &str| {
                props.get(key).or_else(|| props.get(&fnv1a_hex(key)))?.iter().rev().flatten().next().copied()
            };
            let hit = field("HitEffect").or_else(|| field("AddHitEffect"));
            let guard = field("DeflectEffect");
            if hit.is_some() || guard.is_some() {
                weapons.insert(fnv1a(class), Blade { hit, guard, thrown: None });
            }
        }
        // A throw contact normally names the wielded blade, but carries the
        // throw weapon instead if the attacker has already left this life.
        for class in classes {
            let Some(list) = class.get("weapons").and_then(Value::as_array) else { continue };
            let find = |base: &str| list.iter().find(|w| w.get("base").and_then(Value::as_str) == Some(base));
            let Some(throw) = find("meleethrow") else { continue };
            let melee = find("melee").or_else(|| {
                list.iter().find(|w| {
                    w.get("comboBindings")
                        .and_then(Value::as_array)
                        .is_some_and(|b| b.iter().any(|e| e.get("mode").and_then(Value::as_str) == Some("melee")))
                })
            });
            let impact = throw
                .get("ordnance")
                .and_then(|o| o.get("ImpactEffect"))
                .and_then(Value::as_str)
                .and_then(|effect| group(names, effect))
                .or_else(|| {
                    let name = melee?.get("class").and_then(Value::as_str)?;
                    weapons.get(&fnv1a(name))?.hit
                })
                .or_else(|| {
                    let melee = melee?;
                    let effect = melee
                        .get("HitEffect")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            melee
                                .get("AddHitEffect")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                        })?;
                    group(names, effect)
                });
            let Some(impact) = impact else { continue };
            for weapon in [melee, Some(throw)].into_iter().flatten() {
                if let Some(name) = weapon.get("class").and_then(Value::as_str) {
                    weapons.entry(fnv1a(name)).or_default().thrown = Some(impact);
                }
            }
        }
        let groups = weapons.values().flat_map(|w| [w.hit, w.guard, w.thrown]).flatten().collect();
        Self { weapons, groups, recent: VecDeque::with_capacity(HISTORY) }
    }

    pub(in crate::online::combat) fn clear(&mut self) {
        self.recent.clear();
    }

    pub(in crate::online::combat) fn contact(&mut self, action: &str, weapon: u32, tick: f64, point: [f64; 3]) -> Option<usize> {
        let blade = self.weapons.get(&weapon)?;
        let group = match action {
            "hit" => blade.hit,
            "throwHit" => blade.thrown.or(blade.hit),
            "blocked" | "deflected" => blade.guard,
            _ => None,
        }?;
        self.first(Flash { tick, point, group, named: false }).then_some(group)
    }

    pub(in crate::online::combat) fn named(&mut self, group: usize, tick: f64, point: [f64; 3]) -> bool {
        !self.groups.contains(&group) || self.first(Flash { tick, point, group, named: true })
    }

    // Match exactly one record of the other kind. Two legitimate hits can
    // share a clock tick and point. The publication journal handles retries.
    fn first(&mut self, flash: Flash) -> bool {
        if let Some(at) = self.recent.iter().position(|old| {
            old.named != flash.named && old.tick == flash.tick && old.group == flash.group && old.point == flash.point
        }) {
            self.recent.swap_remove_front(at);
            return false;
        }
        if self.recent.len() == HISTORY {
            self.recent.pop_front();
        }
        self.recent.push_back(flash);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_contact_alone_shows_the_blades_hit_guard_or_thrown_impact() {
        let bindings = Groups::from([("wpnc/ember".into(), BTreeMap::from([
            ("HitEffect".into(), vec![Some(1)]),
            (fnv1a_hex("DeflectEffect"), vec![Some(2)]),
        ]))]);
        let class = bfe_content::json::parse(r#"{"weapons":[
            {"base":"melee","class":"ember"},
            {"base":"meleethrow","class":"toss","ordnance":{"ImpactEffect":"burst"}}
        ]}"#).unwrap();
        let mut fx = Contacts::new(&bindings, [&class].into_iter(), &[("BURST".into(), 3)]);
        let blade = fnv1a("Ember");
        let point = [1., 2., 3.];
        for (action, expected) in [("hit", 1), ("blocked", 2), ("deflected", 2), ("throwHit", 3)] {
            assert_eq!(fx.contact(action, blade, 5., point), Some(expected));
        }
        assert_eq!(fx.contact("throwHit", fnv1a("toss"), 5., point), Some(3));
        assert_eq!(fx.contact("hit", 0, 5., point), None);
        assert_eq!(fx.contact("cast", blade, 5., point), None);
    }

    #[test]
    fn throw_hit_falls_back_to_melee_hit_effect_when_ordnance_omits_impact_effect() {
        let bindings = Groups::from([("wpnc/blade".into(), BTreeMap::from([
            ("HitEffect".into(), vec![Some(1)]),
            ("DeflectEffect".into(), vec![Some(2)]),
        ]))]);
        let class = bfe_content::json::parse(r#"{"weapons":[
            {"base":"melee","class":"blade"},
            {"base":"meleethrow","class":"toss","ordnance":{"ImpactEffectWater":"splash"}}
        ]}"#).unwrap();
        let mut fx = Contacts::new(&bindings, [&class].into_iter(), &[("SPLASH".into(), 4)]);
        let point = [1., 2., 3.];
        assert_eq!(fx.contact("throwHit", fnv1a("blade"), 5., point), Some(1));
        assert!(!fx.named(1, 5., point), "matching named effect must deduplicate with fallback throwHit");
        assert!(fx.named(1, 6., point));
        assert_eq!(fx.contact("throwHit", fnv1a("toss"), 6., point), None);
        assert_eq!(fx.contact("throwHit", fnv1a("toss"), 7., point), Some(1));
    }

    #[test]
    fn named_and_contact_records_pair_once_in_either_order_across_frames() {
        let bindings = Groups::from([("wpnc/ember".into(), BTreeMap::from([("HitEffect".into(), vec![Some(1)])]))]);
        let mut fx = Contacts::new(&bindings, std::iter::empty(), &[]);
        let blade = fnv1a("ember");
        let point = [4., 2., -7.];
        assert!(fx.named(1, 10., point));
        assert_eq!(fx.contact("hit", blade, 10., point), None);
        assert_eq!(fx.contact("hit", blade, 10., point), Some(1));
        assert!(fx.named(1, 11., point));
        assert!(fx.named(1, 10., [0.; 3]));
        assert!(fx.named(2, 10., point));
        assert!(!fx.named(1, 10., point));
        fx.clear();
        assert_eq!(fx.contact("hit", blade, 11., point), Some(1));
        for _ in 0..HISTORY * 2 {
            assert!(fx.named(1, 23., point));
        }
        assert_eq!(fx.recent.len(), HISTORY);
    }
}
