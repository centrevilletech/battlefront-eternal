use super::paint::{point, Painter, Rows, Setting, WHITE};
use super::{
    Aim, AimRelation, BattleView, Caption, ChatEntry, Event, Gauge, Lock, Message, Mode, Role, Slot,
    SlotKind, Target, Team, MESSAGE_LEAVING_TICKS, MESSAGE_TICKS,
};
use bfe_render::hud_model2::{captions::{caption, KILL, KILL_2005}, language, Widget, PLANE};
use bfe_render::interface::{rotate_z, translate, Anchor, Color, Instrument, MessagePanel, UV};


#[allow(clippy::too_many_arguments)]
pub(super) fn draw(
    p: &mut Painter<'_>,
    v: &BattleView<'_>,
    f: f32,
    takeoff_key: &str,
    hero_keys: &[String; 2],
    hints: &[String],
    change_unit: &str,
    flag_goal: &str,
    memory: &mut Memory,
    style: &mut ReticleStyle,
    long_chat: bool,
) {
    // A new flag carrier's instruction waits for a prompt on the strip, and a control hint waits
    // for it. With the full map open a boarding prompt holds the strip too.
    let hinted = matches!(v.enter_prompt, Some(Caption::Key(super::ENTER_VEHICLE | super::ENTER_TURRET)));
    let prompted = v.enter_prompt.is_some() && (memory.large_map || (v.vehicle.is_none() && v.body.is_some() && !hinted));
    let goal = memory.goal.advance(v, f, prompted);
    // Bound labels attached to instruments before admitting optional lists into the frame.
    p.glyph_limit = 32;
    if memory.large_map {
        // The PC chart replaces combat instruments. Damage and the active
        // control hint still reach the player while the chart is open.
        hurt(p, v, f, &mut memory.hurt);
        p.instrument(Instrument::TacticalMap, |p| tactical_map(p, v, f));
        if let Some(prompt) = v.enter_prompt {
            p.instrument(Instrument::Prompt, |p| super::space::tooltip(p, prompt, hints, change_unit));
        } else if let Some(goal) = goal {
            p.instrument(Instrument::Prompt, |p| super::space::instruction(p, flag_goal, goal));
        } else if let Some((slot, opacity)) = v.tooltip {
            p.instrument(Instrument::Prompt, |p| super::space::hint(p, slot, opacity, takeoff_key, hints));
        }
        leaving(p, v, f, &mut memory.leaving);
        return;
    }
    let body = v.body.as_ref();
    let show_reticle = v.vehicle.is_some()
        || body.is_some_and(|b| {
            !b.reticle.is_empty() || !b.slots.iter().flatten().any(|s| s.kind == SlotKind::Saber)
        });
    // Like the world beneath them, names disappear behind the scope surround.
    names(p, v, show_reticle && v.aim.visible);
    let first = p.surface.batch_mut().count;
    let scoped = v.aim.scope.is_some_and(|name| scope_overlay(p, name));
    p.surface.batch_mut().mark(first, Anchor::Aim(CENTRE));
    // Above the scope's opaque surround, below the reticle and instruments.
    hurt(p, v, f, &mut memory.hurt);
    let flying = v.vehicle.is_some_and(|seat| seat.flight != super::Flight::None);
    flag_world_marks(p, v, flying);
    // A scope hides the rings, as does a pilot's aim outside the view.
    let hidden_pilot = flying && !v.aim.visible && v.vehicle.is_some_and(|seat| seat.seat == super::Seat::Pilot);
    let mut flight_rings = (!scoped && !hidden_pilot).then_some(([0., 0.], CENTRE));
    if show_reticle && v.aim.visible {
        // The reticle follows the projected aim, which is a point of the whole window.
        p.place(CENTRE);
        let anchor = p
            .catalog
            .layout
            .named("player1reticule")
            .map_or([512., 384.], |w| w.at);
        let at = v
            .aim
            .position
            .filter(|_| !scoped)
            .map_or(anchor, |xy| p.viewport_point([f64::from(xy[0]), f64::from(xy[1])]));
        let offset = [at[0] - anchor[0], at[1] - anchor[1]];
        let first = p.surface.batch_mut().count;
        let pivot = [
            0.5 + (p.matrix[0] * at[0] + p.matrix[12]) / PLANE[0],
            0.5 - (p.matrix[5] * at[1] + p.matrix[13]) / PLANE[1],
        ];
        // A ground hull's seat aims with its own weapon's reticle picture.
        let seat_reticle = v.vehicle.and_then(|seat| seat.ground).map(|ground| ground.reticle);
        let weapon = match body {
            Some(b) => weapon_mark(b.slots[0].as_ref()),
            None => weapon_mark(v.vehicle.as_ref().and_then(|seat| seat.slots[0].as_ref())),
        };
        reticle(
            p,
            body.map(|b| b.reticle).or(seat_reticle).unwrap_or(""),
            v.locked.as_ref(),
            &v.aim,
            at,
            v.tick,
            f,
            scoped,
            style,
            weapon,
        );
        if v.vehicle.is_none() && !scoped {
            if let Some(body) = body {
                weapon_rings(p, &body.slots, v.tick, f, offset, &mut memory.overheat, None);
            }
        }
        // A ground hull's seat keeps its weapon's rings on its reticle, where its aim projects.
        if let Some(seat) = v.vehicle.filter(|seat| seat.ground.is_some() && !scoped) {
            weapon_rings(p, &seat.slots, v.tick, f, offset, &mut memory.overheat, None);
        } else if let Some(rings) = &mut flight_rings {
            // The chase camera of a craft or a ship's gun looks beside its aim. Keep the projected
            // aim for the rings, which draw after its equipment and use the same stereo pivot.
            *rings = (offset, pivot);
        }
        p.surface.batch_mut().mark(first, Anchor::Aim(pivot));
    }
    if let Some(target) = &v.target {
        let opacity = memory.panel.opacity(target.fading, v.tick, f);
        target_info(p, target, v.team, f, opacity);
    } else {
        memory.panel = TargetPanel::Hidden;
    }
    // A craft that flies and a ship's gun chair read far targets on their own scale; a ground
    // hull's seat does not. The lock panel is theirs too.
    let ship = flying || v.vehicle.is_some_and(|seat| seat.ground.is_none());
    if let Some(target) = &v.locked {
        if ship {
            lock_panel(p, target, v.team, (v.tick, f), &mut memory.heading);
        }
        lock_marks(p, target, v.team, (v.tick, f), flying, ship);
        homing_marks(p, &v.homing);
    }
    memory.missile.draw(p, v.missile.filter(|_| v.vehicle.is_some()), v.tick, f);
    if let Some(vehicle) = v.vehicle.as_ref() {
        super::space::flight(p, vehicle, v.tick, f, &mut memory.overheat, flight_rings);
    } else if let Some(body) = body {
        let first = p.surface.batch_mut().count;
        let awarded = body.role == Role::AwardedHero;
        let health = if awarded {
            "player1.hero.healthFraction"
        } else {
            "player1.healthFraction"
        };
        gauge(p, health, body.health, f, None);
        if awarded {
            if let Some(hilt) = p.catalog.layout.named("player1herobar_herobarsaberhilt") {
                p.place(hilt.pin);
                p.icon(hilt.rect, &hilt.bitmap, WHITE);
            }
        }
        energy(p, body.stamina, body.exhausted, f);
        p.mark_instrument(first, Instrument::Health);
        p.instrument(Instrument::Jetpack, |p| jetpack(p, v, f, &mut memory.jet));
        equipment(p, &body.slots, v.tick, f);
        // Boarding a vehicle or turret is a control hint; another boarding text stands alone.
        if let Some(prompt) = v.enter_prompt.filter(|_| !hinted) {
            p.instrument(Instrument::Prompt, |p| super::space::tooltip(p, prompt, hints, change_unit));
        }
    }
    scores(p, v, f, &mut memory.bleed);
    // Space Assault switches the small map off; its critical systems use that corner.
    if v.mode == super::Mode::SpaceAssault {
        p.instrument(Instrument::Systems, |p| super::space::assault(p, v, f, &mut memory.flashes));
    } else {
        p.instrument(Instrument::Radar, |p| { radar(p, v, f, false); });
    }
    p.instrument(Instrument::Clock, |p| {
        let row = timer(p, v);
        end_timer(p, v, row);
    });
    p.instrument(Instrument::Capture, |p| capture(p, v, f));
    // The change of unit at a post holds the strip while he may (a control hint waits).
    let changing = matches!(v.enter_prompt, Some(Caption::Key(super::CHANGE_UNIT)));
    if let Some(goal) = goal {
        p.instrument(Instrument::Prompt, |p| super::space::instruction(p, flag_goal, goal));
    } else if let Some((slot, opacity)) = v.tooltip.filter(|_| !changing && !memory.goal.pending(v)) {
        p.instrument(Instrument::Prompt, |p| super::space::hint(p, slot, opacity, takeoff_key, hints));
    }
    p.instrument(Instrument::Stats, |p| stats(p, v, f, &mut memory.stats));
    p.instrument(Instrument::Flags, |p| flags(p, v, f, &mut memory.flag_marks));
    p.instrument(Instrument::Offer, |p| hero_offer(p, v, hero_keys, &mut memory.offer));
    p.instrument(Instrument::Messages, |p| {
        message_feeds(p, &MessageList {
            tick: v.tick, player: v.player, team: v.team, mode: v.mode, events: v.events, long_chat,
        }, f, style.enhanced);
    });
    leaving(p, v, f, &mut memory.leaving);
}

/// When each flag mark last turned on or off (battle seconds) and the count it
/// last showed, for the definition's fades: the player's carried flag, then the
/// four flag states, then their four counts.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FlagMarks {
    marks: [(bool, f64); 9],
    counts: [u32; 4],
}

/// Opacity of a mark switched on or off at `since`: rising over its fade-in,
/// falling over its fade-out.
fn switched(fade: [f64; 3], on: bool, age: f64) -> f64 {
    let [rise, _, fall] = fade;
    match on {
        true if rise > 0. => (age / rise).min(1.),
        true => 1.,
        false if fall > 0. => (1. - age / fall).max(0.),
        false => 0.,
    }
}

/// The names over other players: the HUD's small font, centred over the point with its foot
/// on it, with a drop shadow, in the team's colour at the name's fade.
fn names(p: &mut Painter<'_>, v: &BattleView<'_>, show_reticle: bool) {
    if v.names.is_empty() {
        return;
    }
    p.place(CENTRE);
    let mut layout = bfe_render::interface::NameLayout::default();
    let solid = p.surface.solid_texture();
    let sight = v.aim.position.filter(|_| v.vehicle.is_some() || v.aim.scope.is_none())
        .map(|xy| p.viewport_point(xy.map(f64::from)))
        .unwrap_or_else(|| p.catalog.layout.named("player1reticule").map_or([512., 384.], |w| w.at));
    for (i, &tag) in v.names.iter().enumerate().filter(|(_, tag)| tag.alpha > 0.) {
        let scale = 1.14 * tag.scale();
        let setting = Setting { font: "gamefont_small", align: 2, valign: 1, shadow: true, scale, spacing: super::paint::TEXT_SPACING * scale };
        let mut at = p.viewport_point(tag.at.map(f64::from));
        let width = p.text_width(setting, format_args!("{}", tag.name));
        let height = p.line_height(setting.font) * scale;
        if show_reticle {
            at = bfe_render::interface::NameLayout::clear_sight(at, sight, 56., width);
        }
        if !layout.admit(tag, at, width, height) {
            continue;
        }
        let first = p.surface.batch_mut().count;
        let color = team_color(tag.friendly);
        let origin = translate(p.matrix, at[0], at[1], 0.);
        tag.marker(p.surface.batch_mut(), origin, solid, color);
        tag.shade(p.surface.batch_mut(), origin, solid, width, height);
        p.set_line(setting, [at[0], at[1] - tag.gap()], [0., 0.], tag.ink(color), format_args!("{}", tag.name));
        p.surface.batch_mut().mark(first, tag.anchor(i));
    }
}

/// What the carrier of a one-flag battle's flag is told to do (our own wording).
pub const FLAG_GOAL: &str = "Take the flag to the enemy base";
/// The same in a space battle, whose scoring zones lie in open space beside the ships.
pub const FLAG_GOAL_SPACE: &str = "Take the flag to the marked zone";

/// The colour of a neutral flag's marks: where it lies, and its carrier's scoring zone.
const GOAL: Color = [1.0, 0.85, 0.25, 0.95];

/// The carrier's instruction: it shows for a while once he has the flag and a zone to take it to,
/// once each time. Only the time it is on the strip counts.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct GoalNotice {
    /// Seconds it has shown, and the battle time of the last frame.
    shown: f64,
    last: Option<f64>,
    /// The playing screen was drawn since the player was last observed.
    drawn: bool,
}

impl GoalNotice {
    /// Seconds it shows, its fade in and its fade out.
    const SHOWN: f64 = 8.;
    const RISE: f64 = 0.25;
    const FALL: f64 = 0.5;

    /// Whether the player still has some of it to read.
    pub(super) fn pending(&self, v: &BattleView<'_>) -> bool {
        v.phase == super::Phase::Playing && v.flags.iter().any(|flag| flag.goal) && self.shown < Self::SHOWN
    }

    /// Before each frame, drawn or not. Without the flag it starts over, and time in which the
    /// playing screen was not drawn does not count.
    pub(super) fn observe(&mut self, carrying: bool) {
        let drawn = std::mem::take(&mut self.drawn);
        if !carrying {
            *self = Self::default();
        } else if !drawn {
            self.last = None;
        }
    }

    /// Its opacity this frame, while it has the strip. It waits while a prompt does (`prompted`).
    fn advance(&mut self, v: &BattleView<'_>, f: f32, prompted: bool) -> Option<f32> {
        if !v.flags.iter().any(|flag| flag.goal) {
            *self = Self::default();
            return None;
        }
        let now = (f64::from(v.tick) + f64::from(if f.is_finite() { f.clamp(0., 1.) } else { 0. })) / 60.;
        // Nor does a long gap between two frames count in full.
        let step = self.last.map_or(0., |last| (now - last).clamp(0., 0.5));
        self.last = Some(now);
        self.drawn = true;
        if prompted || !self.pending(v) {
            return None;
        }
        self.shown += step;
        self.pending(v).then(|| (self.shown / Self::RISE).min((Self::SHOWN - self.shown) / Self::FALL).clamp(0., 1.) as f32)
    }
}

/// Room between the middles of two marks at the edge of the screen, on the plane.
const EDGE_ROOM: f64 = 72.;

/// Keep the edge pointer on its bearing, clear of a lock and the instruments
/// drawn over it. A corner can take two steps to clear the small map.
fn pointer_place(p: &Painter<'_>, v: &BattleView<'_>, at: [f64; 2], flying: bool) -> [f64; 2] {
    let place = |at: [f64; 2]| p.viewport_point(at.map(|v| (v + 1.) / 2.));
    let lock = v.locked.as_ref().filter(|t| !(t.person && t.range >= PERSON_MARKS)).and_then(|t| t.bearing)
        .map(|b| place(b.arrow(flying).unwrap_or(b.at.map(f64::from))));
    let layout = &p.catalog.layout;
    let map = layout.named("player1map").map(|w| {
        let shift = p.pinned_apart(w.pin, CENTRE);
        (w.at[0] + shift[0], w.at[1] + shift[1], 0.5 * MAP_ACROSS * w.scale[0].abs())
    });
    let icons = ["player1statspoints.icon", "player1statskills.icon", "player1_1stperson_hastheflag",
        "player1.flag.enemy.carried", "player1.flag.enemy.team.carried"]
        .map(|name| layout.named(name).and_then(|w| picture_bounds(p, w, CENTRE)));
    // Half the diagonal of the largest triangle, rounded up.
    const ROOM: f64 = 27.;
    for step in [9., 7., 5.] {
        let candidate = at.map(|v| v * step / 9.);
        let [x, y] = place(candidate);
        if lock.is_some_and(|[a, b]| (a - x).hypot(b - y) < EDGE_ROOM)
            || map.is_some_and(|(a, b, r)| (a - x).hypot(b - y) < r + ROOM)
            || icons.iter().flatten().any(|&[l, t, r, b]| x > l - ROOM && x < r + ROOM && y > t - ROOM && y < b + ROOM)
        {
            continue;
        }
        return candidate;
    }
    at
}

