//! Battle's live, rules, tail and connection services share a lifetime while
//! retaining separate publication banks, shells, clocks and identity tables.
//! Live/tail/roster take their existing frames before synchronous gameplay;
//! short projections leave the committed rows visible to recursive damage.
use super::{f4_connections, f4_core, f4_live, f4_roster, f4_tail, live_phase, rules::events::EventQueue};

pub(crate) struct BattleOwner {
    pub(super) live: Option<live_phase::Live>,
    pub(super) core: Option<f4_core::State>,
    pub(super) io: Option<f4_live::Io>,
    pub(super) metadata: Option<f4_live::Metadata>,
    pub(super) live_phase: Option<f4_live::State>,
    pub(super) tail: Option<f4_tail::State>,
    /// Which classes take command posts, and the team each team's soldiers take them for (0 for nobody). A post's
    /// change of owner reaches the bots while the tail, with the rules' own copy, is lent out.
    pub(super) capture_classes: super::registry::Registry,
    pub(super) capture_teams: Vec<Option<f64>>,
    pub(crate) capture_limits: super::registry::CaptureLimits,
    // Recursive deaths can enqueue here while the tail owner is lent out.
    pub(crate) rule_events: Option<EventQueue>,
    /// Mission health floors must remain available during recursive damage
    /// while the rules are running. Store at most one life per body slot.
    pub(crate) unit_ai_damage_thresholds: std::collections::BTreeMap<u32, (crate::gen::F3UnitKey, f64)>,
    pub(super) death_tickets: super::rules::DeathTickets,
    /// The 2005 hero award of a battle with heroes on.
    pub(crate) hero_award: Option<super::rules::hero_award::HeroAward>,
    /// Whether bots may receive a 2005 hero award when the battle allows heroes.
    pub(crate) ai_heroes: bool,
    /// The proximity doors of a 2005 battle on the ground.
    pub(crate) ground_doors: Option<Box<super::ground_doors::GroundDoors>>,
    /// The world animations of a 2005 battle on the ground.
    pub(crate) ground_anims: Option<Box<super::ground_anims::GroundAnims>>,
    pub(super) rule_factory: Option<Box<super::rules::Factory>>,
    /// Named centres recorded from the composed map at event-mode admission.
    pub(crate) map_goal_regions: Option<crate::ai::goals::GoalRegions>,
    pub(super) prepared_mission: Option<Box<super::rules::RuleSet>>,
    pub(crate) mission_bot_names: Vec<(usize, super::names::BotNames)>,
    pub(crate) rule_request: Option<super::rules::Selection>,
    pub(super) roster: Option<f4_roster::State>,
    pub(super) connections: Option<f4_connections::State>,
    /// The next goal handle any installation of this world may issue.
    pub(crate) goal_handles: Option<crate::ai::goals::GoalHandles>,
    pub(crate) melee_driver: Option<Box<crate::ai::goals::melee::SoldierDriver>>,
    pub(crate) soldier_phase: crate::units::f3::SoldierPhase,
    pub(crate) bot_phase: fn(&mut crate::world::owner::World) -> u32,
    /// Goal bots whose rules were dropped before they could hand back their bots.
    pub(super) parked_goal_bots: Vec<crate::ai::goals::GoalController>,
    /// Goal-bot installations so far: each one's number stamps its samples.
    pub(super) goal_installations: u32,
    /// Instant Action only: the next respawn command is the player going to spectate.
    pub(crate) spectate_exit: bool,
    /// The body leaving for spectating while its death runs: no death, reinforcement or match point is charged.
    pub(crate) quiet_exit: Option<crate::store::Ref<crate::gen::Unit>>,
    /// The tick of each player's last change of unit (post_change), for its least interval.
    pub(crate) post_change_at: Vec<(crate::store::Ref<crate::gen::Character>, u32)>,
    /// The soldiers made by a change of unit (their unit and life) and the shares carried to them.
    pub(crate) post_change_chain: Vec<super::rules::post_change::Chain>,
    /// Humans taken off the field for a choice of their own (the hero, a change of unit): no automatic respawn
    /// until they spawn.
    pub(crate) held_choice: Vec<crate::store::Ref<crate::gen::Character>>,
}
impl BattleOwner {
    pub(crate) const fn new() -> Self {
        Self { live: None, core: None, io: None, metadata: None, live_phase: None,
            capture_classes: super::registry::Registry::new(), capture_teams: Vec::new(),
            capture_limits: super::registry::CaptureLimits::new(),
            ai_heroes: true,
            unit_ai_damage_thresholds: std::collections::BTreeMap::new(),
            tail: None, rule_events: None, death_tickets: super::rules::DeathTickets::Conquest, hero_award: None, ground_doors: None, ground_anims: None,
            rule_factory: None, prepared_mission: None, mission_bot_names: Vec::new(), rule_request: None, map_goal_regions: None, roster: None, connections: None,
            goal_handles: None, melee_driver: None, soldier_phase: crate::units::f3::released_step_in, bot_phase: crate::ai::owned::entry::native_phase_in::<false>, parked_goal_bots: Vec::new(), goal_installations: 0,
            spectate_exit: false, quiet_exit: None, post_change_at: Vec::new(), post_change_chain: Vec::new(), held_choice: Vec::new() }
    }
}

impl BattleOwner {
    pub(crate) fn swap_rule_factory(&mut self, destination: &mut Self) {
        std::mem::swap(&mut self.rule_factory, &mut destination.rule_factory);
    }
    pub(crate) fn has_rule_events(&self) -> bool { self.rule_events.is_some() }
}
