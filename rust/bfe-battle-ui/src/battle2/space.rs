use super::paint::Painter;
use super::playing::{equipment, fade, gauge, team_color, weapon_rings, CENTRE};
use super::{Caption, Gauge, GroundSeat, Occupant, Vehicle};

/// The seat-change hint is stored under a numeric localization key.
/// Read its text from the prepared HUD.
pub const SWITCH_SEATS: &str = "47ea53d7";
/// Localization key for boarding a vehicle on foot.
pub const ENTER_VEHICLE: &str = "7f5dc765";
/// Localization key for operating a turret on foot.
pub const ENTER_TURRET: &str = "053d95e9";
/// Localization key for changing unit at a command post his team holds (the Enter/Use key).
pub const CHANGE_UNIT: &str = "b946b816";

pub(super) fn flight(
    p: &mut Painter<'_>,
    seat: &Vehicle<'_>,
    tick: u32,
    f: f32,
    overheat: &mut super::playing::Pulse,
    rings: Option<([f64; 2], [f64; 2])>,
) {
    use bfe_render::interface::Instrument;
    let first = p.surface.batch_mut().count;
    gauge(p, "player1.vehicle.healthFraction", seat.hull, f, None);
    if let Some(energy) = seat.boost {
        gauge(p, "player1.energyFraction", energy, f, None);
    }
    p.mark_instrument(first, Instrument::Health);
    equipment(p, &seat.slots, tick, f);
    // Ground seats already drew their rings with the reticle in playing::draw.
    if let Some((offset, pivot)) = rings.filter(|_| seat.ground.is_none()) {
        p.place(CENTRE);
        weapon_rings(p, &seat.slots, tick, f, offset, overheat, Some(pivot));
    }
    // Take-off, landing and seat-change texts are control hints (`super::tips`).
    if let Some(ground) = seat.ground {
        p.instrument(Instrument::Seating, |p| seating(p, &ground, tick, f));
    }
}

/// The control hint on the tooltip strip at `opacity`, in the game's PC words. The take-off
/// hint names the player's own take-off key where he has bound another than the game's.
pub(super) fn hint(p: &mut Painter<'_>, slot: usize, opacity: f32, takeoff_key: &str, hints: &[String]) {
    if let Some(text) = hints.get(slot).filter(|t| !t.is_empty()) {
        return strip(p, opacity, format_args!("{text}"));
    }
    let text = Caption::Key(super::tips::DEFS[slot].text).resolve(p.catalog);
    if slot == super::tips::slot::TAKE_OFF && !takeoff_key.is_empty() {
        let bound = super::tips::bind(text, &[takeoff_key.to_owned()]);
        strip(p, opacity, format_args!("{bound}"));
    } else {
        strip(p, opacity, format_args!("{text}"));
    }
}

/// How far the seating group shows `since` the given tick, by its fade times (in 0.25 s, held
/// 4 s, out 0.25 s in the game's definition).
fn shown(p: &Painter<'_>, since: u32, tick: u32, f: f32) -> f64 {
    let Some(group) = p.catalog.layout.named("player1vehicleseatinggroup") else {
        return 0.;
    };
    let Some(ticks) = tick.checked_sub(since) else {
        return 0.;
    };
    let fraction = if f.is_finite() { f.clamp(0., 1.) } else { 0. };
    let age = (f64::from(ticks) + f64::from(fraction)) / 60.;
    fade(group, age).clamp(0., 1.)
}

/// The game's seating chart (`player1vehicleseating`): one row per seat, seat 0 lowest at the
/// widget's place and each next seat above it by the row below's text height, as the 2005
/// game's frames show; each row in its occupant's look (the player himself, another player, a
/// bot) with the occupant's name, or the empty seat's look with the seat's position. Shown when
/// the player takes a seat, by the group's fade times.
fn seating(p: &mut Painter<'_>, ground: &GroundSeat<'_>, tick: u32, f: f32) {
    let opacity = shown(p, ground.seated_at, tick, f);
    if opacity <= 0. {
        return;
    }
    let catalog = p.catalog;
    let layout = &catalog.layout;
    let Some(list) = layout.named("player1vehicleseating") else {
        return;
    };
    p.place(list.pin);
    let mut y = list.at[1];
    for row in ground.seats {
        let (icon, text) = match row.occupant {
            Occupant::Empty => ("Empty", "EmptyText"),
            Occupant::Own => ("self", "SelfText"),
            Occupant::Player => ("Player", "PlayerText"),
            Occupant::Ai => ("AI", "AIText"),
        };
        if let Some(w) = layout.child(list, icon) {
            let mut color = w.color;
            color[3] *= opacity;
            p.model(&w.mesh, [w.at[0], y], w.scale, color);
        }
        let Some(w) = layout.child(list, text) else {
            continue;
        };
        let caption = if row.occupant == Occupant::Empty { row.position } else { row.name };
        let mut color = w.color;
        color[3] *= opacity;
        let value = caption.resolve(catalog);
        // Each row is centred on its line; the next seat's row stands one line higher.
        p.game_line(w, [w.at[0], y], [0., 0.], 2, color, format_args!("{value}"));
        y -= p.line_height(&w.font);
    }
}