/// On-screen world flag indicators: the downward triangle (`hud_target_flag_onscreen`) above
/// another carrier's head in the carrier's team color, and the return countdown above a
/// dropped flag in the flag's team color. For the player who carries a neutral flag the triangle
/// marks his scoring zone, or points to it from the edge of the screen.
fn flag_world_marks(p: &mut Painter<'_>, v: &BattleView<'_>, flying: bool) {
    if v.flags.is_empty() {
        return;
    }
    p.place(CENTRE);
    let setting = Setting {
        font: "gamefont_small",
        align: 2,
        valign: 1,
        shadow: true,
        scale: 1.,
        spacing: super::paint::TEXT_SPACING,
    };
    for (i, flag) in v.flags.iter().enumerate() {
        let first = p.surface.batch_mut().count;
        let t = ((f64::from(flag.screen_distance) - 15.0) / 65.0).clamp(0.0, 1.0);
        let scale = 1.0 - 0.5 * t;
        let w = 34.0 * scale;
        let h = 40.0 * scale;
        if let Some(bearing) = flag.bearing.filter(|_| flag.goal) {
            let edge = bearing.arrow(flying).map(|at| pointer_place(p, v, at, flying));
            let [x, y] = edge.unwrap_or(bearing.at.map(f64::from));
            let [px, py] = p.viewport_point([(x + 1.) / 2., (y + 1.) / 2.]);
            if edge.is_some() {
                // The picture points down; turned, it points outwards.
                let local = rotate_z(translate(p.matrix, px, py, 0.), x.atan2(-y) + std::f64::consts::PI);
                let art = p.art("hud_target_flag_onscreen");
                if art != 0 {
                    p.projected_image(local, [-w * 0.5, -h * 0.5, w * 0.5, h * 0.5], art, UV, GOAL, 0);
                }
            } else {
                p.icon([px - w * 0.5, py - h, w, h], "hud_target_flag_onscreen", GOAL);
            }
            continue;
        }
        let Some(screen) = flag.screen else {
            continue;
        };
        let at = p.viewport_point([f64::from(screen[0]), f64::from(screen[1])]);
        if let Some(carrier_team) = flag.carrier_team {
            if flag.carried_by_player && !flag.goal {
                continue;
            }
            let mut color = if flag.goal { GOAL } else { team_color(carrier_team == v.team) };
            color[3] = 0.9;
            p.icon([at[0] - w * 0.5, at[1] - h, w, h], "hud_target_flag_onscreen", color);
        } else if flag.dropped {
            let mut color = if flag.team == 0 {
                GOAL
            } else {
                team_color(flag.team == v.team)
            };
            color[3] = 0.95;
            if let Some(secs) = flag.home_in.filter(|s| s.is_finite() && *s > 0.0) {
                let count = secs.ceil() as u32;
                p.set_line(setting, at, [0., 0.], color, format_args!("{count}"));
            } else {
                p.icon([at[0] - w * 0.5, at[1] - h, w, h], "hud_target_flag_onscreen", color);
            }
        }
        p.surface.batch_mut().mark(first, Anchor::Flag(i, screen.map(f64::from)));
    }
}

/// The game's flag marks (`player1flags`): the player's own carried flag, and
/// for each state a flag can be in one picture (two for a carried flag) with a
/// count beside it from two flags on, as its HUD counts them (see
/// [`super::FlagCounts`]), each fading in and out by its definition.
fn flags(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, memory: &mut FlagMarks) {
    let layout = &p.catalog.layout;
    let Some(group) = layout.named("player1flags") else {
        return;
    };
    let counts = super::FlagCounts::of(v.flags, v.team);
    let frac = if f.is_finite() { f.clamp(0., 1.) } else { 0. };
    let now = (v.tick as f64 + f64::from(frac)) / 60.;
    let state = [
        counts.player_carried,
        counts.friend_carried > 0,
        counts.friend_dropped > 0,
        counts.enemy_carried > 0,
        counts.enemy_dropped > 0,
        counts.friend_carried > 1,
        counts.friend_dropped > 1,
        counts.enemy_carried > 1,
        counts.enemy_dropped > 1,
    ];
    let shown = [counts.friend_carried, counts.friend_dropped, counts.enemy_carried, counts.enemy_dropped];
    for (mark, on) in memory.marks.iter_mut().zip(state) {
        if mark.0 != on {
            *mark = (on, now);
        }
    }
    for (last, count) in memory.counts.iter_mut().zip(shown) {
        if count > 1 {
            *last = count;
        }
    }
    p.place(group.pin);
    let pictures: [&[&str]; 5] = [
        &["player1_1stperson_hastheflag"],
        &["player1.flag.friend.carried", "player1.flag.friend.team.carried"],
        &["player1.flag.friend.dropped"],
        &["player1.flag.enemy.carried", "player1.flag.enemy.team.carried"],
        &["player1.flag.enemy.dropped"],
    ];
    for (names, &(on, since)) in pictures.iter().zip(&memory.marks) {
        for name in *names {
            if let Some(w) = layout.named(name) {
                let alpha = switched(w.fade, on, now - since);
                if alpha > 0. {
                    p.icon(w.rect, &w.bitmap, [w.color[0], w.color[1], w.color[2], w.color[3] * alpha]);
                }
            }
        }
    }
    let numbers = [
        "player1.flag.friend.carried.number",
        "player1.flag.friend.dropped.number",
        "player1.flag.enemy.carried.number",
        "player1.flag.enemy.dropped.number",
    ];
    for ((name, &(on, since)), count) in numbers.iter().zip(&memory.marks[5..]).zip(memory.counts) {
        if let Some(w) = layout.named(name) {
            let alpha = switched(w.fade, on, now - since);
            if alpha > 0. {
                p.game_text(w, w.at, [w.color[0], w.color[1], w.color[2], w.color[3] * alpha], format_args!("{count}"));
            }
        }
    }
}

/// The game's "Play as %s?" (its text table's id): the hero offer's message.
pub(super) const HERO_OFFER_KEY: &str = "add5467c";

/// The game's hero offer (`player1.heroSelect`): "Play as <hero>?" and the whole seconds left to take
/// it, while a hero is offered to the player, as its HUD shows them.
fn hero_offer(p: &mut Painter<'_>, v: &BattleView<'_>, keys: &[String; 2], cache: &mut OfferText) {
    let Some(offer) = v.hero_offer else {
        return;
    };
    let layout = &p.catalog.layout;
    let Some(group) = layout.named("player1.heroSelect") else {
        return;
    };
    p.place(group.pin);
    if let Some(w) = layout.named("player1.heroSelectMessage") {
        // Draw each line of the localized offer below the preceding line.
        // The controls follow the hero name.
        let lang = language::active();
        if cache.pattern.is_empty() || cache.language != lang.index() || cache.keys != *keys {
            let fallback = || caption("Play as {hero}?");
            let pattern = p.catalog.preferred(HERO_OFFER_KEY)
                .or_else(|| lang.lookup("Play as {hero}?"))
                .or_else(|| p.catalog.localized(HERO_OFFER_KEY))
                .unwrap_or_else(fallback);
            cache.keys.clone_from(keys);
            cache.language = lang.index();
            cache.pattern = with_keys(pattern, keys, p.catalog);
        }
        let step = p.line_height(&w.font);
        let pattern = &cache.pattern;
        // The game's second line names both keys, longer than the HUD's usual bound on one label.
        let bound = std::mem::replace(&mut p.glyph_limit, OFFER_GLYPHS);
        for (row, line) in pattern.split('\n').enumerate() {
            let line = line.trim_end_matches('\r');
            let at = [w.at[0], w.at[1] + step * row as f64];
            match line.split_once("%s").or_else(|| line.split_once("{hero}")) {
                Some((head, tail)) => p.game_text(w, at, w.color, format_args!("{head}{}{tail}", caption(offer.hero))),
                None => p.game_text(w, at, w.color, format_args!("{line}")),
            }
        }
        p.glyph_limit = bound;
    }
    if let Some(w) = layout.named("player1.heroSelectTimer") {
        let left = offer.seconds.max(0.).ceil() as u32;
        p.game_text(w, w.at, w.color, format_args!("{left}"));
    }
}

/// Glyph capacity for a line of the localized hero offer, including two
/// player-assigned key names.
const OFFER_GLYPHS: usize = 96;

/// Substitute the assigned Accept and Decline keys in order.
/// The two bracketed fields may contain different bindings.
/// All other text, including line breaks, comes from the supplied pattern.
pub(super) fn with_keys(pattern: &str, keys: &[String; 2], catalog: &bfe_render::hud_model2::catalog::Catalog) -> String {
    let count = pattern.split('[').skip(1).filter(|field| field.contains(']')).take(2).count();
    let mut out = super::tips::bind(pattern, &keys[..count]);
    let mut separator = "\n";
    for (i, key) in keys.iter().enumerate().skip(count).filter(|(_, key)| !key.is_empty()) {
        let (name, fallback) = [("ifs.controls.accept", "Accept"), ("ifs.controls.decline", "Decline")][i];
        out.push_str(separator);
        out.push_str(catalog.localized(name).unwrap_or_else(|| caption(fallback)).trim());
        out.push_str(" [");
        out.push_str(key);
        out.push(']');
        separator = "  ";
    }
    out
}

/// When the "Leaving Battlefield" warning appeared, in battle seconds, while it shows.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Leaving {
    since: Option<f64>,
}

/// The warning's localized text.
pub(super) const LEAVING_KEY: &str = "game.tooltips.leaving_battlefield";
/// The 2005 game's warning red (the red of the other team).
pub(super) const WARNING_RED: [f64; 3] = [223. / 255., 32. / 255., 32. / 255.];
/// The warning's alpha, 0 to 255, is a spring: it starts at 254 at rest and is pulled toward
/// 128 with this stiffness per second squared, without damping, so it pulses between 254 and
/// 2 (its floor) about every 0.28 s.
pub(super) const LEAVING_START: f64 = 254.;
pub(super) const LEAVING_REST: f64 = 128.;
pub(super) const LEAVING_STIFFNESS: f64 = 500.;
/// The warning's size against the HUD's other texts: the game sets it at text scale 1 with no
/// space between glyphs, which draws "Leaving Battlefield" 186 pixels wide at 720 lines (the
/// game's frame); without spacing, the HUD's text size draws it 162 wide.
const LEAVING_TEXT_SCALE: f64 = 1.15;

/// "Leaving Battlefield" while what the player controls (soldier or craft) is outside the
/// battlefield, as the 2005 game shows it: the localized tooltip in the large game font, red,
/// centred on the centre of the screen, pulsing; no countdown.
fn leaving(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, memory: &mut Leaving) {
    if !v.leaving || (v.body.is_none() && v.vehicle.is_none()) {
        memory.since = None;
        return;
    }
    let frac = if f.is_finite() { f64::from(f.clamp(0., 1.)) } else { 0. };
    let now = (f64::from(v.tick) + frac) / 60.;
    let since = *memory.since.get_or_insert(now);
    let age = (now - since).max(0.);
    let value = LEAVING_REST
        + (LEAVING_START - LEAVING_REST) * (LEAVING_STIFFNESS.sqrt() * age).cos();
    let [r, g, b] = WARNING_RED;
    let color = [r, g, b, value.trunc().clamp(2., 255.) / 255.];
    p.place(CENTRE);
    let text = Caption::Key(LEAVING_KEY).resolve(p.catalog);
    let setting = Setting {
        font: "gamefont_large",
        align: 2,
        valign: 2,
        shadow: false,
        scale: LEAVING_TEXT_SCALE,
        spacing: 0.,
    };
    let centre = [PLANE[0] * 0.5, PLANE[1] * 0.5];
    p.set_line(setting, centre, [0.; 2], color, format_args!("{text}"));
}

/// Slots and generations can coincide across soldier, ground and space registries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Controlled {
    Soldier(super::Subject),
    Ground(super::Subject),
    Craft(super::Subject),
    Turret(super::Subject),
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Hurt {
    seen: Option<(Controlled, u32, f32)>,
    since: Option<u32>,
}

/// An awarded hero's lifetime debit, 10 health a second taken off without any damage
/// (`bfe_sim` `battle::rules::hero_health::LIFETIME_DEBIT_PER_SECOND`), per tick. Online
/// the role does not distinguish awarded heroes. Confirmed contacts bypass this filter.
const HURT_DRAIN_PER_TICK: f32 = 10. / 60.;

impl Hurt {
    fn strength(&mut self, observed: Option<(Controlled, u32, f32)>, hit: Option<u32>, tick: u32, fraction: f32) -> f64 {
        let Some((subject, sample_tick, health)) = observed.filter(|(_, _, hp)| hp.is_finite()) else {
            *self = Self::default();
            return 0.;
        };
        match self.seen {
            Some((last_subject, last_tick, last)) if last_subject == subject && last_tick <= sample_tick => {
                // Input acknowledgements advance the battle clock between health corrections.
                // Count the full drain between samples, even when drawn one tick apart.
                // The margin covers rounding, which grows with the health of a mod's hero.
                let threshold = if matches!(subject, Controlled::Soldier(_)) {
                    HURT_DRAIN_PER_TICK * (sample_tick - last_tick).max(1) as f32 + 1e-3 + last * f32::EPSILON
                } else {
                    0.
                };
                if last - health > threshold {
                    self.since = Some(tick);
                }
            }
            _ => self.since = None,
        }
        self.seen = observed;
        self.since = self.since.filter(|&at| at <= tick);
        if matches!(subject, Controlled::Soldier(_)) {
            self.since = self.since.max(hit.filter(|&at| at <= tick));
        }
        let Some(since) = self.since else { return 0. };
        let frac = if fraction.is_finite() { fraction.clamp(0., 1.) } else { 0. };
        let age = f64::from(tick - since) + f64::from(frac);
        bfe_render::interface::damage_strength(age / 60.)
    }
}

fn hurt(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, memory: &mut Hurt) {
    let observed = if let Some(vehicle) = v.vehicle {
        let subject = if vehicle.ground.is_some() {
            Controlled::Ground(vehicle.subject)
        } else if vehicle.flight == super::Flight::None {
            Controlled::Turret(vehicle.subject)
        } else {
            Controlled::Craft(vehicle.subject)
        };
        Some((subject, v.tick, vehicle.hull.value.current))
    } else {
        v.body.map(|b| (Controlled::Soldier(b.subject), v.health_tick.unwrap_or(v.tick), b.health.value.current))
    };
    let strength = memory.strength(observed, v.hurt_at, v.tick, f);
    if strength <= 0. { return; }
    let [r, g, b] = WARNING_RED;
    p.place(CENTRE);
    let window = super::end::window(p);
    p.solid(window, [r, g, b, 0.08 * strength]);
    let solid = p.surface.solid_texture();
    p.surface.batch_mut().damage_edges(solid, strength);
}

#[test]
fn hurt_flash_skips_drain_and_clears_between_lives() {
    let mut hurt = Hurt::default();
    let body = |generation, tick, hp| Some((Controlled::Soldier(super::Subject { id: 1, generation }), tick, hp));
    assert_eq!(hurt.strength(body(1, 0, 100.), None, 0, 0.), 0.);
    assert_eq!(hurt.strength(body(1, 6, 99.), None, 6, 0.), 0.);
    assert_eq!(hurt.strength(body(1, 7, 100.), None, 7, 0.), 0.);
    assert_eq!(hurt.strength(body(1, 8, 50.), None, 8, 0.), 1.);
    assert_eq!(hurt.strength(body(1, 8, 50.), None, 8, 0.5), 1.);
    assert_eq!(hurt.strength(body(1, 38, 50.), None, 38, 0.), 0.);
    assert_eq!(hurt.strength(body(1, 38, 40.), None, 38, 0.), 1., "same-tick correction");
    assert_eq!(hurt.strength(body(2, 39, 20.), None, 39, 0.), 0.);
    assert_eq!(hurt.strength(body(2, 40, 10.), None, 40, 0.), 1.);
    assert_eq!(hurt.strength(None, None, 41, 0.), 0.);
    assert_eq!(hurt.strength(body(2, 42, 5.), None, 42, 0.), 0.);
}

#[test]
fn hero_drain_stays_clear_at_any_health_and_correction_interval() {
    for (maximum, step) in [(1200., 1), (1200., 18), (20_000., 1), (20_000., 3), (1_000_000., 3)] {
        let mut hurt = Hurt::default();
        let mut body = |tick: u32, loss: f64, hit| {
            let health = (maximum - f64::from(tick) / 6. - loss) as f32;
            hurt.strength(Some((Controlled::Soldier(super::Subject::default()), tick, health)), hit, tick, 0.)
        };
        let last = step * 200;
        for tick in (0..=last).step_by(step as usize) {
            assert_eq!(body(tick, 0., None), 0., "{maximum} health, tick {tick}");
        }
        // One point lost beside the drain is still a hit without its record, and with it at any size.
        assert_eq!(body(last + step, 1., None), 1., "{maximum} health");
        assert_eq!(body(last + step + 60, 1., None), 0.);
        assert_eq!(body(last + step + 61, 1.01, Some(last + step + 61)), 1.);
    }
}

