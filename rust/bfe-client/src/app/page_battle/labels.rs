//! The hologram map's post labels: placed once for a view of the map with the
//! camera at rest, then carried by the disc as the last drawn frame had it.
use super::rig::{Pose, Rig};
use bfe_battle_ui::spawn::{
    map_labels::{EMPHASIS, TRACKING},
    place_map_labels, MapLabel, MapLabels, MapPost, MapProjection, MapView, SpawnMapMetrics, SpawnPostEntry,
};
use bfe_shell::page::SpawnLayout;
use std::sync::OnceLock;

/// The labels' face (battle.slint), as the boxes are measured.
fn face() -> Option<&'static fontdue::Font> {
    static FACE: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    FACE.get_or_init(|| {
        fontdue::Font::from_bytes(
            include_bytes!("../../../assets/fonts/saira-500.ttf").as_slice(),
            fontdue::FontSettings::default(),
        )
        .ok()
    })
    .as_ref()
}

/// A label's width in font sizes, letter spacing included. A letter the face
/// does not have is drawn by another font and is given a whole em.
pub(super) fn measure(text: &str) -> f64 {
    text.chars()
        .map(|c| {
            let advance = match face() {
                Some(face) if face.lookup_glyph_index(c) != 0 => {
                    f64::from(face.metrics(c, 100.).advance_width) / 100.
                }
                _ => 1.,
            };
            advance + TRACKING
        })
        .sum()
}

/// The name a post's label shows: never the post's system name (post_names
/// gives every post a name).
fn caption(post: &SpawnPostEntry) -> String {
    post.display_name.trim().to_uppercase()
}

/// A post off the map stands this far out on the disc, towards where it is.
const RIM: f64 = 0.92;

/// A post's place on the disc, `-1..1` across it. A post past the map's edge
/// (the walkers' end of Hoth) is held at the rim, where it can be seen and
/// picked.
pub(super) fn on_disc(position: [f64; 3], projection: MapProjection) -> [f64; 2] {
    let x = (position[0] - projection.map_x) / projection.map_half;
    let y = -(position[2] - projection.map_z) / projection.map_half;
    let out = x.hypot(y);
    if out > RIM {
        [x * RIM / out, y * RIM / out]
    } else {
        [x, y]
    }
}

/// The view of the map at rest, as the placement takes it.
fn view(rig: &Rig, layout: SpawnLayout, metrics: SpawnMapMetrics, posts: &[Seen], kept: Vec<Option<MapLabel>>) -> MapView {
    let pose = rig.rest();
    let point = |x: f64, y: f64| rig.point(pose, x, y, layout);
    let extent = |at: [f64; 2], r: f64| {
        let (left, right) = (point(at[0] - r, at[1]), point(at[0] + r, at[1]));
        let (low, high) = (point(at[0], at[1] - r), point(at[0], at[1] + r));
        [(right[0] - left[0]).abs() * 0.5, (low[1] - high[1]).abs() * 0.5]
    };
    // The pins' sizes on the disc (gpu::pin): the map's icon, the soft dot at
    // the foot and the picked post's turning ring.
    let pin = metrics.pin_scale.clamp(1., 2.2);
    let icon = (metrics.holo_icon_units / 360.).max(0.05 * pin);
    let ring = (0.095 * pin).max(icon);
    let [x0, y0, x1, y1] = layout.map;
    let font = metrics.label_font_logical;
    MapView {
        posts: posts
            .iter()
            .zip(kept)
            .map(|(Seen { caption, at, .. }, kept)| MapPost {
                caption: caption.clone(),
                anchor: point(at[0], at[1]),
                icon: extent(*at, icon),
                ring: extent(*at, ring),
                kept,
            })
            .collect(),
        disc: (0..48)
            .map(|i| {
                let turn = f64::from(i) * std::f64::consts::TAU / 48.;
                point(0.98 * turn.cos(), 0.98 * turn.sin())
            })
            .collect(),
        bounds: [
            (x0 - 24.).max(4.),
            (y0 - 6.).max(4.),
            (x1 + 24.).min(layout.width - 4.),
            (y1 + 16.).min(layout.height - 4.),
        ],
        font,
        min_font: (font * 0.74).max(10. / metrics.scale.max(1.)),
    }
}

/// One post's label this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LiveLabel {
    pub lines: [String; 2],
    pub font: f64,
    /// The box at rest, standing about the label's middle this frame.
    pub rect: [f64; 4],
    /// How much the box and its text are drawn larger or smaller than at rest.
    pub scale: f64,
    /// 0 to 1 as the post is picked.
    pub emphasis: f64,
    pub leader: Option<[f64; 4]>,
}