/// The game's control hints use the tooltip strip at the bottom centre.
pub(super) fn tooltip(p: &mut Painter<'_>, prompt: super::Caption<'_>, hints: &[String], change_unit: &str) {
    let text = match prompt {
        Caption::Key(CHANGE_UNIT) if !change_unit.is_empty() => Some(change_unit),
        Caption::Key(ENTER_VEHICLE) => hints.get(super::tips::slot::ENTER_VEHICLE).map(String::as_str),
        Caption::Key(ENTER_TURRET) => hints.get(super::tips::slot::ENTER_TURRET).map(String::as_str),
        _ => None,
    }.filter(|text| !text.is_empty()).unwrap_or_else(|| prompt.resolve(p.catalog));
    strip(p, 1., format_args!("{text}"));
}

/// A line of our own wording on the strip.
pub(super) fn instruction(p: &mut Painter<'_>, text: &str, opacity: f32) {
    strip(p, opacity, format_args!("{text}"));
}

/// The strip and its text at `opacity` of their own alpha.
fn strip(p: &mut Painter<'_>, opacity: f32, text: std::fmt::Arguments<'_>) {
    let Some(w) = p.catalog.layout.binding("text", "player1.tooltips") else {
        return;
    };
    let alpha = f64::from(opacity.clamp(0., 1.));
    p.place(w.pin);
    let layout = &p.catalog.layout;
    let mut color = w.color;
    color[3] *= alpha;
    // Hints can contain a full sentence and use a larger glyph limit than labels.
    let labels = p.glyph_limit;
    p.glyph_limit = TOOLTIP_GLYPHS;
    if let Some(strip) = layout.parent(w).filter(|b| b.kind == "BorderedBox") {
        let mut background = strip.color;
        background[3] *= alpha;
        if let Some(rows) = p.catalog.tooltip_rows.filter(|_| p.surface.batch_mut().track_anchors) {
            headset_hint(p, &strip.bitmap, rows, background, color, text);
            p.glyph_limit = labels;
            return;
        }
        // A translation too long even so gets a taller box, upwards, with its lines centred in it.
        let english = bfe_render::hud_model2::language::active().code() == "en";
        let mut fit = None;
        if !english && w.word_break && w.text_box[0] > 0. && !super::paint::native_caption(p, w, None, text, Some(w.text_box[0]), &mut fit) {
            let (setting, rows, rect) = grown(p, w, strip.rect, text);
            p.bordered_at(strip, rect, background);
            p.set_wrapped(setting, rows, color, text);
            p.glyph_limit = labels;
            return;
        }
        p.bordered(strip, background);
        // Only the standard bordered strip reserves this much vertical space.
        // Standalone or custom text widgets keep their authored font and layout.
        if super::paint::native_caption(p, w, Some(color), text, Some(w.text_box[0]), &mut fit) {
            p.glyph_limit = labels;
            return;
        }
    }
    p.game_text(w, w.at, color, text);
    p.glyph_limit = labels;
}

/// The lines of a hint in the strip's own font, and `rect` made tall enough for them.
fn grown<'a>(
    p: &mut Painter<'_>, w: &'a bfe_render::hud_model2::Widget, rect: [f64; 4], text: std::fmt::Arguments<'_>,
) -> (super::paint::Setting<'a>, super::paint::Rows, [f64; 4]) {
    use super::paint::{Rows, Setting, TEXT_SPACING};
    let setting = Setting { font: &w.font, align: w.align, valign: 0, shadow: w.shadow, scale: 1., spacing: TEXT_SPACING };
    let step = p.line_height(&w.font);
    let width = w.text_box[0] * super::paint::HINT_DARK;
    let mut rows = Rows { at: [w.at[0] + (w.text_box[0] - width) * 0.5, w.at[1]], width, step, count: 8 };
    rows.count = p.wrapped_rows(setting, rows, text).max(1);
    let [x, y, width, height] = rect;
    let tall = height.max(rows.count as f64 * step);
    let top = y + height - tall;
    rows.at[1] = top + (tall - rows.count as f64 * step) * 0.5;
    (setting, rows, [x, top, width, tall])
}