#[test]
fn hurt_tracks_the_controlled_hull_without_inheriting_soldier_hits() {
    let mut hurt = Hurt::default();
    let id = super::Subject::default();
    assert_eq!(hurt.strength(Some((Controlled::Soldier(id), 10, 100.)), Some(10), 10, 0.), 1.);
    let mut tick = 11;
    for subject in [Controlled::Ground(id), Controlled::Craft(id), Controlled::Turret(id)] {
        assert_eq!(hurt.strength(Some((subject, tick, 0.8)), Some(10), tick, 0.), 0.);
        assert_eq!(hurt.strength(Some((subject, tick + 1, 0.79)), Some(10), tick + 1, 0.), 1.);
        tick += 2;
    }
}

/// The aiming reticle's look (the reticleEffects setting). Classic draws the HUD's own pictures
/// exactly as the game sizes them; Enhanced draws them from their outlines at the screen's own
/// size and moves them briefly when the aim's state changes, with the 2004 reticle's motion
/// (`bfe_render::hud_model::reticle_look`): drawing only, about the reticle's own centre.
#[derive(Clone, Debug, Default)]
pub struct ReticleStyle {
    pub enhanced: bool,
    /// The state motion; its `motion` None keeps the reticle still.
    pub look: bfe_render::hud_model::reticle_look::ReticleLook,
    /// Battle seconds of the last frame the motion was stepped at.
    clock: Option<f64>,
}

/// A weapon's mark for the reticle's motion (a change plays the weapon switch): never 0.
fn weapon_mark(slot: Option<&Slot<'_>>) -> u32 {
    slot.map_or(1, |s| {
        s.icon.bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193)) | 1
    })
}

#[derive(Clone, Debug, Default)]
struct OfferText {
    keys: [String; 2],
    language: usize,
    pattern: String,
}

/// What the playing screen remembers from one frame to the next.
#[derive(Clone, Debug, Default)]
pub(super) struct Memory {
    offer: OfferText,
    pub(super) large_map: bool,
    pub(super) stats: Stats,
    pub(super) flashes: super::space::Flashes,
    pub(super) leaving: Leaving,
    pub(super) flag_marks: FlagMarks,
    pub(super) goal: GoalNotice,
    panel: TargetPanel,
    /// The pulse of the lock panel's up or down arrow.
    heading: Pulse,
    /// The incoming missile's warning.
    missile: MissileWarning,
    /// The two team counters' bleed pulses, by counter.
    pub(super) bleed: [Pulse; 2],
    /// The weapon's overheat warning's pulse.
    pub(super) overheat: Pulse,
    /// The jetpack bar's comings and goings and its strip's pulse.
    pub(super) jet: JetBar,
    /// Incoming damage to the controlled soldier or hull.
    pub(super) hurt: Hurt,
}

/// The player's own points and kills as last drawn, the last change of each, and the battle
/// time of that change in seconds.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Stats {
    seen: Option<(i32, i32)>,
    delta: (i32, i32),
    changed: f64,
}

/// Opacity `age` seconds after the element was enabled, by its fade times.
pub(super) fn fade(w: &Widget, age: f64) -> f64 {
    let [rise, hold, fall] = w.fade;
    if rise > 0. && age < rise {
        age / rise
    } else if age < rise + hold + w.sustain {
        1.
    } else if fall > 0. {
        (1. - (age - rise - hold - w.sustain) / fall).max(0.)
    } else {
        0.
    }
}

/// The player's points and kills with their last change, shown when they change and faded
/// out after the group's hold time.
fn stats(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, memory: &mut Stats) {
    let Some(row) = v.scores.iter().find(|r| r.player == v.player) else {
        return;
    };
    let frac = if f.is_finite() { f.clamp(0., 1.) } else { 0. };
    let seconds = (v.tick as f64 + f64::from(frac)) / 60.;
    let now = (row.score, row.kills);
    match memory.seen {
        Some(old) if old != now => {
            memory.delta = (
                now.0.saturating_sub(old.0),
                now.1.saturating_sub(old.1),
            );
            memory.changed = (v.tick as f64) / 60.;
        }
        None => {
            memory.delta = (0, 0);
            memory.changed = (v.tick as f64) / 60.;
        }
        _ => {}
    }
    memory.seen = Some(now);
    let layout = &p.catalog.layout;
    let Some(group) = layout.named("player1stats") else {
        return;
    };
    let opacity = fade(group, seconds - memory.changed);
    if opacity <= 0. {
        return;
    }
    p.place(group.pin);
    let faded = |w: &Widget| [w.color[0], w.color[1], w.color[2], w.color[3] * opacity];
    for icon in ["player1statspoints.icon", "player1statskills.icon"] {
        if let Some(w) = layout.named(icon) {
            p.icon(w.rect, &w.bitmap, faded(w));
        }
    }
    for (signal, change, value, delta) in [
        (
            "player1.statistic.points",
            "player1.statistic.pointsDelta",
            now.0,
            memory.delta.0,
        ),
        (
            "player1.statistic.kills",
            "player1.statistic.killsDelta",
            now.1,
            memory.delta.1,
        ),
    ] {
        if let Some(w) = layout.binding("text", signal) {
            p.game_text(w, w.at, faded(w), format_args!("{value}"));
        }
        if delta != 0 {
            if let Some(w) = layout.binding("text", change) {
                p.game_text(w, w.at, faded(w), format_args!("{delta:+}"));
            }
        }
    }
}

/// The small map's diameter in plane units at a `Scale` of one, and a command post's marker
/// on it as drawn (measured on the game's frames: 123 pixels across at 720 lines for the
/// map's 0.82, markers 16 pixels).
pub(super) const MAP_ACROSS: f64 = 160.;
pub(super) const POST_ACROSS: f64 = 17.;
/// A command post rides the contact list under this icon name: the small map draws it in its
/// own pass (in the team's colour, on the rim when out of range), not as a soldier's mark.
pub const POST_CONTACT: &str = "@command-post";

/// The pin of what follows the whole window rather than an edge.
pub(super) const CENTRE: [f64; 2] = [0.5, 0.5];

/// The game's colours for the player's own team and for the others (measured on the
/// target health bar of two frames, through the bar group's tint).
pub(super) fn team_color(same: bool) -> Color {
    if same {
        [1. / 255., 86. / 255., 213. / 255., 1.]
    } else {
        [223. / 255., 32. / 255., 32. / 255., 1.]
    }
}

/// The capture icon's picture in the HUD's art, the grey of its empty part (measured 192, 192,
/// 194 in a recording of the 2005 game at Kashyyyk's cp3), and where it sits on the plane pinned to the window's
/// right edge: its centre and side, measured on that recording at 720 lines (68 pixels square, its
/// centre 85 pixels in from the right of the 4:3 picture and 2.5 below its middle).
const CAPTURE_ICON: &str = "hud_flag_timer";
const NEUTRAL_GREY: Color = [192. / 255., 192. / 255., 192. / 255., 1.];
const CAPTURE_AT: [f64; 2] = [933., 387.];
const CAPTURE_SIDE: f64 = 72.5;

/// The capture icon (see [`super::Capture`]), on foot only.
fn capture(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32) {
    let Some(c) = v.capture.filter(|_| v.body.is_some() && v.vehicle.is_none()) else {
        return;
    };
    let texture = p.art(CAPTURE_ICON);
    if texture == 0 {
        return;
    }
    let shade = |team: u8| if team == 0 { NEUTRAL_GREY } else { team_color(team == v.team) };
    let seconds = (f64::from(v.tick) + f64::from(f)) / 60.;
    let top = match c.contested {
        Some(team) if team != 0 && (seconds * 2.).floor() % 2. != 0. => shade(team),
        _ => NEUTRAL_GREY,
    };
    let share = f64::from(c.share.clamp(0., 1.));
    let [x, y] = CAPTURE_AT.map(|at| at - CAPTURE_SIDE / 2.);
    p.place([1., 0.5]);
    if share > 0. {
        p.image([x, y, CAPTURE_SIDE, CAPTURE_SIDE * share], texture, [0., 0., 1., share], top, 0);
    }
    if share < 1. {
        let below = [x, y + CAPTURE_SIDE * share, CAPTURE_SIDE, CAPTURE_SIDE * (1. - share)];
        p.image(below, texture, [0., share, 1., 1.], shade(c.team), 0);
    }
}

fn bar_piece(p: &mut Painter<'_>, w: &Widget, amount: f64, color: Color) {
    let mut rect = p.bar_rect(w.rect);
    rect[2] *= amount;
    if rect[2] <= 0. {
        return;
    }
    let texture = p.art(&w.bitmap);
    if texture == 0 {
        p.solid(rect, color);
    } else {
        let mut uv = w.uv;
        uv[2] = uv[0] + (uv[2] - uv[0]) * amount;
        p.image(rect, texture, uv, color, 0);
    }
}

/// Up to eight elements, back to front (larger `ZOrder` first).
fn back_to_front<'a>(items: impl Iterator<Item = &'a Widget>) -> ([Option<&'a Widget>; 8], usize) {
    let mut out = [None; 8];
    let mut n = 0;
    for w in items.take(8) {
        let mut i = n;
        while i > 0 && out[i - 1].is_some_and(|o: &Widget| o.z < w.z) {
            out[i] = out[i - 1];
            i -= 1;
        }
        out[i] = Some(w);
        n += 1;
    }
    (out, n)
}

/// A bar as the definition builds it: the static pieces of its group that share the fill's
/// bitmap (backing, blank fill) behind every fill bound to `signal`, cropped to the observed
/// fraction. A fill's colour is the code-supplied `event` colour, else its colour ramp, else
/// its own; the group's tint applies to all of them.
pub(super) fn gauge(
    p: &mut Painter<'_>,
    signal: &str,
    observation: Gauge,
    f: f32,
    event: Option<Color>,
) {
    faded_gauge(p, signal, observation, f, event, 1.);
}

/// The game's overburn ramp: the energy bar's colour while the overdraw latch holds.
const OVERBURN: &str = "player1.energyOverburn";

/// The 2005 energy bar as the game feeds it: its length is the balance against the class's
/// capacity, a debt below nought shown at its own length, coloured by the fraction's ramp; while
/// the overdraw latch holds, the overburn ramp colours it instead, at one below nought (grey)
/// and at nought from there until the latch clears (red).
fn energy(p: &mut Painter<'_>, stamina: Gauge, exhausted: bool, f: f32) {
    let share = if stamina.maximum > 0. {
        (stamina.value.at(f) / stamina.maximum).clamp(-1., 1.)
    } else {
        0.
    };
    let shown = Gauge {
        value: super::Sample { previous: share.abs(), current: share.abs() },
        maximum: 1.,
    };
    let layout = &p.catalog.layout;
    let overburn = (exhausted && layout.has_ramp(OVERBURN))
        .then(|| layout.color(OVERBURN, if share < 0. { 1. } else { 0. }, WHITE));
    gauge(p, "player1.energyFraction", shown, f, overburn);
}

/// `gauge` drawn at `opacity` (1 for the definition's own alpha), for a panel fading out.
fn faded_gauge(
    p: &mut Painter<'_>,
    signal: &str,
    observation: Gauge,
    f: f32,
    event: Option<Color>,
    opacity: f32,
) {
    let opacity = f64::from(opacity.clamp(0., 1.));
    let layout = &p.catalog.layout;
    let Some(first) = layout.value_bindings("BarBitmap", signal).next() else {
        return;
    };
    let amount = f64::from(observation.fill(f)).clamp(0., 1.);
    p.place(first.pin);
    let (pieces, n) = back_to_front(layout.siblings(first).filter(|w| {
        matches!(w.kind.as_str(), "BarBitmap" | "Bitmap")
            && w.bitmap.eq_ignore_ascii_case(&first.bitmap)
            && !w.value.contains("Fraction")
    }));
    for w in pieces[..n].iter().flatten() {
        bar_piece(p, w, 1., [w.color[0], w.color[1], w.color[2], w.color[3] * opacity]);
    }
    let (fills, n) = back_to_front(layout.value_bindings("BarBitmap", signal));
    for w in fills[..n].iter().flatten() {
        let own = [w.color[0], w.color[1], w.color[2], 1.];
        // The ramp fed by the bar's own value wins over another ramp sharing its output.
        let ramp = if layout.has_ramp(signal) {
            signal
        } else {
            w.tint.as_str()
        };
        let base = event.unwrap_or_else(|| {
            if ramp.is_empty() {
                own
            } else {
                let rgb = layout.color(ramp, amount, own);
                [
                    rgb[0] * w.inherit[0],
                    rgb[1] * w.inherit[1],
                    rgb[2] * w.inherit[2],
                    1.,
                ]
            }
        });
        // Lift only the fill. The empty section and the backing remain
        // distinct and the panel's own fade still reaches zero.
        let alpha = p.surface.batch_mut().instrument_opacity(w.color[3]) * opacity;
        let color = if event.is_some() {
            [
                base[0] * w.inherit[0],
                base[1] * w.inherit[1],
                base[2] * w.inherit[2],
                alpha,
            ]
        } else {
            [base[0], base[1], base[2], alpha]
        };
        bar_piece(p, w, amount, color);
    }
}

/// The team counters at the top: points against the target ("9/180") where the mission
/// shows points, else the reinforcement count, in the definition's colours and font.
/// The definition's `player1.team1` is the player's own team (left of centre, in the blue
/// of a victory) and `player1.team2` the other (right, in red), whichever team number the
/// mission gives the player's side. A counter whose definition pulses with the team's
/// bleeding (`EventPulseRate`) does so.
fn scores(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, bleed: &mut [Pulse; 2]) {
    let signals = [
        ("player1.team1.pointsText", "player1.team1.reinforcements"),
        ("player1.team2.pointsText", "player1.team2.reinforcements"),
    ];
    for (index, ((team, (points, reserve)), pulse)) in own_first(v).into_iter().zip(signals).zip(bleed.iter_mut()).enumerate() {
        let first = p.surface.batch_mut().count;
        let layout = &p.catalog.layout;
        if team.show_score {
            let Some(w) = layout.binding("text", points) else {
                continue;
            };
            let color = p.surface.batch_mut().score_ink(pulse_color(w, pulse, team.bleed, v.tick, f));
            p.place(w.pin);
            match team.target {
                Some(target) => p.game_text(w, w.at, color, format_args!("{}/{target}", team.score)),
                None => p.game_text(w, w.at, color, format_args!("{}", team.score)),
            }
        } else if let Some(count) = team.reinforcements {
            let Some(w) = layout.binding("text", reserve) else {
                continue;
            };
            let color = p.surface.batch_mut().score_ink(pulse_color(w, pulse, team.bleed, v.tick, f));
            p.place(w.pin);
            p.game_text(w, w.at, color, format_args!("{count}"));
        }
        let role = if index == 0 { Instrument::FriendlyScore } else { Instrument::OpposingScore };
        p.mark_instrument(first, role);
    }
}

/// The battle's two teams with the player's own first, as the HUD's `player1.team1` and
/// `player1.team2` take them; before the player has a team, in team order.
fn own_first<'v, 'a>(v: &'v BattleView<'a>) -> [&'v Team<'a>; 2] {
    let [first, second] = &v.teams;
    if second.id == v.team && first.id != v.team {
        [second, first]
    } else {
        [first, second]
    }
}

/// A HUD element's colour pulse, as the 2005 game runs it for every element: a count of
/// seconds between pulses starts at the element's `ColorPulseRate` (none unless authored),
/// and an `EventPulseRate` value that differs from it by more than 0.0001 replaces it and
/// starts the count again. The count runs in the game's frames (60 a second here) while the
/// element shows: a pulse comes on the first frame it reaches zero and turns the element its
/// change colour, and each frame after takes it 1/60 / `ColorChangeRate` of the way back to
/// its own colour. A count of 0 pulses every frame. The count and the ease wait while the
/// element is away and carry on when it shows again.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pulse {
    /// The count's seconds and the tick it started, once the element first drew.
    seconds: f64,
    since: u32,
    started: bool,
    /// The last pulse before the count started again, still easing.
    earlier: Option<u32>,
    /// The tick the element went away, while it is away.
    away: Option<u32>,
}

/// A change of the event's value smaller than this keeps the running count.
const PULSE_CHANGE: f64 = 1e-4;

