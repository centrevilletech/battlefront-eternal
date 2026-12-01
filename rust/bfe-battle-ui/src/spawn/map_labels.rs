//! Where each command post's label stands on the spawn screen's hologram map.
//!
//! The placement is worked out once for a view of the map, with the camera at
//! rest, and every label keeps its side and offset from its post after that:
//! the caller scales the offsets and sizes with the disc and adds them to the
//! post's current screen point. Nothing here depends on the picked post, the
//! pointer or the time, so labels cannot change sides while the disc moves.
//!
//! All lengths are screen units of the view at rest.

/// Distance between the middles of a label's two lines, in font sizes.
pub const LINE_PITCH: f64 = 1.2;
/// Space between a label's text and its box, across and down, in font sizes.
pub const LABEL_PAD: [f64; 2] = [0.5, 0.26];
/// How far the picked post's label grows. Its place is kept for that size.
pub const EMPHASIS: f64 = 1.08;
/// Letter spacing of a label, in font sizes.
pub const TRACKING: f64 = 0.06;

/// Space kept between labels, rings and the box, in font sizes.
const GAP: f64 = 0.22;
/// A label this far from its ring (in line pitches) is tied to it with a line.
const LEADER_AT: f64 = 0.65;
/// The widest a label's box may be, as a share of the disc's width.
const WIDEST: f64 = 0.55;
/// The ways to set the labels, tried in this order until every label stands
/// inside the disc clear of everything: the font's share of its full size, and
/// the share of the disc's width past which a name takes a second line.
const STYLES: [[f64; 2]; 4] = [[1.0, 0.44], [1.0, 0.28], [0.88, 0.28], [0.78, 0.24]];
/// How many of a map's posts are each tried first before a style is given up.
const ORDERS: usize = 8;

/// One command post as the map shows it at rest.
#[derive(Clone, Debug, PartialEq)]
pub struct MapPost {
    /// The name to show, as shown (a post with an empty name gets no label).
    pub caption: String,
    /// The post's point on the screen.
    pub anchor: [f64; 2],
    /// Half width and height of the post's icon.
    pub icon: [f64; 2],
    /// Half width and height of the ring drawn round it while it is picked.
    pub ring: [f64; 2],
}

/// The map a placement is worked out for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapView {
    pub posts: Vec<MapPost>,
    /// The disc's outline, a convex polygon, drawn in by the margin labels keep from it.
    pub disc: Vec<[f64; 2]>,
    /// Labels never leave this box `[x0, y0, x1, y1]`.
    pub bounds: [f64; 4],
    /// The full font size, and the smallest one a crowded map may fall to.
    pub font: f64,
    pub min_font: f64,
}

/// A post's label: what it shows and where it stands from its post.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapLabel {
    /// The name on one line, or on two (the second is empty for one).
    pub lines: [String; 2],
    pub font: f64,
    /// The box that holds the lines.
    pub size: [f64; 2],
    /// The box's middle from the post's point.
    pub offset: [f64; 2],
    /// A line `[x0, y0, x1, y1]` from the post's ring to the box, both from
    /// the post's point, for a label that stands away from its ring.
    pub leader: Option<[f64; 4]>,
}

/// A placement and what it had to give up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MapLabels {
    /// One entry for each post, in the posts' order.
    pub labels: Vec<Option<MapLabel>>,
    /// Labels left covering another label or a post's icon (none unless the
    /// map has no room at all).
    pub overlaps: usize,
    /// Labels that reach past the disc's edge.
    pub outside: usize,
    /// Labels over the ring another post draws while picked.
    pub ringed: usize,
    /// Which of the ways to set the labels was taken (0: full size).
    pub style: usize,
}

type Rect = [f64; 4];

fn around(center: [f64; 2], half: [f64; 2]) -> Rect {
    [
        center[0] - half[0],
        center[1] - half[1],
        center[0] + half[0],
        center[1] + half[1],
    ]
}