/// The desktop strip contains tall transparent margins. Lay out the
/// localized words first, then size just the visible band around them.
/// The headset fits this group as one unit in the lower centre slot.
fn headset_hint(
    p: &mut Painter<'_>,
    picture: &str,
    [top, bottom]: [f64; 2],
    background: bfe_render::interface::Color,
    color: bfe_render::interface::Color,
    text: std::fmt::Arguments<'_>,
) {
    use super::paint::{Rows, Setting};
    const FONT: &str = "gamefont_medium";
    const STEP: f64 = 32.;
    const WIDTH: f64 = 512.;
    let line = p.line_height(FONT);
    let setting = Setting {
        font: FONT,
        align: 2,
        valign: 0,
        shadow: true,
        scale: STEP / line.max(1.),
        spacing: 0.5,
    };
    let mut rows = Rows { at: [0.; 2], width: WIDTH, step: STEP, count: TOOLTIP_GLYPHS };
    let lines = p.wrapped_rows(setting, rows, text);
    if lines == 0 {
        return;
    }
    if lines > 1 {
        // Use the narrowest centred column that still fits the same number
        // of lines. Avoid leaving the final word alone on a wide strip.
        let mut low = 0.;
        for _ in 0..5 {
            let width = (low + rows.width) * 0.5;
            let trial = Rows { width, count: lines + 1, ..rows };
            if p.wrapped_rows(setting, trial, text) > lines {
                low = width;
            } else {
                rows.width = width;
            }
        }
    }
    rows.count = lines;
    let height = STEP * rows.count as f64;
    rows.at = [(1024. - rows.width) * 0.5, (768. - height) * 0.5];
    let rect = [(1024. - WIDTH) * 0.5 - 32., rows.at[1] - 6., WIDTH + 64., height + 12.];
    p.image(rect, p.art(picture), [0., top, 1., bottom], background, 0);
    p.set_wrapped(setting, rows, color, text);
}

/// The most glyphs of one hint: a translation with four long key names needs more than the game's own longest.
const TOOLTIP_GLYPHS: usize = super::paint::CAPTION_GLYPHS;

/// Colour of a critical system's mark by the health left (red, yellow, green), as the 2005
/// game ramps it; black once destroyed.
fn system_color(fraction: f64) -> bfe_render::interface::Color {
    const LOW: [f64; 3] = [223., 32., 32.];
    const MID: [f64; 3] = [223., 223., 32.];
    const HIGH: [f64; 3] = [32., 223., 32.];
    let f = fraction.clamp(0., 1.);
    let (a, b, t) = if f <= 0.5 {
        (LOW, MID, f * 2.)
    } else {
        (MID, HIGH, (f - 0.5) * 2.)
    };
    [
        (a[0] + (b[0] - a[0]) * t) / 255.,
        (a[1] + (b[1] - a[1]) * t) / 255.,
        (a[2] + (b[2] - a[2]) * t) / 255.,
        1.,
    ]
}

/// A shield picture's colour by the shield left: red rises while the cyan fades out.
fn shield_color(fraction: f64) -> bfe_render::interface::Color {
    let f = fraction.clamp(0., 1.);
    [1. - f, f * 200. / 255., f * 150. / 255., f]
}

/// How far a mark or shield still shows the white of a hit, one second after it.
/// `at` is the observed tick's time and `now` the drawn time, both in seconds.
/// A drop is a lower value than the gauge's previous sample, or than the value last drawn
/// (a source that gives no previous sample, such as an online battle's replicated systems).
fn flash(memory: &mut Flashes, key: (u32, u32, bool), gauge: Gauge, at: f64, now: f64) -> f64 {
    let slot = memory.slot(key);
    let current = gauge.value.current;
    let dropped = current < gauge.value.previous || current < slot.last;
    if dropped && slot.since < at {
        slot.since = at;
    }
    slot.last = current;
    (1. - (now - slot.since)).clamp(0., 1.)
}