/// The seconds between a team counter's pulses for its bleed `rate` (the HUD's `bleedRate`
/// event carries 1 / the rate, and never while the team does not bleed).
fn bleed_seconds(rate: f32) -> f64 {
    if rate.is_finite() && rate > 0. {
        1. / f64::from(rate)
    } else {
        f64::INFINITY
    }
}

impl Pulse {
    /// The tick of the latest pulse at `tick`, if any.
    fn latest(&self, tick: u32) -> Option<u32> {
        let frames = (self.seconds * 60. - 1e-6).ceil();
        if frames.is_nan() || frames >= f64::from(u32::MAX) {
            return self.earlier;
        }
        let frames = frames.max(1.) as u32;
        let elapsed = tick.saturating_sub(self.since);
        if elapsed < frames {
            return self.earlier;
        }
        Some(self.since + elapsed / frames * frames)
    }

    /// How far the element is its change colour at `tick` and `f` of the next (1 on a pulse's
    /// frame, then easing back to 0), with `authored` its `ColorPulseRate` and `event` the
    /// seconds its `EventPulseRate` gives now, if it has one.
    fn mix(&mut self, authored: f64, event: Option<f64>, tick: u32, f: f32, change_rate: f64) -> f64 {
        if !self.started {
            *self = Self { seconds: authored, since: tick, started: true, earlier: None, away: None };
        }
        if let Some(from) = self.away.take() {
            let gap = tick.saturating_sub(from);
            self.since = self.since.saturating_add(gap);
            self.earlier = self.earlier.map(|pulse| pulse.saturating_add(gap));
        }
        if let Some(seconds) = event.map(|s| if s.is_nan() { f64::INFINITY } else { s.max(0.) }) {
            if (seconds - self.seconds).abs() > PULSE_CHANGE {
                self.earlier = self.latest(tick);
                self.seconds = seconds;
                self.since = tick;
            }
        }
        let Some(pulse) = self.latest(tick) else { return 0. };
        let step = if change_rate > 0. { (1. / 60. / change_rate).min(1.) } else { 1. };
        let frames = f64::from(tick.saturating_sub(pulse)) + if f.is_finite() { f64::from(f.clamp(0., 1.)) } else { 0. };
        (1. - step).powf(frames)
    }

    /// The element does not show at `tick`: its count and ease wait until it does.
    fn hide(&mut self, tick: u32) {
        if self.started && self.away.is_none() {
            self.away = Some(tick);
        }
    }
}

/// `color` (an element's own colour, or its event colour) on its way to `w`'s change colour by `mix`.
fn pulsed(w: &Widget, color: Color, mix: f64) -> Color {
    std::array::from_fn(|i| if i == 3 { color[3] } else { color[i] + (w.change_color[i] * w.inherit[i] - color[i]) * mix })
}

/// The jetpack bar between frames: the fuel last drawn, the tick it last changed and the tick
/// the bar came up, and its warning strip's pulse.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct JetBar {
    fuel: Option<f32>,
    changed: u32,
    shown_since: Option<u32>,
    strip: Pulse,
}

/// The jetpack (`player1jetpackbar`) of a class that has one, as the 2005 game shows it: an
/// upright bar at the left edge filling from the bottom with the fuel left. The game sends the
/// fuel only when it changes, and each change brings the bar up (the group's fade in) and holds
/// it; it fades out after the group's hold once the fuel stops changing. Behind the fill lies a
/// red strip as long as the class's least fuel to start (`JetFuelMinBorder`), seen once the fuel
/// is under it; the fill's colour follows the warning (0 at or above that border, else
/// 1 - fuel / border: grey to black), and the strip pulses with the warning as its seconds.
fn jetpack(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, bar: &mut JetBar) {
    let Some(jet) = v.jet else {
        *bar = JetBar::default();
        return;
    };
    let layout = &p.catalog.layout;
    let (Some(group), Some(fill)) = (
        layout.named("player1jetpackbar"),
        layout.value_bindings("BarBitmap", "player1.jetFuelFraction").next(),
    ) else {
        return;
    };
    let fuel = if jet.fuel.is_finite() { jet.fuel.clamp(0., 1.) } else { 0. };
    let threshold = if jet.threshold.is_finite() { jet.threshold.clamp(0., 1.) } else { 0. };
    let now = v.tick;
    if bar.fuel != Some(fuel) {
        bar.fuel = Some(fuel);
        bar.changed = now;
        if bar.shown_since.is_none() {
            bar.shown_since = Some(now);
        }
    }
    let frac = if f.is_finite() { f64::from(f.clamp(0., 1.)) } else { 0. };
    let seconds = |from: u32| (f64::from(now.saturating_sub(from)) + frac) / 60.;
    let [rise, hold, fall] = group.fade;
    // The frame the bar comes up is its fade in's first.
    let up = match bar.shown_since {
        Some(since) if rise > 0. => ((seconds(since) + 1. / 60.) / rise).min(1.),
        Some(_) => 1.,
        None => 0.,
    };
    let after = seconds(bar.changed) - hold;
    let down = if after <= 0. { 1. } else if fall > 0. { (1. - after / fall).max(0.) } else { 0. };
    let opacity = up.min(down);
    if opacity <= 0. {
        bar.shown_since = None;
        bar.strip.hide(now);
        return;
    }
    let warning = if fuel < threshold && threshold > 0. { 1. - fuel / threshold } else { 0. };
    let faded = |mut color: Color| {
        color[3] *= opacity;
        color
    };
    p.place(group.pin);
    // Back to front: the strip, the bar's field and its border, the fill.
    if let Some(w) = layout.value_bindings("BarBitmap", "player1.jetFuelThreshold").next() {
        let mix = bar.strip.mix(w.pulse, Some(f64::from(warning)), now, f, w.change_rate);
        turned_bar(p, w, f64::from(threshold), faded(pulsed(w, w.color, mix)));
    }
    // The bar's field and its border plate share one depth in the definition; the game draws
    // their meshes in depth, the larger plate behind the field inside it, so the larger goes first.
    let mut models = [None; 8];
    for (n, w) in layout.siblings(fill).filter(|w| w.kind == "Model3D").take(models.len()).enumerate() {
        let area = p.model_rect(&w.mesh, w.at, w.scale).map_or(0., |r| r[2] * r[3]);
        let mut i = n;
        while i > 0 && models[i - 1].is_some_and(|(a, _): (f64, &Widget)| a < area) {
            models[i] = models[i - 1];
            i -= 1;
        }
        models[i] = Some((area, w));
    }
    for (_, w) in models.into_iter().flatten() {
        p.model_posed(&w.mesh, w.at, w.scale, faded(w.color), 1., w.turn);
    }
    let own = [fill.color[0], fill.color[1], fill.color[2], 1.];
    let ramp = if fill.tint.is_empty() { own } else { layout.color(&fill.tint, f64::from(warning), own) };
    let color = [ramp[0] * fill.inherit[0], ramp[1] * fill.inherit[1], ramp[2] * fill.inherit[2], fill.color[3]];
    turned_bar(p, fill, f64::from(fuel), faded(color));
}

/// A bar piece cropped to `amount` of its length, turned with its group about its anchor.
fn turned_bar(p: &mut Painter<'_>, w: &Widget, amount: f64, color: Color) {
    if w.turn == 0. {
        bar_piece(p, w, amount, color);
        return;
    }
    let amount = amount.clamp(0., 1.);
    let [x, y, width, height] = w.rect;
    if width * amount <= 0. {
        return;
    }
    let texture = p.art(&w.bitmap);
    let (texture, uv) = if texture == 0 {
        (p.surface.solid_texture(), UV)
    } else {
        let mut uv = w.uv;
        uv[2] = uv[0] + (uv[2] - uv[0]) * amount;
        (texture, uv)
    };
    let (dx, dy) = (x - w.at[0], y - w.at[1]);
    let local = rotate_z(translate(p.matrix, w.at[0], w.at[1], 0.), w.turn);
    p.projected_image(local, [dx, dy, dx + width * amount, dy + height], texture, uv, color, 0);
}

/// A team counter's colour with its bleed pulse, when its definition has one.
fn pulse_color(w: &Widget, pulse: &mut Pulse, rate: f32, tick: u32, f: f32) -> Color {
    if w.pulse_event.is_empty() {
        return w.color;
    }
    let mix = pulse.mix(w.pulse, Some(bleed_seconds(rate)), tick, f, w.change_rate);
    pulsed(w, w.color, mix)
}

/// Ease both ends without changing the duration, midpoint or the time held.
pub(super) fn ease(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn age_ticks(start: u32, tick: u32, fraction: f32) -> f32 {
    let fraction = if fraction.is_finite() { fraction.clamp(0., 1.) } else { 0. };
    (tick - start) as f32 + fraction
}

/// Only the new model settles into its box over eight ticks. Keep the ammunition
/// and warning instruments at full strength even during rapid weapon switches.
fn equip_model(age: Option<f32>, scale: [f64; 2], mut color: Color) -> ([f64; 2], Color) {
    let remaining = age.map_or(0., |ticks| 1. - f64::from(ease(ticks / 8.)));
    color[3] *= 1. - 0.3 * remaining;
    (scale.map(|axis| axis * (1. - 0.03 * remaining)), color)
}

/// The game's weapon boxes: the backdrop model, the weapon's own model where its `MeshInfo`
/// puts it, the total ammunition (or the infinity model) and the name that fades after a change.
pub(super) fn equipment(p: &mut Painter<'_>, slots: &[Option<Slot<'_>>; 2], tick: u32, f: f32) {
    const SIGNALS: [[&str; 6]; 2] = [
        [
            "player1.weapon1.name",
            "player1.weapon1.totalAmmoBullets",
            "player1.weapon1.mesh",
            "player1.weapon1.ammoInfinite",
            "player1weapon1backdrop",
            "player1weapon1mesh",
        ],
        [
            "player1.weapon2.name",
            "player1.weapon2.totalAmmoBullets",
            "player1.weapon2.mesh",
            "player1.weapon2.ammoInfinite",
            "player1weapon2backdrop",
            "player1weapon2mesh",
        ],
    ];
    for (index, (slot, [name, ammo, mesh, infinite, backdrop, model])) in slots.iter().zip(SIGNALS).enumerate() {
        let layout = &p.catalog.layout;
        let panel = layout.named(backdrop);
        // A panel enabled at spawn belongs to the player even with no weapon in this slot.
        // A HUD can put it on the opposite edge from the group that holds it.
        let on_spawn = panel.is_some_and(|w| w.enable.eq_ignore_ascii_case("player1.spawn"));
        let first = p.surface.batch_mut().count;
        let role = if index == 0 { Instrument::Primary } else { Instrument::Secondary };
        // Larger `ZOrder` lies further back: backdrop, weapon, count, infinity.
        if let Some(w) = panel.filter(|_| slot.is_some() || on_spawn) {
            let own = bfe_render::hud_model2::pin(w.at);
            let opposite = (own[1] - w.pin[1]).abs() == 1.;
            p.place(if on_spawn && opposite { own } else { w.pin });
            p.model(&w.mesh, w.at, w.scale, w.color);
        }
        let Some(slot) = slot else {
            p.mark_instrument(first, role);
            continue;
        };
        let age = slot.changed_at.filter(|&start| start <= tick).map(|start| age_ticks(start, tick, f));
        let art = layout.mesh(mesh, slot.icon);
        if let Some(w) = layout.mesh_info(model, art) {
            let (scale, color) = equip_model(age, w.scale, w.color);
            p.place(w.pin);
            p.weapon(art, w, scale, color);
        }
        if let Some(count) = slot.rounds {
            if let Some(w) = layout.binding("text", ammo) {
                let total = count.saturating_add(slot.reserve.unwrap_or(0));
                p.place(w.pin);
                p.game_text(w, w.at, w.color, format_args!("{total}"));
            }
        } else if let Some(w) = layout.binding("Model3D", infinite) {
            p.place(w.pin);
            p.model(&w.mesh, w.at, w.scale, w.color);
        }
        p.mark_instrument(first, role);
        if let Some(label) = layout.binding("text", name) {
            let opacity = if label.enable.is_empty() {
                1.
            } else {
                age.map_or(0., |ticks| {
                    let age = f64::from(ticks) / 60.;
                    let [rise, hold, fall] = label.fade;
                    if age < rise {
                        age / rise
                    } else if age < rise + hold {
                        1.
                    } else if age < rise + hold + fall {
                        1. - (age - rise - hold) / fall
                    } else {
                        0.
                    }
                })
            };
            if opacity > 0. {
                let mut color = label.color;
                color[3] *= f64::from(ease(opacity as f32));
                p.place(label.pin);
                let first = p.surface.batch_mut().count;
                p.game_label(label, label.at, color, slot.name);
                let role = if index == 0 { Instrument::PrimaryLabel } else { Instrument::SecondaryLabel };
                p.mark_instrument(first, role);
            }
        }
    }
}

pub(super) fn segmented_bar(
    p: &mut Painter<'_>,
    w: &bfe_render::hud_model2::Widget,
    fill: f64,
    color: Color,
    offset: [f64; 2],
) {
    let n = usize::from(w.segments);
    let fill = fill.clamp(0., 1.);
    if n == 0 || fill <= 0. {
        return;
    }
    let cx = w.rect[0] + w.rect[2] * 0.5 + offset[0];
    let cy = w.rect[1] + w.rect[3] * 0.5 + offset[1];
    let rx = w.rect[2].abs() * 0.5;
    let ry = w.rect[3].abs() * 0.5;
    let (texture, [sw, sh], base_color) = if let Some(seg) = &w.segment {
        let tex = if seg.bitmap.is_empty() {
            0
        } else {
            p.art(&seg.bitmap)
        };
        let texture = if tex == 0 {
            p.surface.solid_texture()
        } else {
            tex
        };
        let size = if seg.size[0] > 0. && seg.size[1] > 0. {
            seg.size
        } else {
            [6., 6.]
        };
        let col = if !w.tint.is_empty() {
            [color[0], color[1], color[2], seg.color[3]]
        } else if seg.has_color {
            seg.color
        } else {
            [color[0], color[1], color[2], seg.color[3]]
        };
        (texture, size, col)
    } else {
        (p.surface.solid_texture(), [6., 6.], color)
    };
    // Enhanced: the segment's sharp picture made at its own screen size.
    let solid = p.surface.solid_texture();
    let texture = match w.segment.as_ref().map(|seg| seg.bitmap.as_str()) {
        Some(name) if p.sharp && !name.is_empty() && texture != solid => match p.sharp_art(name, sw, sh) {
            0 => texture,
            sharp => sharp,
        },
        _ => texture,
    };
    let bounds = [-sw * 0.5, -sh * 0.5, sw * 0.5, sh * 0.5];
    for i in 0..n {
        let amount = (fill * n as f64 - i as f64).clamp(0., 1.);
        if amount <= 1e-4 {
            break;
        }
        let t = (i as f64 + 0.5) / n as f64;
        let deg = w.angles[0] + (w.angles[1] - w.angles[0]) * t;
        let rad = (if w.mirror_x { -deg } else { deg }).to_radians();
        let px = cx + rad.sin() * rx;
        let py = cy - rad.cos() * ry;
        let local = rotate_z(translate(p.matrix, px, py, 0.), rad);
        let mut col = base_color;
        col[3] *= amount;
        p.projected_image(local, bounds, texture, UV, col, 0);
    }
}