fn overlap(a: Rect, b: Rect) -> f64 {
    let x = (a[2].min(b[2]) - a[0].max(b[0])).max(0.);
    let y = (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    x * y
}

fn nearest(r: Rect, p: [f64; 2]) -> [f64; 2] {
    [p[0].clamp(r[0], r[2]), p[1].clamp(r[1], r[3])]
}

fn distance(r: Rect, p: [f64; 2]) -> f64 {
    let n = nearest(r, p);
    (n[0] - p[0]).hypot(n[1] - p[1])
}

/// Whether a box reaches into an ellipse.
fn meets_ellipse(r: Rect, center: [f64; 2], half: [f64; 2]) -> bool {
    if half[0] <= 0. || half[1] <= 0. {
        return false;
    }
    let n = nearest(r, center);
    ((n[0] - center[0]) / half[0]).powi(2) + ((n[1] - center[1]) / half[1]).powi(2) < 1.
}

fn inside_polygon(polygon: &[[f64; 2]], p: [f64; 2]) -> bool {
    let n = polygon.len();
    if n < 3 {
        return true;
    }
    let mut sign = 0.;
    for i in 0..n {
        let a = polygon[i];
        let b = polygon[(i + 1) % n];
        let side = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if side != 0. {
            if sign != 0. && side * sign < 0. {
                return false;
            }
            sign = side;
        }
    }
    true
}

/// Whether the segment `a`..`b` passes through a box.
fn crosses(a: [f64; 2], b: [f64; 2], r: Rect) -> bool {
    let (mut near, mut far) = (0f64, 1f64);
    for axis in 0..2 {
        let d = b[axis] - a[axis];
        if d.abs() < 1e-9 {
            if a[axis] <= r[axis] || a[axis] >= r[axis + 2] {
                return false;
            }
            continue;
        }
        let t0 = (r[axis] - a[axis]) / d;
        let t1 = (r[axis + 2] - a[axis]) / d;
        near = near.max(t0.min(t1));
        far = far.min(t0.max(t1));
    }
    near < far
}

/// A name on one line, or broken at the space or hyphen that leaves the two
/// lines closest in width when one line is wider than `limit` font sizes.
pub fn wrap_name(caption: &str, limit: f64, measure: &dyn Fn(&str) -> f64) -> [String; 2] {
    let caption = caption.trim();
    let whole = measure(caption);
    if whole <= limit {
        return [caption.to_string(), String::new()];
    }
    let mut best: Option<(f64, [String; 2])> = None;
    for (at, c) in caption.char_indices() {
        let (first, second) = match c {
            ' ' => (&caption[..at], &caption[at + 1..]),
            '-' => (&caption[..at + 1], &caption[at + 1..]),
            _ => continue,
        };
        let (first, second) = (first.trim_end(), second.trim_start());
        if first.is_empty() || second.is_empty() {
            continue;
        }
        let width = measure(first).max(measure(second));
        if best.as_ref().is_none_or(|(w, _)| width < *w) {
            best = Some((width, [first.to_string(), second.to_string()]));
        }
    }
    match best {
        Some((width, lines)) if width < whole => lines,
        _ => [caption.to_string(), String::new()],
    }
}

/// A label's lines, font and box under one of the styles.
fn set_name(
    view: &MapView,
    disc_width: f64,
    caption: &str,
    style: [f64; 2],
    measure: &dyn Fn(&str) -> f64,
) -> MapLabel {
    let mut font = (view.font * style[0]).max(view.min_font);
    let limit = (disc_width * style[1] / font - 2. * LABEL_PAD[0]).max(1.);
    let lines = wrap_name(caption, limit, measure);
    let longest = measure(&lines[0]).max(measure(&lines[1]));
    let boxed = longest + 2. * LABEL_PAD[0];
    let widest = disc_width * WIDEST;
    if boxed * font > widest {
        font = (widest / boxed).max(view.min_font);
    }
    let rows = if lines[1].is_empty() { 1. } else { 2. };
    MapLabel {
        size: [boxed * font, (rows * LINE_PITCH + 2. * LABEL_PAD[1]) * font],
        lines,
        font,
        offset: [0.; 2],
        leader: None,
    }
}

/// A place a label may take: its middle from the post, and how much it is liked.
#[derive(Clone, Copy)]
struct Spot {
    offset: [f64; 2],
    liking: f64,
}

/// The places round a post, nearest first: under, over and beside the ring,
/// the corners, then farther out all the way round.
fn spots(post: &MapPost, half: [f64; 2], font: f64, out: &mut Vec<Spot>) {
    out.clear();
    let gap = GAP * font;
    let [rx, ry] = post.ring;
    let x = rx + gap + half[0];
    let y = ry + gap + half[1];
    let slide = (half[0] - rx * 0.4).max(0.);
    let (cx, cy) = (rx * 0.72 + gap + half[0], ry * 0.72 + gap + half[1]);
    for (offset, liking) in [
        ([0., y], 0.),
        ([x, 0.], 0.3),
        ([-x, 0.], 0.35),
        ([0., -y], 0.5),
        ([slide, y], 0.45),
        ([-slide, y], 0.5),
        ([cx, cy], 0.55),
        ([-cx, cy], 0.6),
        ([slide, -y], 0.8),
        ([-slide, -y], 0.85),
        ([cx, -cy], 0.85),
        ([-cx, -cy], 0.9),
    ] {
        out.push(Spot { offset, liking });
    }
    // Part way round a side: slid along it, still touching the ring's reach.
    let (up, side) = ((half[1] - ry * 0.4).max(0.), slide);
    for share in [0.5, -0.5] {
        for (offset, liking) in [
            ([side * share, y], 0.4),
            ([x, up * share * 1.6], 0.5),
            ([-x, up * share * 1.6], 0.55),
            ([side * share, -y], 0.75),
        ] {
            out.push(Spot { offset, liking });
        }
    }
    let line = LINE_PITCH * font;
    for far in [0.35, 0.7, 1.1, 1.6, 2.3, 3.4, 4.8, 6.5, 8.5] {
        for step in 0..32 {
            let turn = f64::from(step) * std::f64::consts::TAU / 32.;
            // Zero points down the screen.
            let (s, c) = turn.sin_cos();
            let reach = (if s.abs() > 1e-6 { x / s.abs() } else { f64::INFINITY })
                .min(if c.abs() > 1e-6 { y / c.abs() } else { f64::INFINITY })
                + far * line;
            out.push(Spot { offset: [s * reach, c * reach], liking: 0.9 + 0.2 * (1. - c) });
        }
    }
}

/// Where the line from a post's ring to its box runs, when it needs one.
fn leader(post: &MapPost, label: &MapLabel, offset: [f64; 2]) -> Option<[f64; 4]> {
    let rect = around(offset, [label.size[0] * 0.5, label.size[1] * 0.5]);
    let to = nearest(rect, [0., 0.]);
    let length = to[0].hypot(to[1]);
    let [rx, ry] = post.ring;
    if length <= 1e-6 || rx <= 0. || ry <= 0. {
        return None;
    }
    let unit = [to[0] / length, to[1] / length];
    let edge = 1. / ((unit[0] / rx).powi(2) + (unit[1] / ry).powi(2)).sqrt();
    (length - edge > LEADER_AT * LINE_PITCH * label.font)
        .then(|| [unit[0] * edge, unit[1] * edge, to[0], to[1]])
}

fn absolute(post: &MapPost, line: [f64; 4]) -> ([f64; 2], [f64; 2]) {
    let [x, y] = post.anchor;
    ([x + line[0], y + line[1]], [x + line[2], y + line[3]])
}

/// What a label at a spot costs. `None`: it may not stand there.
struct Cost {
    total: f64,
    outside: bool,
    ringed: bool,
}

fn cost(view: &MapView, i: usize, label: &MapLabel, spot: Spot, taken: &[Option<MapLabel>]) -> Option<Cost> {
    let post = &view.posts[i];
    let gap = GAP * label.font;
    let center = [post.anchor[0] + spot.offset[0], post.anchor[1] + spot.offset[1]];
    // The box as it stands at its largest.
    let half = [label.size[0] * 0.5 * EMPHASIS, label.size[1] * 0.5 * EMPHASIS];
    let rect = around(center, half);
    let b = view.bounds;
    if rect[0] < b[0] || rect[1] < b[1] || rect[2] > b[2] || rect[3] > b[3] {
        return None;
    }
    if meets_ellipse(rect, post.anchor, post.ring) {
        return None;
    }
    let line = leader(post, label, spot.offset).map(|l| absolute(post, l));
    let own = distance(rect, post.anchor);
    let reach = post.ring[0].min(post.ring[1]);
    let mut total = spot.liking + 1.6 * (own - reach).max(0.) / (LINE_PITCH * label.font);
    let mut ringed = false;
    for (j, other) in view.posts.iter().enumerate() {
        if j == i {
            continue;
        }
        if meets_ellipse(rect, other.anchor, other.icon) {
            return None;
        }
        if meets_ellipse(rect, other.anchor, other.ring) {
            ringed = true;
            total += 2.5;
        }
        // A label nearer to another post than to its own reads as that post's.
        if distance(rect, other.anchor) < own {
            total += 3.;
        }
        if let Some((from, to)) = line {
            if crosses(from, to, around(other.anchor, other.icon)) {
                total += 2.;
            }
        }
        if let Some(there) = &taken[j] {
            let middle = [other.anchor[0] + there.offset[0], other.anchor[1] + there.offset[1]];
            let theirs = around(middle, [there.size[0] * 0.5 * EMPHASIS, there.size[1] * 0.5 * EMPHASIS]);
            if overlap(around(center, [half[0] + gap, half[1] + gap]), theirs) > 0. {
                return None;
            }
            if line.is_some_and(|(from, to)| crosses(from, to, theirs)) {
                total += 4.;
            }
            if let Some((from, to)) = there.leader.map(|l| absolute(other, l)) {
                if crosses(from, to, rect) {
                    total += 4.;
                }
            }
        }
    }
    let corners = [[rect[0], rect[1]], [rect[2], rect[1]], [rect[2], rect[3]], [rect[0], rect[3]]];
    let out = corners.iter().filter(|&&p| !inside_polygon(&view.disc, p)).count();
    if out > 0 {
        // Wholly off the disc reads better than a box cut across its edge.
        let clear = out == 4 && !inside_polygon(&view.disc, center);
        total += if clear { 7. } else { 9. + out as f64 };
    }
    Some(Cost { total, outside: out > 0, ringed })
}

/// The cheapest place for post `i` among the labels already standing.
fn best(view: &MapView, i: usize, label: &MapLabel, taken: &[Option<MapLabel>], scratch: &mut Vec<Spot>) -> Option<(MapLabel, Cost)> {
    let post = &view.posts[i];
    let half = [label.size[0] * 0.5 * EMPHASIS, label.size[1] * 0.5 * EMPHASIS];
    spots(post, half, label.font, scratch);
    let mut found: Option<(Spot, Cost)> = None;
    for &spot in scratch.iter() {
        // A spot liked this little cannot be cheaper than the one found.
        if found.as_ref().is_some_and(|(_, c)| c.total <= spot.liking) {
            continue;
        }
        if let Some(c) = cost(view, i, label, spot, taken) {
            if found.as_ref().is_none_or(|(_, f)| c.total < f.total) {
                found = Some((spot, c));
            }
        }
    }
    found.map(|(spot, c)| {
        let mut placed = label.clone();
        placed.offset = spot.offset;
        placed.leader = leader(post, &placed, spot.offset);
        (placed, c)
    })
}

/// The place covering least of everything, for a map with no free place left.
fn squeeze(view: &MapView, i: usize, label: &MapLabel, taken: &[Option<MapLabel>]) -> MapLabel {
    let post = &view.posts[i];
    let half = [label.size[0] * 0.5, label.size[1] * 0.5];
    let b = view.bounds;
    let step = (label.font * 0.5).max(1.);
    let mut found = ([post.anchor[0], post.anchor[1]], f64::INFINITY);
    let mut y = b[1] + half[1] * EMPHASIS;
    while y <= b[3] - half[1] * EMPHASIS {
        let mut x = b[0] + half[0] * EMPHASIS;
        while x <= b[2] - half[0] * EMPHASIS {
            let rect = around([x, y], [half[0] * EMPHASIS, half[1] * EMPHASIS]);
            let mut covered = 0.;
            for (j, other) in view.posts.iter().enumerate() {
                covered += overlap(rect, around(other.anchor, other.icon));
                if let Some(there) = taken.get(j).and_then(Option::as_ref) {
                    let middle = [other.anchor[0] + there.offset[0], other.anchor[1] + there.offset[1]];
                    covered += overlap(rect, around(middle, [there.size[0] * 0.5 * EMPHASIS, there.size[1] * 0.5 * EMPHASIS]));
                }
            }
            let weight = covered * 1000. + distance(rect, post.anchor);
            if weight < found.1 {
                found = ([x, y], weight);
            }
            x += step;
        }
        y += step;
    }
    let mut placed = label.clone();
    placed.offset = [found.0[0] - post.anchor[0], found.0[1] - post.anchor[1]];
    placed.leader = leader(post, &placed, placed.offset);
    placed
}

/// The posts in the order they take their places: the most crowded first,
/// then from the top of the screen down.
fn order(view: &MapView) -> Vec<usize> {
    let reach = view.font * 8.;
    let crowd = |i: usize| {
        let a = view.posts[i].anchor;
        view.posts
            .iter()
            .filter(|p| (p.anchor[0] - a[0]).hypot(p.anchor[1] - a[1]) < reach)
            .count()
    };
    let mut order: Vec<usize> = (0..view.posts.len())
        .filter(|&i| !view.posts[i].caption.trim().is_empty())
        .collect();
    order.sort_by(|&a, &b| {
        let (p, q) = (&view.posts[a], &view.posts[b]);
        crowd(b)
            .cmp(&crowd(a))
            .then_with(|| p.anchor[1].total_cmp(&q.anchor[1]))
            .then_with(|| p.anchor[0].total_cmp(&q.anchor[0]))
            .then_with(|| p.caption.cmp(&q.caption))
    });
    order
}

/// One try at a style: the posts take their places in `order`, the one at
/// `lead` first.
fn attempt(view: &MapView, style: usize, lead: usize, disc_width: f64, measure: &dyn Fn(&str) -> f64) -> (MapLabels, f64) {
    let names: Vec<Option<MapLabel>> = view
        .posts
        .iter()
        .map(|p| {
            (!p.caption.trim().is_empty())
                .then(|| set_name(view, disc_width, &p.caption, STYLES[style], measure))
        })
        .collect();
    let mut scratch = Vec::with_capacity(320);
    let mut queue = order(view);
    if lead < queue.len() {
        let first = queue.remove(lead);
        queue.insert(0, first);
    }
    let mut taken: Vec<Option<MapLabel>> = vec![None; view.posts.len()];
    // A post left without a place goes first on the next try.
    let mut tries = 0;
    loop {
        taken.iter_mut().for_each(|t| *t = None);
        let mut stuck = None;
        for (at, &i) in queue.iter().enumerate() {
            let Some(name) = &names[i] else { continue };
            match best(view, i, name, &taken, &mut scratch) {
                Some((placed, _)) => taken[i] = Some(placed),
                None => {
                    if at > 0 && tries < 8 {
                        stuck = Some(at);
                        break;
                    }
                    taken[i] = Some(squeeze(view, i, name, &taken));
                }
            }
        }
        let Some(at) = stuck else { break };
        let i = queue.remove(at);
        queue.insert(0, i);
        tries += 1;
    }
    // Each label may now move to a better place the others left free.
    let mut result = MapLabels { style, ..MapLabels::default() };
    let mut total = 0.;
    for _ in 0..2 {
        for &i in &queue {
            let Some(name) = &names[i] else { continue };
            let held = taken[i].take();
            taken[i] = best(view, i, name, &taken, &mut scratch).map(|(placed, _)| placed).or(held);
        }
    }
    for &i in &queue {
        let Some(held) = taken[i].take() else { continue };
        let spot = Spot { offset: held.offset, liking: 0. };
        match cost(view, i, &held, spot, &taken) {
            Some(c) => {
                result.outside += usize::from(c.outside);
                result.ringed += usize::from(c.ringed);
                total += c.total;
            }
            None => result.overlaps += 1,
        }
        taken[i] = Some(held);
    }
    result.labels = taken;
    (result, total)
}

/// Places the labels of one view of the map. `measure` gives a text's width in
/// font sizes, letter spacing included. The same view always gives the same
/// placement.
pub fn place_map_labels(view: &MapView, measure: &dyn Fn(&str) -> f64) -> MapLabels {
    let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in &view.disc {
        low = low.min(p[0]);
        high = high.max(p[0]);
    }
    let disc_width = if high > low { high - low } else { view.bounds[2] - view.bounds[0] };
    let mut chosen: Option<(f64, MapLabels)> = None;
    let orders = order(view).len().clamp(1, ORDERS);
    for style in 0..STYLES.len() {
        for lead in 0..orders {
            let (result, total) = attempt(view, style, lead, disc_width, measure);
            let faults = result.overlaps * 1000 + result.outside * 10 + result.ringed * 3;
            if faults == 0 {
                return result;
            }
            let weight = faults as f64 * 10. + style as f64 * 20. + total;
            if chosen.as_ref().is_none_or(|(w, _)| weight < *w) {
                chosen = Some((weight, result));
            }
        }
    }
    chosen.map(|(_, result)| result).unwrap_or_default()
}

#[cfg(test)]
mod tests;