fn whiten(color: bfe_render::interface::Color, by: f64) -> bfe_render::interface::Color {
    std::array::from_fn(|i| color[i] + (1. - color[i]) * by)
}

/// Hits remembered for the Space Assault group: up to one per system and one per shield.
#[derive(Clone, Copy, Debug)]
pub(super) struct Flashes {
    keys: [(u32, u32, bool); 40],
    slots: [Flash; 40],
    len: usize,
}

#[derive(Clone, Copy, Debug)]
struct Flash {
    since: f64,
    /// The value last drawn (NaN until one is).
    last: f32,
}

impl Default for Flashes {
    fn default() -> Self {
        Self {
            keys: [(u32::MAX, 0, false); 40],
            slots: [Flash { since: f64::NEG_INFINITY, last: f32::NAN }; 40],
            len: 0,
        }
    }
}

impl Flashes {
    fn slot(&mut self, key: (u32, u32, bool)) -> &mut Flash {
        let i = self.keys[..self.len].iter().position(|k| *k == key).unwrap_or_else(|| {
            let i = if self.len < self.keys.len() {
                self.len += 1;
                self.len - 1
            } else {
                self.len - 1
            };
            self.keys[i] = key;
            self.slots[i] = Flash { since: f64::NEG_INFINITY, last: f32::NAN };
            i
        });
        &mut self.slots[i]
    }
}

/// The Space Assault group as the 2005 game draws it in its corner: the player's own team's
/// ship picture on the right half and the other team's on the left, each with its shield
/// picture over it, and each critical system's mark where the mission puts it on its ship.
pub(super) fn assault(p: &mut Painter<'_>, v: &super::BattleView<'_>, f: f32, memory: &mut Flashes) {
    let Some(group) = p.catalog.layout.named("player1spaceassaultgroup") else {
        return;
    };
    let [x, y, width, height] = group.rect;
    if width <= 0. || height <= 0. || v.systems.is_empty() {
        return;
    }
    p.place(group.pin);
    let frac = if f.is_finite() { f64::from(f.clamp(0., 1.)) } else { 0. };
    let at = v.tick as f64 / 60.;
    let now = at + frac / 60.;
    let half = width * 0.5;
    let other = v
        .systems
        .iter()
        .map(|s| s.team)
        .find(|&t| t != v.team)
        .unwrap_or(0);
    for (team, left) in [(other, x), (v.team, x + half)] {
        let rect = [left, y, half, height];
        let Some(first) = v.systems.iter().find(|s| s.team == team) else {
            continue;
        };
        // The ship pictures are white: each takes its team's colour as the game's frames show
        // (own team friend blue, the other enemy red, both times the picture's own alpha).
        p.icon(rect, first.ship, team_color(team == v.team));
        // The team's first system with shields carries the ship's shield.
        if let Some((s, shield)) = v
            .systems
            .iter()
            .filter(|s| s.team == team)
            .find_map(|s| s.shield.filter(|g| g.maximum > 1e-4).map(|g| (s, g)))
        {
            let base = shield_color(f64::from(shield.fill(f)));
            let lit = flash(memory, (s.subject.id, s.subject.generation, true), shield, at, now);
            p.icon(rect, s.shield_art, whiten(base, lit));
        }
    }
    let size = [width * MARK, height * MARK];
    for s in v.systems.iter().filter(|s| s.marker) {
        let left = if s.team == v.team { x + half } else { x };
        let spot = [
            left + f64::from(s.hud[0]) * half,
            y + f64::from(s.hud[1]) * height,
        ];
        let color = if s.destroyed {
            [0., 0., 0., 1.]
        } else {
            let base = system_color(f64::from(s.hull.fill(f)));
            let lit = flash(memory, (s.subject.id, s.subject.generation, false), s.hull, at, now);
            whiten(base, lit)
        };
        p.icon(
            [spot[0] - size[0] * 0.5, spot[1] - size[1] * 0.5, size[0], size[1]],
            s.icon,
            color,
        );
    }
}