pub(super) fn weapon_rings(
    p: &mut Painter<'_>,
    slots: &[Option<Slot<'_>>; 2],
    tick: u32,
    f: f32,
    offset: [f64; 2],
    overheat: &mut Pulse,
    flight_pivot: Option<[f64; 2]>,
) {
    // On foot and in ground seats the caller marks the whole reticle together.
    // Flight draws the rings separately, either side of a fixed warning.
    let mut first = p.surface.batch_mut().count;
    let layout = &p.catalog.layout;
    if let Some(primary) = slots[0] {
        if let Some(clip) = primary.clip {
            let fill = f64::from(clip.fill(f));
            if fill > 0. {
                for w in layout.value_bindings("BarSegmented", "player1.weapon1.totalClipFraction") {
                    segmented_bar(p, w, fill, w.color, offset);
                }
            }
        }
        if let Some(meter) = primary.charge.or(primary.heat) {
            let fill = f64::from(meter.fill(f));
            if fill > 0. {
                for w in layout.value_bindings("BarSegmented", "player1.weapon1.heat") {
                    let col = if w.tint.is_empty() {
                        w.color
                    } else {
                        layout.color(&w.tint, fill, w.color)
                    };
                    segmented_bar(p, w, fill, col, offset);
                }
            }
        }
        if let Some(refire) = primary.refire {
            let fill = f64::from(refire.fill(f));
            if fill > 0. {
                for w in layout.value_bindings("BarSegmented", "player1.weapon1.refire") {
                    segmented_bar(p, w, fill, w.color, offset);
                }
            }
        }
        if !primary.overheated {
            // The warning's count waits while it is away and carries on when it next shows.
            overheat.hide(tick);
        } else {
            if let Some(w) = layout.binding("text", "player1.weaponsOverheat") {
                // Every `ColorPulseRate` seconds the warning turns its change colour (white) and
                // eases back to its orange.
                let mix = overheat.mix(w.pulse, None, tick, f, w.change_rate);
                let col = pulsed(w, w.color, mix);
                let key = if w.text.is_empty() {
                    "game.weaponOverheat"
                } else {
                    &w.text
                };
                if let Some(pivot) = flight_pivot {
                    p.surface.batch_mut().mark(first, Anchor::Aim(pivot));
                    first = p.surface.batch_mut().count;
                }
                p.place(w.pin);
                p.game_label(w, w.at, col, Caption::Key(key));
                if flight_pivot.is_some() {
                    p.surface.batch_mut().mark(first, Anchor::Aim(CENTRE));
                    first = p.surface.batch_mut().count;
                    p.place(CENTRE);
                }
            }
        }
    }
    if let Some(secondary) = slots[1] {
        if let Some(refire) = secondary.refire {
            let fill = f64::from(refire.fill(f));
            if fill > 0. {
                for w in layout.value_bindings("BarSegmented", "player1.weapon2.refire") {
                    segmented_bar(p, w, fill, w.color, offset);
                }
            }
        }
    }
    if let Some(pivot) = flight_pivot {
        p.surface.batch_mut().mark(first, Anchor::Aim(pivot));
    }
}

/// The sight of a weapon that names none, or names a picture the game does not have.
pub const PLAIN_SCOPE: &str = "weapon_scope";

fn scope_overlay(p: &mut Painter<'_>, name: &str) -> bool {
    let name = if p.art(name) == 0 { PLAIN_SCOPE } else { name };
    let tex = p.art(name);
    if tex == 0 {
        return false;
    }
    let [vl, vt] = p.viewport_point([0., 0.]);
    let [vr, vb] = p.viewport_point([1., 1.]);
    let cx = (vl + vr) * 0.5;
    let cy = (vt + vb) * 0.5;
    // The 2005 scope quadrant art is authored for the 4:3 HUD plane.
    let ry = ((vb - vt) * 0.5).max(1.);
    let rx = ry * (4. / 3.);
    let left_pad = (cx - rx - vl).max(0.);
    if left_pad > 0.5 {
        let edge_uv = [0., 0., 0.01, 0.01];
        p.image([vl, vt, left_pad, vb - vt], tex, edge_uv, WHITE, 0);
        p.image(
            [cx + rx, vt, (vr - (cx + rx)).max(0.), vb - vt],
            tex,
            edge_uv,
            WHITE,
            0,
        );
    }
    // Enhanced: each quarter is the scope's sharp picture made at the quarter's screen size.
    let quarter = match p.sharp_art(name, rx, ry) {
        0 => tex,
        sharp => sharp,
    };
    for (rect, uv) in [
        ([cx - rx, cy - ry, rx, ry], [0., 0., 1., 1.]),
        ([cx, cy - ry, rx, ry], [1., 0., 0., 1.]),
        ([cx - rx, cy, rx, ry], [0., 1., 1., 0.]),
        ([cx, cy, rx, ry], [1., 1., 0., 0.]),
    ] {
        p.image(rect, quarter, uv, WHITE, 0);
    }
    true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn reticle(
    p: &mut Painter<'_>,
    desired: &str,
    target: Option<&Target<'_>>,
    aim: &Aim<'_>,
    at: [f64; 2],
    tick: u32,
    f: f32,
    scoped: bool,
    style: &mut ReticleStyle,
    weapon: u32,
) {
    let color = match aim.relation {
        AimRelation::Enemy => team_color(false),
        AimRelation::Friendly => team_color(true),
        _ if target.is_some_and(|t| t.lock == Lock::Locked) => team_color(false),
        _ => WHITE,
    };
    if style.enhanced {
        let relation = match aim.relation {
            AimRelation::Enemy => 2,
            AimRelation::Friendly => 1,
            _ if target.is_some_and(|t| t.lock == Lock::Locked) => 2,
            _ => 0,
        };
        return enhanced_reticle(p, desired, aim, at, tick, f, scoped, style, weapon, relation, color);
    }
    let layout = &p.catalog.layout;
    let tinted = |w: &bfe_render::hud_model2::Widget| [color[0], color[1], color[2], w.color[3]];
    // Back to front as the definition lists them: outline, shape, bullseye. A scope keeps only
    // the bullseye. A weapon's own reticle picture takes the shape's place.
    if !scoped {
        if let Some(w) = layout.named("player1reticule_outline") {
            p.model(&w.mesh, at, w.scale, w.color);
        }
        if let Some(w) = layout.named("player1reticule_shape") {
            match p.model_rect(&w.mesh, at, w.scale) {
                Some(rect) if !desired.is_empty() && p.art(desired) != 0 => {
                    p.icon(rect, desired, tinted(w));
                }
                _ => {
                    p.model(&w.mesh, at, w.scale, tinted(w));
                }
            }
        }
    }
    if let Some(w) = layout.named("player1reticule_bullseye") {
        p.model(&w.mesh, at, w.scale, tinted(w));
    }
    hit_flash(p, aim, at, tick, f, false);
}

fn hit_flash(p: &mut Painter<'_>, aim: &Aim<'_>, at: [f64; 2], tick: u32, f: f32, enhanced: bool) {
    if let Some(hit) = aim.hit.filter(|h| tick >= h.tick) {
        let name = if hit.critical {
            "player1reticule_criticalhit"
        } else {
            "player1reticule_hit"
        };
        let Some(w) = p.catalog.layout.named(name) else {
            return;
        };
        let frac = if f.is_finite() { f.clamp(0., 1.) } else { 0. };
        let age = ((tick - hit.tick) as f64 + f64::from(frac)) / 60.;
        let [fade_in, hold, fade_out] = w.fade;
        let shown = fade_in + hold + w.sustain;
        let factor = if fade_in > 0. && age < fade_in {
            age / fade_in
        } else if age < shown {
            1.
        } else if fade_out > 0. {
            (1. - (age - shown) / fade_out).clamp(0., 1.)
        } else {
            0.
        };
        if factor > 0. {
            let mut col = match hit.relation {
                AimRelation::Friendly => team_color(true),
                AimRelation::Enemy => team_color(false),
                AimRelation::Neutral => [1.; 4],
                AimRelation::None => w.color,
            };
            col[3] = w.color[3] * factor;
            if enhanced {
                p.model_posed(&w.mesh, at, w.scale, col, 1., 0.);
            } else {
                p.model(&w.mesh, at, w.scale, col);
            }
        }
    }
}

/// The Enhanced reticle: the pieces [`reticle`] draws, from their sharp pictures (the models'
/// outlines made at the screen's size), with the 2004 reticle's state motion: the colour
/// cross-fades, an enemy pops and turns it into place, a friend a gentler pop, a lost target a soft
/// settle, a hit a quick snap, a weapon switch fades the old reticle out larger, a zoom arrives
/// from larger. Drawing only, about the reticle's own centre.
#[allow(clippy::too_many_arguments)]
fn enhanced_reticle(
    p: &mut Painter<'_>,
    desired: &str,
    aim: &Aim<'_>,
    at: [f64; 2],
    tick: u32,
    f: f32,
    scoped: bool,
    style: &mut ReticleStyle,
    weapon: u32,
    relation: u32,
    color: Color,
) {
    let frac = if f.is_finite() { f.clamp(0., 1.) } else { 0. };
    let now = (f64::from(tick) + f64::from(frac)) / 60.;
    let dt = style.clock.map_or(0., |then| (now - then).clamp(0., 0.25));
    style.clock = Some(now);
    style.look.advance(dt);
    let hits = aim.hit.map_or(0., |h| f64::from(h.tick) + if h.critical { 0.5 } else { 0. });
    let shown = style.look.observe(0, relation, weapon, color, scoped, hits);
    let pose = style.look.pose(0);
    let layout = &p.catalog.layout;
    let tinted = |w: &Widget, alpha: f64| [shown[0], shown[1], shown[2], w.color[3] * alpha];
    let plain = |w: &Widget, alpha: f64| [w.color[0], w.color[1], w.color[2], w.color[3] * alpha];
    // The reticle being switched away from, fading out larger.
    if let (false, Some((_, old))) = (scoped, style.look.leaving(0)) {
        if let Some(w) = layout.named("player1reticule_outline") {
            p.model_posed(&w.mesh, at, w.scale, plain(w, old.alpha), old.scale, old.turn);
        }
        if let Some(w) = layout.named("player1reticule_shape") {
            p.model_posed(&w.mesh, at, w.scale, tinted(w, old.alpha), old.scale, old.turn);
        }
    }
    if !scoped {
        if let Some(w) = layout.named("player1reticule_outline") {
            p.model_posed(&w.mesh, at, w.scale, plain(w, pose.alpha), pose.scale, pose.turn);
        }
        if let Some(w) = layout.named("player1reticule_shape") {
            match p.model_rect(&w.mesh, at, w.scale) {
                // A weapon's own reticle picture (the 2005 game's own data names none it has)
                // is drawn as Classic draws it.
                Some(rect) if !desired.is_empty() && p.art(desired) != 0 => {
                    p.icon(rect, desired, tinted(w, pose.alpha));
                }
                _ => {
                    p.model_posed(&w.mesh, at, w.scale, tinted(w, pose.alpha), pose.scale, pose.turn);
                }
            }
        }
    }
    if let Some(w) = layout.named("player1reticule_bullseye") {
        p.model_posed(&w.mesh, at, w.scale, tinted(w, pose.alpha), pose.scale, pose.turn);
    }
    hit_flash(p, aim, at, tick, f, true);
}

/// The small map's backdrop under its picture: black, as the 2005 game builds it, at its own
/// alpha (63 of 255), which with the picture's own alpha darkens the world under the disc to
/// 0.43 as the game's frames show.
const BACKDROP: Color = [0., 0., 0., 63. / 255.];

fn tactical_map(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32) {
    super::end::black(p, 0.4);
    radar(p, v, f, true);
    let catalog = p.catalog;
    let limit = p.glyph_limit;
    p.glyph_limit = 192;
    if let Some(w) = catalog.layout.named("player1PressSelectToReturn") {
        p.place(w.pin);
        let label = catalog.localized(&w.text).unwrap_or_else(|| caption("Press Map to return"));
        p.game_text(w, w.at, w.color, format_args!("{label}"));
    }
    // Use only objectives visible to this team and player. Bound both the
    // number of messages and their wrapped lines to the original panel.
    let panel = catalog.layout.named("player1objectives");
    let [right, mut top] = panel.map_or([994., 63.], |w| w.at);
    let width = panel.map_or(357., |w| w.rect[2]).max(1.);
    p.place([1., 0.]);
    let setting = Setting { font: "gamefont_small", align: 0, valign: 0, shadow: true, scale: 1., spacing: super::paint::TEXT_SPACING };
    let step = p.line_height(setting.font);
    let mut count = 12;
    for objective in v.objectives.iter().filter(|o| !o.complete && o.audience.includes(v.player, v.team)).take(12) {
        let text = match objective.text {
            Caption::Key(key) => catalog.objective(key),
            Caption::Literal(text) => text,
        }.trim();
        if text.is_empty() { continue; }
        let rows = Rows { at: [right - width, top], width, step, count };
        let used = p.set_wrapped(setting, rows, [1., 0.9, 0., 1.], format_args!("{text}"));
        if used >= count { break; }
        count -= used;
        top += step * used as f64;
    }
    p.glyph_limit = limit;
}

fn radar(p: &mut Painter<'_>, v: &BattleView<'_>, f: f32, large: bool) -> Option<[f64; 4]> {
    let layout = &p.catalog.layout;
    let w = layout.named("player1map")?;
    let pose = v.vehicle.and_then(|seat| seat.map_pose).or_else(|| {
        v.body.map(|b| super::MapPose {
            map: b.map,
            yaw: b.yaw,
            reach: None,
        })
    });
    // A fixed gun may have no heading. It still gets the full chart.
    if !large && pose.is_none() { return None; }
    let [x, y] = if large { layout.large_map.unwrap_or([512., 384.]) } else { w.at };
    p.place(if large { bfe_render::hud_model2::pin([x, y]) } else { w.pin });
    let r = if large {
        // The north marker is authored at the rim, relative to the map group.
        let radius = layout.named("NorthLarge").map_or(0., |n| (n.at[1] - w.at[1]).abs());
        if radius > 1. { radius.min(PLANE[1] - y).min(y).min(x).min(PLANE[0] - x) } else { 240. }
    } else { 0.5 * MAP_ACROSS * w.scale[0].abs() };
    let rect = [x - r, y - r, 2. * r, 2. * r];
    let backdrop = layout.named(if large { "BackdropLarge" } else { "BackdropSmall" });
    let mask = p.art(backdrop.map_or("map_mask", |art| &art.mask));
    let solid = p.surface.solid_texture();
    p.image(rect, solid, UV, BACKDROP, mask);
    let player = pose.map(|pose| point(pose.map, f));
    let center = if large { [0.5; 2] } else { player? };
    // Battlefield facing is (sin yaw, cos yaw) with +Z south and -Z north; rotating
    // the north-up map by (yaw - PI) puts the viewer's facing straight up and turns
    // the map counter-clockwise when the viewer turns right.
    let bearing = pose.map_or(0., |pose| f64::from(pose.yaw.angle_at(f)) - std::f64::consts::PI);
    let uv = if large { UV } else { backdrop.map_or(UV, |art| art.uv) };
    let mut span = [[uv[0], uv[2]], [uv[1], uv[3]]].map(|[a, b]| (b - a).abs().clamp(1e-5, 1.));
    if let Some(reach) = pose.and_then(|pose| pose.reach).filter(|_| !large) {
        // A stretched disc can put a goal behind the pilot when it is still ahead.
        // Use equal metres along both axes. Crop the longer extent so neither
        // axis reveals contacts beyond the original window.
        let [x, z] = reach.map(f64::from);
        if x.is_finite() && z.is_finite() && x > 0. && z > 0. {
            let radius = (x * span[0]).min(z * span[1]);
            span = [radius / x, radius / z];
        }
    }
    let heading = if large { 0. } else { bearing };
    let (sin, cos) = heading.sin_cos();
    let rotate = |dx: f64, dy: f64| [cos * dx - sin * dy, sin * dx + cos * dy];
    let local = rotate_z(translate(p.matrix, x, y, 0.), heading);
    let start = [center[0] - span[0] / 2., center[1] - span[1] / 2.];
    let end = [start[0] + span[0], start[1] + span[1]];
    // At a map edge leave the uncharted portion empty while keeping the circular mask fixed.
    let lo = start.map(|v| v.max(0.));
    let hi = end.map(|v| v.min(1.));
    if lo[0] < hi[0] && lo[1] < hi[1] {
        let mask_start = [(lo[0] - start[0]) / span[0], (lo[1] - start[1]) / span[1]];
        let mask_end = [(hi[0] - start[0]) / span[0], (hi[1] - start[1]) / span[1]];
        let [left, top] = mask_start.map(|v| r * (2. * v - 1.));
        let [right, bottom] = mask_end.map(|v| r * (2. * v - 1.));
        let first = p.surface.batch_mut().count;
        p.projected_image(
            local,
            [left, top, right, bottom],
            p.art(v.map_image),
            [lo[0], lo[1], hi[0], hi[1]],
            backdrop.map_or(WHITE, |art| art.color),
            mask,
        );
        let batch = p.surface.batch_mut();
        if batch.count > first {
            for (i, [dx, dy]) in [[left, top], [left, bottom], [right, top], [right, bottom]]
                .into_iter()
                .enumerate()
            {
                let vertex = first * 4 + i;
                let uv = rotate(dx, dy).map(|offset| (0.5 + offset / (2. * r)) as f32);
                if batch.mask_uv[vertex * 2..vertex * 2 + 2] != uv {
                    batch.mask_uv[vertex * 2..vertex * 2 + 2].copy_from_slice(&uv);
                    batch.start = batch.start.min(vertex);
                    batch.end = batch.end.max(vertex + 1);
                }
            }
        }
    }
    if !large {
        // Both authored meshes point up. Their centre is the player's location in the texture.
        let mut has_pointer = false;
        for key in ["PlayerDirectionSmall", "PlayerFOVSmall"] {
            if let Some(art) = layout.named(key).filter(|w| p.mesh_art(&w.mesh) != 0) {
                p.image(rect, p.mesh_art(&art.mesh), UV, art.color, mask);
                has_pointer = true;
            }
        }
        if !has_pointer {
            p.solid([x - 2., y - 7., 4., 11.], WHITE);
        }
    }
    let visible = v.contacts.iter().filter(|c| c.icon != POST_CONTACT).filter_map(|c| {
        let uv = point(c.map, f);
        let dx = (uv[0] - center[0]) * 2. / span[0];
        let dy = (uv[1] - center[1]) * 2. / span[1];
        let scale = if c.icon_scale.is_finite() && c.icon_scale > 0. {
            f64::from(c.icon_scale).clamp(0.25, 4.)
        } else {
            1.
        };
        let half = 5. * scale;
        (dx.hypot(dy) * r <= r - half).then_some((c, r * dx, r * dy, half))
    });
    for (c, dx, dy, half) in visible.take(128) {
        let color = if c.team == 0 { NEUTRAL_GREY } else { team_color(c.team == v.team) };
        let texture = p.art(c.icon);
        if let Some(yaw) = c.yaw.filter(|_| texture != 0) {
            // The arrow points up at rest. Turn it on the chart, which already
            // follows the viewer on the small map and stays north-up on the large one.
            let angle = std::f64::consts::PI - f64::from(yaw.angle_at(f));
            let face = rotate_z(translate(local, dx, dy, 0.), angle);
            p.projected_image(face, [-half, -half, half, half], texture, UV, color, 0);
            continue;
        }
        let [dx, dy] = rotate(dx, dy);
        let (u, w) = (x + dx, y + dy);
        if texture != 0 {
            p.image([u - half, w - half, 2. * half, 2. * half], texture, UV, color, 0);
        } else {
            p.solid([u - 2., w - 2., 4., 4.], color);
        }
    }
    // Command posts with the definition's command-post picture in their team's colour (white
    // while nobody holds one); a post out of range rests on the rim.
    let post_art = layout
        .named("player1mapkey_CPIcon")
        .map_or("", |w| w.bitmap.as_str());
    // Once per second, blend to the attacking team's colour and back over
    // the first quarter second. All posts share the same battle clock.
    let phase = (f64::from(v.tick % 60) + f64::from(f)) / 60.;
    let pulse = (1. - (8. * phase - 1.).abs()).max(0.);
    for post in v.contacts.iter().filter(|c| c.icon == POST_CONTACT) {
        let uv = point(post.map, f);
        let [mut dx, mut dy] = [
            (uv[0] - center[0]) * 2. / span[0],
            (uv[1] - center[1]) * 2. / span[1],
        ];
        let reach = dx.hypot(dy);
        if reach > 1. {
            dx /= reach;
            dy /= reach;
        }
        let [dx, dy] = rotate(r * dx, r * dy);
        let half = 0.5 * POST_ACROSS;
        let base = if post.team == 0 { [1.; 4] } else { team_color(post.team == v.team) };
        let color = post.post_attacker.map_or(base, |team| {
            let taking = team_color(team == v.team);
            std::array::from_fn(|i| base[i] + pulse * (taking[i] - base[i]))
        });
        p.icon([x + dx - half, y + dy - half, 2. * half, 2. * half], post_art, color);
        if let Some(number) = post.post_number.filter(|_| large) {
            let setting = Setting { font: "gamefont_small", align: 2, valign: 1, shadow: true, scale: 0.8, spacing: 0. };
            p.set_line(setting, [x + dx, y + dy - half], [0.; 2], WHITE, format_args!("{number}"));
        }
    }
    // The mission script's markers, sized as the script set them (the plane's 10 units at
    // size 1, INFERRED), in their own colour. Out of range they are not shown, but for the zone
    // the player is taking a flag to, which rests on the rim.
    for marker in v.markers.iter().filter(|m| !m.icon.is_empty()) {
        let uv = point(marker.map, f);
        let mut dx = (uv[0] - center[0]) * 2. / span[0];
        let mut dy = (uv[1] - center[1]) * 2. / span[1];
        let reach = dx.hypot(dy) * r;
        if reach > r - 5. {
            if !marker.goal {
                continue;
            }
            dx *= (r - 5.) / reach;
            dy *= (r - 5.) / reach;
        }
        let [dx, dy] = rotate(r * dx, r * dy);
        let half = 5. * f64::from(marker.size);
        p.icon([x + dx - half, y + dy - half, 2. * half, 2. * half], marker.icon, marker.color.map(f64::from));
    }
    // Each flag under its class's small-map picture, at its own place or its carrier's; a
    // neutral flag in white. Out of range it is not shown.
    for flag in v.flags.iter().filter(|g| !g.icon.is_empty()) {
        let uv = point(flag.map, f);
        let dx = (uv[0] - center[0]) * 2. / span[0];
        let dy = (uv[1] - center[1]) * 2. / span[1];
        if dx.hypot(dy) * r > r - 5. {
            continue;
        }
        let [dx, dy] = rotate(r * dx, r * dy);
        let half = 5. * f64::from(flag.icon_scale);
        let color = if flag.team == 0 { WHITE } else { team_color(flag.team == v.team) };
        p.icon([x + dx - half, y + dy - half, 2. * half, 2. * half], flag.icon, color);
    }
    if large {
        if let Some([u, v]) = player {
            let [a, b] = [2. * u - 1., 2. * v - 1.];
            let shrink = r.min((r - 13.) / a.hypot(b).max(1e-6));
            let [dx, dy] = [a * shrink, b * shrink];
            let local = rotate_z(translate(local, dx, dy, 0.), -bearing);
            let pointer = layout.named("PlayerFOVLarge").map_or(0, |w| p.mesh_art(&w.mesh));
            let yellow = [1., 0.9, 0.1, 1.];
            if pointer != 0 {
                p.projected_image(local, [-24., -24., 24., 24.], pointer, UV, yellow, 0);
            }
            let solid = p.surface.solid_texture();
            p.projected_image(local, [-2., -11., 2., 0.], solid, UV, yellow, 0);
            p.projected_image(local, [-4., -4., 4., 4.], solid, UV, yellow, 0);
        }
        if let Some(north) = layout.named("NorthLarge") {
            p.icon([x - 9., y - r - 8., 18., 16.], &north.bitmap, north.color);
        }
    } else if let Some(north) = layout.named("NorthSmall") {
        let [dx, dy] = [north.at[0] - x, north.at[1] - y];
        p.projected_image(
            local,
            [dx - 6., dy - 5., dx + 6., dy + 5.],
            p.art(&north.bitmap),
            UV,
            north.color,
            0,
        );
    }
    Some(rect)
}

/// The game's PC text "Shield", the line under a shielded target's bar.
const SHIELD_NAME: &str = "66049aa8";

/// The bar colour of a target of no team, and of a target the reticle has left while its panel
/// fades: the HUD's own light text colour, as the game's frames show it.
const NEUTRAL: Color = [192. / 255., 224. / 255., 224. / 255., 1.];

/// A text widget's colour at `opacity` of its own alpha.
fn faded(color: Color, opacity: f32) -> Color {
    [color[0], color[1], color[2], color[3] * f64::from(opacity.clamp(0., 1.))]
}

/// Only a previously absent panel fades in. Health changes and a new target
/// under the reticle update immediately, as do locks and the first battle frame.
#[derive(Clone, Copy, Debug, Default)]
enum TargetPanel {
    #[default]
    Steady,
    Hidden,
    Entering(u32),
    Leaving(f32),
}

impl TargetPanel {
    fn opacity(&mut self, fading: Option<f32>, tick: u32, f: f32) -> f32 {
        if matches!(self, Self::Hidden) && fading.is_none() {
            *self = Self::Entering(tick);
        }
        let strength = match *self {
            Self::Entering(start) if start <= tick => 0.75 + 0.25 * ease(age_ticks(start, tick, f) / 6.),
            Self::Leaving(start) if fading.is_some() => start,
            _ => 1.,
        };
        if let Some(left) = fading {
            // A fleeting contact can disappear during arrival. Fade from that
            // strength without brightening again or extending the client's timer.
            *self = Self::Leaving(strength);
            return strength * left;
        }
        if strength >= 1. {
            *self = Self::Steady;
        }
        strength
    }
}

/// How far a lock's corners stand from the target's centre and how large each is drawn, in the
/// authored corner's sizes. A flying craft and a ship's gun go by the distance from 200 m to 1.7 km;
/// everyone else by the target's own distances.
fn bracket_scale(range: f64, ship: bool, person: bool) -> (f64, f64) {
    if ship {
        let far = ((range - 200.) / 1500.).clamp(0., 1.);
        let stand = 1.5 + (0.1 - 1.5) * far;
        (stand, stand.clamp(0.9, 1.4))
    } else {
        (3. * (1. - mark_distance(range, person)), 1.2)
    }
}

/// Where a target stands between the distances its marks are largest and smallest at: 20 m and
/// 100 m for a vehicle, craft or gun, nought and 15 m for a soldier, hero or droideka.
fn mark_distance(range: f64, person: bool) -> f64 {
    let (near, far) = if person { (0., 15.) } else { (20., 100.) };
    ((range - near) / (far - near)).clamp(0., 1.)
}

/// A soldier's, hero's or droideka's lock marks do not show from this far (metres).
const PERSON_MARKS: f32 = 500.;

/// The target's name and health at the top centre. A shielded target's bar gives its shield, with
/// the "Shield" line under it. Once the reticle has left the target the panel keeps its last name
/// and bar, the bar in the neutral colour, and fades out.
fn target_info(p: &mut Painter<'_>, t: &Target<'_>, team: u8, f: f32, opacity: f32) {
    if opacity <= 0. {
        return;
    }
    let first = p.surface.batch_mut().count;
    let layout = &p.catalog.layout;
    if let Some(w) = layout.binding("text", "player1.weapon1.target.className") {
        p.place(w.pin);
        let color = faded(w.color, opacity);
        let name = t.name.resolve(p.catalog);
        if !super::paint::native_caption(p, w, Some(color), format_args!("{name}"), None, &mut None) {
            p.game_label(w, w.at, color, t.name);
        }
    }
    if t.shielded {
        if let Some(w) = layout.binding("text", "player1.weapon1.target.shieldName") {
            p.place(w.pin);
            p.game_label(w, w.at, faded(w.color, opacity), Caption::Key(SHIELD_NAME));
        }
    }
    if let Some(health) = t.health {
        let color = if t.fading.is_some() { NEUTRAL } else { target_color(t, team) };
        faded_gauge(p, "player1.weapon1.target.healthFraction", health, f, Some(color), opacity);
    }
    p.mark_instrument(first, Instrument::Target);
}

/// The other team's colour, the player's own, or the neutral one for a target of no team.
/// A target that carries its alliance relation colours by it, so an allied locals team
/// takes the friendly colour though its number is not the player's.
fn side_color(of: u8, team: u8) -> Color {
    if of == 0 { NEUTRAL } else { team_color(of == team) }
}

fn target_color(t: &Target<'_>, team: u8) -> Color {
    match t.relation {
        super::AimRelation::Friendly => team_color(true),
        super::AimRelation::Enemy => team_color(false),
        super::AimRelation::Neutral => NEUTRAL,
        super::AimRelation::None => side_color(t.team, team),
    }
}

/// Whether a target's lock corners take the friendly tint: by its alliance relation
/// where it carries one, else by team number.
fn friendly_target(t: &Target<'_>, team: u8) -> bool {
    match t.relation {
        super::AimRelation::Friendly => true,
        super::AimRelation::Enemy | super::AimRelation::Neutral => false,
        super::AimRelation::None => t.team == team,
    }
}

/// The lock-on group at the lower right, in a craft or at a ship's gun: what is locked, who flies
/// it, its health (or its shield while that is up), its distance in metres, an arrow when it lies
/// well above or below, and a badge while it carries a flag.
fn lock_panel(p: &mut Painter<'_>, t: &Target<'_>, team: u8, (tick, f): (u32, f32), heading: &mut Pulse) {
    let first = p.surface.batch_mut().count;
    let layout = &p.catalog.layout;
    if let Some(w) = layout.binding("text", "player1.lockOnClassName") {
        p.place(w.pin);
        p.game_label(w, w.at, w.color, t.name);
    }
    if !t.pilot.resolve(p.catalog).is_empty() {
        if let Some(w) = layout.binding("text", "player1.lockOnName") {
            p.place(w.pin);
            p.game_label(w, w.at, w.color, t.pilot);
        }
    }
    let side = target_color(t, team);
    if let Some(health) = t.health {
        faded_gauge(p, "player1.lockOnHealthFraction", health, f, Some(side), 1.);
    }
    if let Some((w, metres)) = layout.binding("text", "player1.lockOnDistance").zip(t.distance) {
        p.place(w.pin);
        p.game_text(w, w.at, w.color, format_args!("{metres:.0}"));
    }
    if t.flag {
        if let Some(w) = layout.named("player1lockon.flag") {
            p.place(w.pin);
            p.icon(w.rect, &w.bitmap, w.color);
        }
    }
    let arrow = layout.named("player1lockon.directionIconGroup").zip(layout.named("player1lockon.directionIcon"));
    match (t.above, arrow) {
        (Some(above), Some((group, w))) => {
            let mix = heading.mix(group.pulse, None, tick, f, group.change_rate);
            let color = pulsed(group, [side[0], side[1], side[2], w.color[3]], mix);
            p.place(w.pin);
            let [hw, hh] = [w.rect[2], w.rect[3]].map(|v| v.abs() / 2.);
            let turn = if above { 0. } else { std::f64::consts::PI };
            let local = rotate_z(translate(p.matrix, w.at[0], w.at[1], 0.), turn);
            p.projected_image(local, [-hw, -hh, hw, hh], p.art(&w.bitmap), UV, color, 0);
        }
        _ => heading.hide(tick),
    }
    p.mark_instrument(first, Instrument::Target);
}

/// Each launcher's mark on its way to a lock: it closes to half its size over the first half of
/// the time, turns half a circle over the second, and goes red once the lock is complete.
fn homing_marks(p: &mut Painter<'_>, homing: &[Option<super::Homing>; 2]) {
    for (mark, name) in homing.iter().zip(["player1weapon1lockon", "player1weapon2lockon"]) {
        let layout = &p.catalog.layout;
        let Some(mark) = mark else { continue };
        let Some(w) = layout.named(name).and_then(|group| layout.child(group, "Model3D")) else { continue };
        let progress = f64::from(mark.progress.clamp(0., 1.));
        let grow = 1. - progress.min(0.5);
        let turn = (progress - 0.5).max(0.) * std::f64::consts::TAU;
        let color = layout.color(&w.tint, progress, w.color);
        p.place(CENTRE);
        let at = p.viewport_point(mark.at.map(f64::from));
        p.model_posed(&w.mesh, at, w.scale, color, grow, turn);
    }
}

/// The warning that a homing missile is after the player's craft or gun, with the missile's
/// distance: it fades in, pulses while the missile follows and fades out once it does not.
#[derive(Clone, Copy, Debug, Default)]
struct MissileWarning {
    since: Option<u32>,
    lost: Option<(u32, f32)>,
    pulse: Pulse,
}

impl MissileWarning {
    fn draw(&mut self, p: &mut Painter<'_>, missile: Option<f32>, tick: u32, f: f32) {
        let layout = &p.catalog.layout;
        let Some(line) = layout.binding("text", "player1.missileLock") else { return };
        let seconds = |from: u32| f64::from(age_ticks(from.min(tick), tick, f)) / 60.;
        let part = |age: f64, whole: f64| if whole > 0. { (age / whole).clamp(0., 1.) } else { 1. };
        let (metres, opacity) = if let Some(metres) = missile {
            let since = *self.since.get_or_insert(tick);
            self.lost = Some((tick, metres));
            (metres, part(seconds(since), line.fade[0]))
        } else {
            self.since = None;
            let Some((at, metres)) = self.lost else { return };
            let left = 1. - part(seconds(at), line.fade[2]);
            if left <= 0. {
                self.lost = None;
                self.pulse.hide(tick);
                return;
            }
            (metres, left)
        };
        let mix = self.pulse.mix(line.pulse, None, tick, f, line.change_rate);
        let ink = |w: &Widget| faded(pulsed(w, w.color, mix), opacity as f32);
        p.place(line.pin);
        p.game_label(line, line.at, ink(line), Caption::Key(&line.text));
        if let Some(w) = layout.binding("text", "player1.missileLockDistance") {
            p.place(w.pin);
            p.game_text(w, w.at, ink(w), format_args!("{metres:.0}"));
        }
    }
}

/// The four corners of a lock around the target on the screen, or the arrow towards it.
fn lock_marks(p: &mut Painter<'_>, t: &Target<'_>, team: u8, (tick, f): (u32, f32), flying: bool, ship: bool) {
    if t.person && t.range >= PERSON_MARKS {
        return;
    }
    let layout = &p.catalog.layout;
    let bearing = t.bearing.filter(|_| !p.surface.batch_mut().track_anchors);
    let covered = bearing.is_some_and(|b| b.covered);
    if let Some(at) = bearing.and_then(|b| b.arrow(flying)) {
        lock_arrow(p, at, covered, t, team);
        return;
    }
    let Some(bounds) = t.bracket else {
        return;
    };
    let hidden = layout.named("LockedOnScreenBehind").filter(|art| covered && p.art(&art.bitmap) != 0);
    let covered = hidden.is_some();
    let Some(art) = hidden.or_else(|| layout.named("LockedOnScreen").filter(|art| p.art(&art.bitmap) != 0)) else {
        return;
    };
    p.place(CENTRE);
    let [left, top, right, bottom] = bounds.map(|s| f64::from(s.at(f)));
    if right <= left || bottom <= top || left >= 1. || top >= 1. || right <= 0. || bottom <= 0. {
        return;
    }
    // Both eyes of a headset place the corners from the target's own bounds. On a screen their
    // size is the game's: it follows the distance alone, so a far target's lock stays easy to see.
    let tracked = p.surface.batch_mut().track_anchors;
    let [w0, h0] = [art.rect[2].abs(), art.rect[3].abs()];
    let (l, t0, r, b, w, h);
    if tracked {
        [l, t0] = p.viewport_point([left.max(0.), top.max(0.)]);
        [r, b] = p.viewport_point([right.min(1.), bottom.min(1.)]);
        (w, h) = (w0.min((r - l) / 2.), h0.min((b - t0) / 2.));
    } else {
        let (stand, corner) = bracket_scale(f64::from(t.range), ship, t.person);
        let [x, y] = p.viewport_point([(left + right) / 2., (top + bottom) / 2.]);
        (w, h) = (w0 * corner, h0 * corner);
        (l, r) = (x - w0 * stand - w, x + w0 * stand + w);
        (t0, b) = (y - h0 * stand - h, y + h0 * stand + h);
    }
    // The game tints the corners blue around a friendly target.
    let tint = if friendly_target(t, team) {
        [0., 0., 1., art.color[3]]
    } else {
        art.color
    };
    // They pulse once a second: to white and back, or to a dark grey while the target is behind cover.
    let beat = (f64::from(tick % 60) + f64::from(f)) / 60.;
    let own = (beat - 0.5).abs() * 2.;
    let peak = if covered { 64. / 255. } else { 1. };
    let alpha = if covered { 1. } else { tint[3] };
    let tint = std::array::from_fn(|i| if i < 3 { tint[i] * own + peak * (1. - own) } else { alpha });
    let first = p.surface.batch_mut().count;
    for (x, dx) in [(l, 1.), (r, -1.)] {
        for (y, dy) in [(t0, 1.), (b, -1.)] {
            let [u0, v0, u1, v1] = art.uv;
            let (u0, u1) = if dx > 0. { (u0, u1) } else { (u1, u0) };
            let (v0, v1) = if dy > 0. { (v0, v1) } else { (v1, v0) };
            // Enhanced: a corner that shows its whole picture is drawn from its sharp picture.
            let whole = (u1 - u0).abs() == 1. && (v1 - v0).abs() == 1.;
            let texture = match if whole { p.sharp_art(&art.bitmap, w, h) } else { 0 } {
                0 => p.art(&art.bitmap),
                sharp => sharp,
            };
            p.image(
                [x.min(x + dx * w), y.min(y + dy * h), w, h],
                texture,
                [u0, v0, u1, v1],
                tint,
                0,
            );
        }
    }
    p.surface.batch_mut().mark(first, Anchor::Bracket([
        (art.rect[2] * p.matrix[0]).abs() / PLANE[0],
        (art.rect[3] * p.matrix[5]).abs() / PLANE[1],
    ]));
}

/// The arrow at the edge of the screen towards a locked target the view does not hold: solid, or
/// the outlined one while the target is behind cover. It turns towards the target as the game
/// turns it: by the shares of the screen's width and height, whatever the screen's shape.
fn lock_arrow(p: &mut Painter<'_>, [x, y]: [f64; 2], covered: bool, t: &Target<'_>, team: u8) {
    let layout = &p.catalog.layout;
    let hidden = layout.named("LockedOffScreenBehind").filter(|art| covered && p.art(&art.bitmap) != 0);
    let Some(art) = hidden.or_else(|| layout.named("LockedOffScreen").filter(|art| p.art(&art.bitmap) != 0)) else {
        return;
    };
    p.place(CENTRE);
    let [px, py] = p.viewport_point([(x + 1.) / 2., (y + 1.) / 2.]);
    // A little smaller for a far target.
    let scale = 1.6 - 0.2 * mark_distance(f64::from(t.range), t.person);
    let [hw, hh] = [art.rect[2], art.rect[3]].map(|v| v.abs() * scale / 2.);
    let tint = if friendly_target(t, team) { [0., 0., 1., art.color[3]] } else { art.color };
    let local = rotate_z(translate(p.matrix, px, py, 0.), x.atan2(-y));
    p.projected_image(local, [-hw, -hh, hw, hh], p.art(&art.bitmap), UV, tint, 0);
}

/// Glyphs one kill message or notice may hold: two player names at their longest and the
/// game's wording.
const MESSAGE_GLYPHS: usize = 96;
/// Glyphs one chat line may hold: a speaker's name and the longest text a server passes on.
const CHAT_GLYPHS: usize = 320;
/// The 2005 game's chat colour: every line it lists, and the entry line when speaking to all.
const CHAT: Color = [223. / 255., 223. / 255., 32. / 255., 1.];
/// The entry line when speaking to the team.
const CHAT_TEAM: Color = [32. / 255., 223. / 255., 32. / 255., 1.];
/// The entry line's font.
const ENTRY_FONT: &str = "gamefont_small";
/// The game's text ids of "Say:", "Say Team:" and the server's own name.
const SAY: &str = "3dfa66f3";
const SAY_TEAM: &str = "aebd5182";
const ADMIN: &str = "10e2f4e1";
/// Where the entry line's text starts, down from the top of the screen on the plane, and the
/// opacity of the strip behind it (160 of 255).
const CHAT_TOP: f64 = 3.;
const STRIP_ALPHA: f64 = 160. / 255.;

pub(super) struct MessageList<'a> {
    pub tick: u32,
    pub player: u32,
    pub team: u8,
    pub mode: Mode,
    pub events: &'a [Event<'a>],
    /// The players' chat lines stay longer than the list's own time.
    pub long_chat: bool,
}