/// A post as the labels last saw it.
struct Seen {
    name: String,
    caption: String,
    /// Where it stands on the disc now: a walker post moves.
    at: [f64; 2],
}

#[derive(Default)]
pub(super) struct Labels {
    /// What the placement was worked out for.
    layout: Option<(SpawnLayout, usize)>,
    font: f64,
    posts: Vec<Seen>,
    placed: MapLabels,
    emphasis: Vec<f64>,
}

impl Labels {
    /// Forgets the places: the screen's next view of the map sets them afresh.
    pub fn forget(&mut self) {
        self.layout = None;
        self.emphasis.clear();
    }
    /// Keeps the places while the view stays the same (the layout and the
    /// look). A post that moves carries its label with it; one that appears or
    /// changes its name takes a place among the others, which keep theirs.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        rig: &Rig,
        layout: SpawnLayout,
        look: usize,
        metrics: SpawnMapMetrics,
        projection: MapProjection,
        posts: &[SpawnPostEntry],
        picked: Option<&str>,
        dt: f64,
    ) {
        let view_same = self.layout == Some((layout, look)) && self.font == metrics.label_font_logical;
        let names_same = self.posts.len() == posts.len()
            && self.posts.iter().zip(posts).all(|(seen, post)| seen.name == post.name && seen.caption == caption(post));
        if view_same && names_same {
            for (seen, post) in self.posts.iter_mut().zip(posts) {
                seen.at = on_disc(post.position, projection);
            }
        } else {
            let seen: Vec<Seen> = posts
                .iter()
                .map(|p| Seen { name: p.name.clone(), caption: caption(p), at: on_disc(p.position, projection) })
                .collect();
            let kept: Vec<Option<MapLabel>> = seen
                .iter()
                .map(|now| {
                    let was = self.posts.iter().position(|was| was.name == now.name && was.caption == now.caption)?;
                    self.placed.labels.get(was).filter(|_| view_same)?.clone()
                })
                .collect();
            let begun = std::time::Instant::now();
            self.placed = place_map_labels(&view(rig, layout, metrics, &seen, kept), &measure);
            self.posts = seen;
            self.layout = Some((layout, look));
            self.font = metrics.label_font_logical;
            eprintln!(
                "spawn map labels: {} posts at {}x{} font {:.1} in {:.1} ms: style {}, {} overlapping, {} past the disc, {} over a ring: {}",
                self.posts.len(),
                layout.width,
                layout.height,
                self.font,
                begun.elapsed().as_secs_f64() * 1000.,
                self.placed.style,
                self.placed.overlaps,
                self.placed.outside,
                self.placed.ringed,
                self.posts.iter().map(|p| format!("{}@{:.3},{:.3}", p.caption, p.at[0], p.at[1])).collect::<Vec<_>>().join(";"),
            );
        }
        let fresh = self.emphasis.len() != posts.len();
        self.emphasis.resize(posts.len(), 0.);
        for (value, post) in self.emphasis.iter_mut().zip(posts) {
            let target = f64::from(u8::from(picked == Some(post.name.as_str())));
            if fresh {
                *value = target;
            } else {
                *value += (target - *value) * (dt * 12.).min(1.);
            }
        }
    }
    /// The label of the post at `index` on the disc as `pose` shows it.
    pub fn live(&self, rig: &Rig, pose: Pose, index: usize) -> Option<LiveLabel> {
        let (layout, _) = self.layout?;
        let label = self.placed.labels.get(index)?.as_ref()?;
        let at = self.posts.get(index)?.at;
        let span = |pose: Pose| {
            let (a, b) = (rig.point(pose, -1., 0., layout), rig.point(pose, 1., 0., layout));
            (b[0] - a[0]).hypot(b[1] - a[1])
        };
        let size = span(pose) / span(rig.rest()).max(1e-6);
        let anchor = rig.point(pose, at[0], at[1], layout);
        let middle = [anchor[0] + label.offset[0] * size, anchor[1] + label.offset[1] * size];
        let emphasis = self.emphasis.get(index).copied().unwrap_or(0.);
        let half = [label.size[0] * 0.5, label.size[1] * 0.5];
        Some(LiveLabel {
            lines: label.lines.clone(),
            font: label.font,
            rect: [middle[0] - half[0], middle[1] - half[1], middle[0] + half[0], middle[1] + half[1]],
            scale: size * (1. + (EMPHASIS - 1.) * emphasis),
            emphasis,
            leader: label.leader.map(|l| {
                [
                    anchor[0] + l[0] * size,
                    anchor[1] + l[1] * size,
                    anchor[0] + l[2] * size,
                    anchor[1] + l[3] * size,
                ]
            }),
        })
    }
}

#[cfg(test)]
mod tests;