/// A mark's size as a share of the group's width and height.
const MARK: f64 = 0.15;

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::Sample;

    #[test]
    fn a_hint_of_many_lines_makes_its_box_taller_upwards() {
        let layout = bfe_render::hud_model2::Layout::read(
            br#"{"file":"1playerhud","entries":[{"name":"text","values":["hint"],"children":[
                {"name":"position","values":[200,600]},{"name":"TextBox","values":[0.3,0.05]},
                {"name":"EventText","values":["player1.tooltips"]}]}]}"#.as_slice(),
            br#"{"file":"hudtransforms","entries":[]}"#.as_slice(),
        ).unwrap();
        let w = layout.binding("text", "player1.tooltips").unwrap();
        let mut surface = crate::OwnedUiSurface::default();
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        let mut p = Painter::new(&mut surface, &catalog, [1024., 768.]);
        let strip = [200., 600., w.text_box[0], 40.];
        let (_, rows, same) = grown(&mut p, w, strip, format_args!("Fire"));
        assert_eq!((rows.count, same), (1, strip));
        let long = "[BUTTON ONE OF THE MOUSE] or [BUTTON TWO OF THE MOUSE] to fire ".repeat(3);
        let (_, rows, tall) = grown(&mut p, w, strip, format_args!("{long}"));
        assert!(rows.count > 2 && tall[3] > strip[3], "{rows:?} {tall:?}");
        assert!((tall[1] + tall[3] - 640.).abs() < 1e-9, "the box keeps its lower edge");
        assert!(rows.at[1] >= tall[1] - 1e-9 && rows.at[1] + rows.count as f64 * rows.step <= 640. + 1e-9);
    }

    #[test]
    fn headset_prompts_balance_lines_and_keep_a_button_together() {
        let mut surface = crate::OwnedUiSurface::default();
        surface.batch.track_anchors = true;
        let catalog = bfe_render::hud_model2::catalog::Catalog::default();
        // Let the batch report exactly where the two ends of a binding landed.
        for (ch, page) in [(b'[', 90), (b']', 91)] {
            surface.fonts[2].glyphs.get_mut(&u16::from(ch)).unwrap().page = page;
        }
        let mut p = Painter::new(&mut surface, &catalog, [1024., 768.]);
        let text = "Move to the post and press [MOUSE WHEEL UP] now";
        headset_hint(&mut p, "band", [0., 1.], [1.;4], [1.;4], format_args!("{text}"));
        assert_eq!(p.omitted_quads, 0);
        let at = |texture| {
            let run = surface.batch.draws.iter().find(|d| d.texture == texture).unwrap();
            surface.batch.position[run.first / 6 * 12 + 1]
        };
        assert_eq!(at(90), at(91));
        let mut rows = std::collections::BTreeMap::<i32, usize>::new();
        for run in surface.batch.draws.iter().filter(|run| run.texture == 1) {
            for i in run.first / 6..(run.first + run.count) / 6 {
                if surface.batch.tint[i * 16] > 0. {
                    *rows.entry(surface.batch.position[i * 12 + 1] as i32).or_default() += 1;
                }
            }
        }
        assert_eq!(rows.len(), 2);
        assert!(rows.values().all(|n| (15..=27).contains(n)), "{rows:?}");
    }

    fn sampled(previous: f32, current: f32) -> Gauge {
        Gauge { value: Sample { previous, current }, maximum: 1. }
    }

    // A local battle's gauge says its previous sample; an online battle's
    // replicated systems give the same value as both. Either way a drop
    // whitens the mark for a second from the tick it is seen, a rise or a
    // steady value does not, and a mark seen first carries no old hit.
    #[test]
    fn a_system_drop_flashes_once_whether_or_not_its_source_gives_the_previous_sample() {
        let key = (3, 1, false);
        let mut memory = Flashes::default();
        assert_eq!(flash(&mut memory, key, sampled(0.8, 0.8), 10., 10.), 0.);
        assert_eq!(flash(&mut memory, key, sampled(0.8, 0.8), 10.5, 10.5), 0.);
        // Online: a lower value, the same as both samples.
        assert_eq!(flash(&mut memory, key, sampled(0.6, 0.6), 11., 11.), 1.);
        assert!((flash(&mut memory, key, sampled(0.6, 0.6), 11.25, 11.5) - 0.5).abs() < 1e-9);
        assert_eq!(flash(&mut memory, key, sampled(0.7, 0.7), 12.5, 12.5), 0.);
        // Locally: the gauge's own previous sample says it.
        let mut memory = Flashes::default();
        assert_eq!(flash(&mut memory, key, sampled(0.8, 0.5), 20., 20.), 1.);
        assert_eq!(flash(&mut memory, key, sampled(0.5, 0.5), 20.1, 21.), 0.);
        // Another system's memory is its own.
        assert_eq!(flash(&mut memory, (4, 1, false), sampled(0.5, 0.5), 21., 21.), 0.);
    }
}