impl MessageList<'_> {
    /// The tick a line's time in the list runs out. The longer chat duration moves only a
    /// player's line; `until_tick` still says when the line joined the list.
    fn until(&self, e: &Event<'_>) -> u32 {
        let more = match e.message {
            Message::Chat { sender: Some(_), .. } if self.long_chat => LONG_CHAT_TICKS - MESSAGE_TICKS,
            _ => 0,
        };
        e.until_tick.saturating_add(more)
    }
}

/// How long a player's chat line stays in the list with the longer chat duration.
const LONG_CHAT_TICKS: u32 = crate::chat::LONG_CHAT_SECONDS * 60;

/// The chat's own rows and the part of a row between them and the kill list: what the 2005 HUD
/// leaves free above its statistics, and enough there for the longest text a server passes on.
const CHAT_ROWS: usize = 6;
const CHAT_GAP: f64 = 0.25;
/// Rows clear of the other instruments that are enough for the chat to stand outside the list.
const ENOUGH_CHAT_ROWS: usize = 3;
/// The chat's share of the headset's one message panel, whose slot has no room for a second list.
const HEADSET_CHAT_ROWS: usize = 4;
/// Quads the kill list leaves for what is drawn over it: the line being typed and the warning on
/// leaving the battlefield.
const AFTER_KILLS: usize = 256;
/// Quads the chat leaves besides: the longest kill message with its shadow, and the panel.
const NEWEST_KILL: usize = 2 * MESSAGE_GLYPHS + 1;

/// The lines a [`Part`] lists.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lines {
    /// Chat, kill messages and notices together, as the 2005 game lists them.
    All,
    Chat,
    /// Kill messages and notices.
    Kills,
}

/// A part of the message list, from `first` rows under its top on at most `most` rows, each
/// `indent` in from the list's left.
struct Part {
    lines: Lines,
    first: f64,
    most: usize,
    indent: f64,
}

impl Part {
    /// The game's own list, whole.
    const LIST: Self = Self { lines: Lines::All, first: 0., most: usize::MAX, indent: 0. };
}

/// The message list, the element its text is set by, a row's height and how many rows it has:
/// the definition's `NumLines`, else as many as its rect holds.
fn message_rows<'a>(p: &Painter<'a>) -> Option<(&'a Widget, &'a Widget, f64, usize)> {
    let layout = &p.catalog.layout;
    let list = layout.binding("MultilineText", "player1.message")?;
    // The list's format element carries the font, alignment, box and default colour.
    let format = layout.child(list, "format").unwrap_or(list);
    let step = p.surface.font(super::paint::font_role(&format.font)).height * super::paint::TEXT_SCALE;
    let rows = if list.lines > 0 {
        usize::from(list.lines)
    } else {
        ((list.rect[3] / step).floor() as usize).max(1)
    };
    Some((list, format, step, rows))
}

/// Where `w`'s picture lies among elements pinned as `pin` is, turned as it draws: left, top,
/// right and bottom.
fn picture_bounds(p: &Painter<'_>, w: &Widget, pin: [f64; 2]) -> Option<[f64; 4]> {
    let rect = if w.kind == "Model3D" { p.model_rect(&w.mesh, w.at, w.scale)? } else { w.rect };
    let shift = p.pinned_apart(w.pin, pin);
    let (sin, cos) = w.turn.sin_cos();
    let mut low = [f64::MAX; 2];
    let mut high = [f64::MIN; 2];
    for [x, y] in [[0., 0.], [rect[2], 0.], [0., rect[3]], [rect[2], rect[3]]] {
        let (x, y) = (rect[0] + x - w.at[0], rect[1] + y - w.at[1]);
        let at = [w.at[0] + x * cos - y * sin + shift[0], w.at[1] + x * sin + y * cos + shift[1]];
        low = std::array::from_fn(|i| low[i].min(at[i]));
        high = std::array::from_fn(|i| high[i].max(at[i]));
    }
    Some([low[0], low[1], high[0], high[1]])
}

/// The jetpack bar's pieces, where they lie among elements pinned as the list is.
fn jetpack_bounds<'p, 'a>(p: &'p Painter<'a>, list: &'p Widget) -> impl Iterator<Item = [f64; 4]> + use<'p, 'a> {
    let layout = &p.catalog.layout;
    let fill = layout.value_bindings("BarBitmap", "player1.jetFuelFraction").next();
    fill.into_iter()
        .flat_map(|fill| std::iter::once(fill).chain(layout.siblings(fill)))
        .filter(|w| matches!(w.kind.as_str(), "BarBitmap" | "Model3D"))
        .filter_map(|w| picture_bounds(p, w, list.pin))
}

/// Whether the chat's lines step around a bar that ends at `right`: one further in than the
/// list's first quarter is not one to step around.
fn beside(list: &Widget, right: f64) -> bool {
    right < list.rect[0] + list.rect[2] / 4.
}

/// The longest run of the `rows` chat rows from `top` down that lies on none of the statistics'
/// icons, the small map or a jetpack bar the lines do not step around, shown or not: its first
/// row and row count.
fn clear_rows(p: &Painter<'_>, list: &Widget, width: f64, top: f64, step: f64, rows: usize) -> (usize, usize) {
    let layout = &p.catalog.layout;
    let icons = ["player1statspoints.icon", "player1statskills.icon"];
    let icons = icons.into_iter().filter_map(|name| layout.named(name)).filter_map(|w| picture_bounds(p, w, list.pin));
    let map = layout.named("player1map").map(|w| {
        // A post out of the map's range rests on its rim.
        let r = 0.5 * (MAP_ACROSS * w.scale[0].abs() + POST_ACROSS);
        let shift = p.pinned_apart(w.pin, list.pin);
        let [x, y] = std::array::from_fn(|i| w.at[i] + shift[i]);
        [x - r, y - r, x + r, y + r]
    });
    let mut taken = [false; CHAT_ROWS];
    for [left, head, right, foot] in icons.chain(map).chain(jetpack_bounds(p, list).filter(|b| !beside(list, b[2]))) {
        if right <= list.rect[0] || left >= list.rect[0] + width {
            continue;
        }
        for (row, taken) in taken.iter_mut().enumerate() {
            let at = top + row as f64 * step;
            // A tenth of a row is the space under its letters.
            *taken |= foot > at && head < at + 0.9 * step;
        }
    }
    let mut best = (0, 0);
    let mut run = 0;
    for (row, taken) in taken.iter().take(rows).enumerate() {
        run = if *taken { 0 } else { run + 1 };
        if run > best.1 {
            best = (row + 1 - run, run);
        }
    }
    best
}

/// The rows of the list the kills keep beside the chat, and the chat's first row and row count:
/// under the list, else above it, on the rows clear of the other instruments. A list without enough
/// of them on either side gives the chat its last rows.
fn chat_place(p: &mut Painter<'_>, list: &Widget, width: f64, step: f64, rows: usize) -> (usize, f64, usize) {
    // The foot of the line being typed.
    let entry = p.line_height(ENTRY_FONT) + 2. * CHAT_TOP;
    let top = list.rect[1];
    let chat = rows.min(CHAT_ROWS);
    let need = (chat as f64 + CHAT_GAP) * step;
    let under = (rows as f64 + CHAT_GAP, top + rows as f64 * step + need <= PLANE[1]);
    let above = (-(chat as f64) - CHAT_GAP, top - need >= entry);
    // What the chat gets of the list's own rows, a row left between.
    let own = rows.max(3) - 1;
    let shared = chat.min(own.div_ceil(2));
    for (first, fits) in [under, above] {
        let (skip, clear) = if fits { clear_rows(p, list, width, top + first * step, step, chat) } else { (0, 0) };
        if clear >= shared.min(ENOUGH_CHAT_ROWS) {
            return (rows, first + skip as f64, clear);
        }
    }
    let (room, chat) = if under.1 {
        // The rows under the list are taken.
        (own, shared)
    } else {
        let room = ((PLANE[1] - top) / step - CHAT_GAP).max(2.) as usize;
        (room, chat.min(room - 1))
    };
    let kills = rows.min(room - chat);
    (kills, kills as f64 + CHAT_GAP, chat)
}

/// How far in from the list's left its lines between `top` and `foot` clear the jetpack bar,
/// shown or not, so that they never move with the player's class.
fn jetpack_indent(p: &Painter<'_>, list: &Widget, [top, foot]: [f64; 2]) -> f64 {
    let right = jetpack_bounds(p, list)
        .filter(|&[_, head, right, end]| head < foot && end > top && beside(list, right))
        .fold(list.rect[0], |most, [_, _, right, _]| most.max(right + 4.));
    right - list.rect[0]
}

/// The kill messages, notices and chat. Classic: the game's own list, all of them on its rows.
/// Enhanced: the kill messages and notices in that list and the chat apart from them, so that no
/// number of kills takes a chat line off the screen before its time. The chat is drawn first: a
/// mod's list can be long enough to use up the frame's quads.
fn message_feeds(p: &mut Painter<'_>, v: &MessageList<'_>, f: f32, enhanced: bool) {
    if !enhanced {
        messages(p, v, Part::LIST, f, None);
        return;
    }
    let Some((list, format, step, rows)) = message_rows(p) else {
        return;
    };
    let talk = v.events.iter().any(|e| {
        matches!(e.message, Message::Chat { .. })
            && e.audience.includes(v.player, v.team)
            && v.until(e).saturating_add(MESSAGE_LEAVING_TICKS) > v.tick
    });
    let limit = p.limit;
    let mut kills = Part { lines: Lines::Kills, ..Part::LIST };
    if talk {
        p.limit = limit.saturating_sub(AFTER_KILLS + NEWEST_KILL);
        if p.surface.batch_mut().track_anchors {
            // The chat keeps the panel's top, on the same rows with kills or without, and the
            // kills take the rows it leaves.
            let chat = messages(p, v, Part { lines: Lines::Chat, most: HEADSET_CHAT_ROWS, ..Part::LIST }, f, None);
            kills.first = chat + chat.min(1.);
            kills.most = MessagePanel::ROWS - kills.first.ceil() as usize;
        } else {
            let (left, first, most) = chat_place(p, list, message_width(list, format), step, rows);
            let head = list.rect[1] + first * step;
            let indent = jetpack_indent(p, list, [head, head + most as f64 * step]);
            messages(p, v, Part { lines: Lines::Chat, first, most, indent }, f, None);
            kills.most = left;
        }
    }
    p.limit = limit.saturating_sub(AFTER_KILLS);
    messages(p, v, kills, f, None);
    p.limit = limit;
}

/// The width a message breaks at: the format's box, else the list's.
fn message_width(list: &Widget, format: &Widget) -> f64 {
    if format.text_box[0] > 0. { format.text_box[0] } else { list.rect[2] }
}

/// The chat alone on the whole list, for a menu: it shows no kill messages.
pub(super) fn chat_list(p: &mut Painter<'_>, v: &MessageList<'_>, f: f32, band: Option<f64>, enhanced: bool) {
    let lines = if enhanced { Lines::Chat } else { Lines::All };
    messages(p, v, Part { lines, ..Part::LIST }, f, band);
}

/// A part of the message list at the top left: its newest messages that fit its rows (the
/// definition's `NumLines` at most), oldest at the top, each in its own colour. A new line fades
/// in; a line past its time fades out and the lines under it then move up at the definition's
/// `ScrollSpeed`. In a part of its own a chat line too long for the rows left keeps its beginning,
/// with who said it, and ends in "..."; the game's list drops a long line's first rows instead.
/// Returns the rows taken now.
fn messages(p: &mut Painter<'_>, v: &MessageList<'_>, part: Part, f: f32, band: Option<f64>) -> f64 {
    let Some((list, format, step, rows)) = message_rows(p) else {
        return 0.;
    };
    p.place(list.pin);
    // A message longer than the format's box breaks at spaces onto the next row (TextBreak Word).
    let width = message_width(list, format) - part.indent;
    // On the statistics page wrap inside the strip left of its title, at the same glyph size.
    let width = band.map_or(width, |pixels| width.min((pixels / p.unit - 2.).max(1.)));
    let panel = p.surface.batch_mut().track_anchors.then(|| MessagePanel::new(step, width));
    let width = panel.as_ref().map_or(width, |s| s.width);
    let rows = if panel.is_some() { rows.min(MessagePanel::ROWS) } else { rows }.min(part.most);
    let [left, top] = [list.rect[0] + part.indent, list.rect[1] + part.first * step];
    let setting = Setting {
        font: &format.font,
        align: format.align,
        valign: 0,
        shadow: format.shadow,
        scale: 1.,
        spacing: super::paint::TEXT_SPACING * if panel.is_some() { 0.5 } else { 1. },
    };
    let [fade_in, _, fade_out] = format.fade;
    let speed = list.scroll;
    let now = f64::from(v.tick) + f64::from(f);
    let catalog = p.catalog;
    let labels = p.glyph_limit;
    // Producers publish the oldest first: the newest messages that fit, each with its rows,
    // the room it still takes in rows and how opaque it is.
    let mut picked = [(0usize, 0usize, 0usize, 0f64, 0f64); 64];
    let mut count = 0;
    let mut used = 0;
    for (index, e) in v.events.iter().enumerate().rev() {
        if used >= rows || count == picked.len() {
            break;
        }
        let listed = match part.lines {
            Lines::All => true,
            Lines::Chat => matches!(e.message, Message::Chat { .. }),
            Lines::Kills => !matches!(e.message, Message::Chat { .. }),
        };
        if !listed || !e.audience.includes(v.player, v.team) {
            continue;
        }
        // Seconds since the line's time ran out.
        let until = v.until(e);
        let gone = (until <= v.tick).then(|| (now - f64::from(until)) / 60.);
        if gone.is_some_and(|age| age >= fade_out && speed <= 0.) {
            continue;
        }
        let ([a, b, c, d, g], _) = message_text(catalog, v.mode, e, format.color);
        p.glyph_limit = message_glyphs(e);
        let at = Rows { at: [0.; 2], width, step, count: rows };
        let whole = p.wrapped_rows(setting, at, format_args!("{a}{b}{c}{d}{g}"));
        // A full list has dropped the oldest rows first, a long line's one at a time.
        let need = whole.min(rows - used);
        if need == 0 {
            continue;
        }
        let (room, opacity) = match gone {
            // Fading out where it stands, then giving up its rows.
            Some(age) if age < fade_out => (need as f64, 1. - age / fade_out),
            Some(age) => ((need as f64 - (age - fade_out) * speed).max(0.), 0.),
            None => {
                // Fading in from the tick it joined the list.
                let opacity = match e.until_tick.checked_sub(MESSAGE_TICKS) {
                    Some(born) if fade_in > 0. => ((now - f64::from(born)) / 60. / fade_in).clamp(0., 1.),
                    _ => 1.,
                };
                (need as f64, opacity)
            }
        };
        if room > 0. {
            let skip = if part.lines == Lines::Chat { 0 } else { whole - need };
            picked[count] = (index, need, skip, room, opacity);
            count += 1;
            used += need;
        }
    }
    if let Some(panel) = &panel {
        let mut lines = 0.;
        let mut visible = 0.;
        let mut strength = 0f64;
        for &(_, _, _, room, opacity) in picked[..count].iter().rev() {
            lines += room;
            if opacity > 0. {
                visible = lines;
                strength = strength.max(opacity);
            }
        }
        let solid = p.surface.solid_texture();
        let batch = p.surface.batch_mut();
        if batch.count + 1 < p.limit {
            panel.draw(batch, p.matrix, solid, [left, top], visible, strength);
        }
    }
    // Oldest at the top, newest at the bottom of the list. The game's own list is drawn from the
    // top; of a part the newest is drawn first, so that it is the oldest a full batch leaves out.
    let taken = picked[..count].iter().map(|line| line.3).sum();
    let from_top = part.lines == Lines::All;
    let mut row: f64 = if from_top { 0. } else { taken };
    for k in 0..count {
        let (index, need, skip, room, opacity) = picked[if from_top { count - 1 - k } else { k }];
        if !from_top {
            row -= room;
        }
        if opacity > 0. {
            let e = &v.events[index];
            let ([a, b, c, d, g], color) = message_text(catalog, v.mode, e, format.color);
            p.glyph_limit = message_glyphs(e);
            let at = Rows {
                at: [left, top + row * step],
                width,
                step,
                count: need,
            };
            let color = if panel.is_some() { MessagePanel::ink(color) } else { color };
            let color = faded(color, opacity as f32);
            p.set_wrapped_after(setting, at, skip, color, part.lines == Lines::Chat, format_args!("{a}{b}{c}{d}{g}"));
        }
        if from_top {
            row += room;
        }
    }
    p.glyph_limit = labels;
    taken
}

/// Glyphs a message may hold: a chat line is a name and up to the wire's longest text.
fn message_glyphs(e: &Event<'_>) -> usize {
    match e.message {
        Message::Chat { .. } => CHAT_GLYPHS,
        _ => MESSAGE_GLYPHS,
    }
}

/// The line the player is typing: the game's own strip along the top of the screen, above
/// the message list, with "Say:" or "Say Team:" in the channel's colour, the text after it
/// and a blinking cursor.
pub(super) fn chat_entry(p: &mut Painter<'_>, entry: &ChatEntry<'_>) {
    p.place([0.; 2]);
    let left = p
        .catalog
        .layout
        .binding("MultilineText", "player1.message")
        .map_or(0.01 * PLANE[0], |list| list.rect[0]);
    let height = p.line_height(ENTRY_FONT);
    let strip = [-3., CHAT_TOP - 3., p.window_width() + 6., height + 6.];
    let backdrop = p.art("tooltip_bg");
    if backdrop != 0 {
        p.image(strip, backdrop, UV, [1., 1., 1., STRIP_ALPHA], 0);
    } else {
        p.solid(strip, [0., 0., 0., STRIP_ALPHA]);
    }
    let (key, word, color) = if entry.team {
        (SAY_TEAM, "Say Team:", CHAT_TEAM)
    } else {
        (SAY, "Say:", CHAT)
    };
    let label = p.catalog.localized(key).map_or_else(|| caption(word), str::trim);
    let setting = Setting {
        font: ENTRY_FONT,
        align: 0,
        valign: 0,
        shadow: true,
        scale: 1.,
        spacing: super::paint::TEXT_SPACING,
    };
    let labels = p.glyph_limit;
    p.glyph_limit = CHAT_GLYPHS;
    p.set_line(setting, [left, CHAT_TOP], [0., 0.], color, format_args!("{label}"));
    let after = left + p.text_width(setting, format_args!("{label}")) + 4.;
    let cursor = if entry.cursor { "I" } else { "" };
    p.set_line(setting, [after, CHAT_TOP], [0., 0.], color, format_args!("{}{cursor}", entry.draft));
    p.glyph_limit = labels;
}

/// A message's text in five pieces (written one after another) and its colour: a notice in the
/// player's team colour, a kill in the game's own wording for the case in the list's colour, a
/// chat line as "name: text" in the game's chat colour (its team chat looks the same).
fn message_text<'a>(
    catalog: &'a bfe_render::hud_model2::catalog::Catalog,
    mode: Mode,
    e: &Event<'a>,
    color: Color,
) -> ([&'a str; 5], Color) {
    match e.message {
        Message::Notice(c) => ([c.resolve(catalog), "", "", "", ""], team_color(true)),
        Message::Chat { sender, text } => {
            let name = sender.unwrap_or_else(|| catalog.localized(ADMIN).map_or_else(|| caption("Admin"), str::trim));
            ([name, ": ", text, "", ""], CHAT)
        }
        Message::Kill {
            killer,
            victim,
            weapon,
            weapon_name,
        } => {
            // A manned kill names the killer; an unmanned one names the gun from the keys its
            // producer supplies. The wording is the game's own message for the case.
            let actor = if killer.is_empty() {
                weapon
                    .split('|')
                    .filter(|k| !k.is_empty())
                    .find_map(|k| catalog.localized(k))
                    .or_else(|| weapon_name.map(caption))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            } else {
                Some(killer)
            };
            let (kind, key) = match actor {
                Some(who) if who == victim => (1, "game.infomsg.suicide"),
                Some(_) if mode == Mode::HeroAssault => (4, "game.infomsg.defeated"),
                Some(_) => (3, "game.infomsg.killed"),
                None => (0, "game.infomsg.died"),
            };
            let key = if kind == 4 && catalog.localized(key).is_none() {
                "game.infomsg.killed"
            } else { key };
            if catalog.preferred(key).is_none() {
                let pattern = language::active().lookup(KILL_2005[kind])
                    .or_else(|| catalog.localized(key).is_none().then_some(KILL[kind]));
                if let Some(pattern) = pattern {
                    let killer = actor.unwrap_or("");
                    let (a, b, first, second) = if pattern.find("{victim}") < pattern.find("{killer}") || !pattern.contains("{killer}") {
                        ("{victim}", "{killer}", victim, killer)
                    } else {
                        ("{killer}", "{victim}", killer, victim)
                    };
                    if let Some((head, rest)) = pattern.split_once(a) {
                        return match rest.split_once(b) {
                            Some((middle, tail)) => ([head, first, middle, second, tail], color),
                            None => ([head, first, rest, "", ""], color),
                        };
                    }
                }
            }
            let localized = |key: &str| catalog.localized(key).map(str::trim);
            let (pattern, first, second) = match actor {
                Some(who) if who == victim => {
                    (localized("game.infomsg.suicide").unwrap_or("%s"), victim, "")
                }
                Some(who) => {
                    let killed = localized("game.infomsg.killed");
                    let wording = if mode == Mode::HeroAssault {
                        localized("game.infomsg.defeated").or(killed)
                    } else {
                        killed
                    };
                    (wording.unwrap_or("%s %s"), who, victim)
                }
                None => (localized("game.infomsg.died").unwrap_or("%s"), victim, ""),
            };
            let (head, rest) = pattern.split_once("%s").unwrap_or(("", pattern));
            let (middle, tail) = rest.split_once("%s").unwrap_or((rest, ""));
            let second = if rest.contains("%s") { second } else { "" };
            ([head, first, middle, second, tail], color)
        }
    }
}

/// Reserve one line under the radar only when this player sees the objective clock.
fn timer(p: &mut Painter<'_>, v: &BattleView<'_>) -> f64 {
    let Some(timer) = v
        .timers
        .iter()
        .find(|t| t.audience.includes(v.player, v.team))
    else {
        return 0.;
    };
    let Some(w) = p.catalog.layout.binding("text", "objectivetimer") else {
        return 0.;
    };
    let left = timer.due.saturating_sub(v.tick).div_ceil(60);
    p.place(w.pin);
    p.game_text(w, w.at, w.color, format_args!("{}", Clock(left)));
    p.line_height(&w.font)
}

/// The game's Victory in and Defeat in groups: the words and, in the group's own colour, the whole
/// seconds left before the side that holds every post wins. A counter that has run out stays at 0:00
/// until the match is over.
fn end_timer(p: &mut Painter<'_>, v: &BattleView<'_>, row: f64) {
    let Some(timer) = v.end_timer else { return };
    let layout = &p.catalog.layout;
    let Some(clock) = layout.binding("text", if timer.victory { "victorytimer" } else { "defeattimer" }) else { return };
    p.place(clock.pin);
    let below = |[x, y]: [f64; 2]| [x, y + row];
    for words in layout.siblings(clock).filter(|w| !w.text.is_empty()) {
        p.game_label(words, below(words.at), words.color, Caption::Key(&words.text));
    }
    p.game_text(clock, below(clock.at), clock.color, format_args!("{}", Clock(timer.due.saturating_sub(v.tick) / 60)));
}

/// Seconds as the game's definition of the mission clocks formats them (`NumberToTime`
/// "%m:%02s"): whole minutes without a leading zero, then two-digit seconds.
struct Clock(u32);

impl std::fmt::Display for Clock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{:02}", self.0 / 60, self.0 % 60)
    }
}

#[cfg(test)]
mod clock_tests {
    #[test]
    fn a_mission_clock_has_no_leading_zero_on_its_minutes() {
        let text = |seconds| super::Clock(seconds).to_string();
        assert_eq!([text(187), text(42), text(0), text(725)], ["3:07", "0:42", "0:00", "12:05"]);
    }
}

#[cfg(test)]
mod flag_fade_tests {
    use super::switched;

    #[test]
    fn a_flag_mark_fades_in_and_out_over_its_definition_times() {
        let fade = [0.5, 0., 0.2];
        assert_eq!([0., 0.25, 0.5, 2.].map(|age| switched(fade, true, age)), [0., 0.5, 1., 1.]);
        assert_eq!([0., 0.1, 0.2, 1.].map(|age| switched(fade, false, age)), [1., 0.5, 0., 0.]);
        assert_eq!((switched([0.; 3], true, 0.), switched([0.; 3], false, 0.)), (1., 0.));
    }
}

#[cfg(test)]
mod arrival_tests {
    use super::*;

    #[test]
    fn equipment_settles_without_hiding_the_model_or_changing_its_final_tint() {
        let scale = [-1., 2.];
        let tint = [0.8, 0.7, 0.6, 0.5];
        let at = |age| equip_model(age, scale, tint);
        let (small, dim) = at(Some(0.));
        let (mid, bright) = at(Some(age_ticks(10, 13, 0.5)));
        assert!(small[0] < 0. && small[1] < mid[1] && mid[1] < scale[1]);
        assert!(dim[3] > 0. && dim[3] < bright[3] && bright[3] < tint[3]);
        assert_eq!(at(Some(8.)), (scale, tint));
        assert_eq!(at(None), (scale, tint));
        assert_eq!(age_ticks(10, 10, f32::NAN), 0.);
    }

    #[test]
    fn a_short_contact_leaves_from_its_arrival_strength() {
        let mut panel = TargetPanel::Hidden;
        let first = panel.opacity(None, 9, 0.);
        let halfway = panel.opacity(None, 12, 0.);
        assert!(first >= 0.75 && first < halfway && halfway < 1.);
        assert_eq!(panel.opacity(Some(1.), 12, 0.), halfway);
        assert_eq!(panel.opacity(Some(0.5), 42, 0.), halfway * 0.5);
        assert_eq!(panel.opacity(None, 43, 0.), 1.);
    }
}
