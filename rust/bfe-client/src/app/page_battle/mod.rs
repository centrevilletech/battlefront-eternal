//! Page battle compositor. The existing controllers own actions and the HUD
//! owns map contents; this host supplies the independent preview camera/target.
pub(crate) mod appearance;
mod backdrop;
pub(crate) use backdrop::Backdrop;
mod director;
mod gpu;
mod labels;
pub(crate) use labels::LiveLabel;
mod rig;
mod textures;
use super::settings::AppSettingsStore;
use crate::scene::Scene;
use bfe_battle_ui::{
    shapes::{root_anchor, scale_xyz},
    spawn::{
        spawn_map_metrics, ClassicSpawnView, MapProjection, SpawnHitTarget, SpawnMapMetrics,
        SpawnModel, SpawnPostEntry,
    },
};
use bfe_render::{
    hud as draw,
    hud_model::{
        layout::{HudFrame as H, HudMapDraw as M, HudRing as R},
        MAP_DRAW, RINGS,
    },
};
use bfe_shell::page::{BattleLook, SpawnFacts, SpawnLayout, MAX_CLASSES};
use glow::HasContext;

/// Height in metres framed between the class caption and the team header.
pub(crate) const FIGURE_HEIGHT: f64 = 1.9;

pub(super) struct PageBattle {
    pub spawn: bool,
    pub scoreboard: bool,
    rig: rig::Rig,
    gpu: Option<gpu::Gpu>,
    was_open: bool,
    class: String,
    team: u8,
    pub layout: SpawnLayout,
    /// Resolved spawn map icon, label, and hit-target metrics for the current window and UI scale.
    pub map_metrics: SpawnMapMetrics,
    /// Device pixels per logical pixel (the battle sets it each frame).
    pub scale: f64,
    drag: [f64; 2],
    pub dt: f64,
    building: f64,
    pulse: f64,
    walker: bool,
    strength: f64,
    // A cut to another shot dips the battle behind to dark, fading at 3 per second (changed("cut")).
    dip: f64,
    pub age: f64,
    pub class_age: f64,
    pub team_age: f64,
    pub post_age: f64,
    pub class_id: usize,
    framed: bool,
    framing_look: usize,
    logo_spin: f64,
    logo_swap: f64,
    cursor: [f64; 2],
    pin_heights: Vec<f64>,
    // Seconds since each post's pin last rippled (ping), and the beam's flare after a pick.
    pin_waves: Vec<f64>,
    flare: f64,
    pins: Vec<gpu::Pin>,
    labels: labels::Labels,
    // The view the stage on screen was drawn in (a kept frame shows an older one).
    drawn: Option<rig::Pose>,
    kept: backdrop::Kept,
    behind: Backdrop,
    // Seconds since the stage was last drawn (a kept frame skips its draw).
    undrawn: f64,
    // The screen was opened: the next draw shows the unit from the start.
    fresh: bool,
    director: director::Director,
    post: Option<String>,
    pub shot: Option<bfe_battle_ui::spawn::CameraShot>,
    /// The stage has the 2004 look's room (a 2005 battle's stage stands in the battle behind).
    room: bool,
    /// Visibility multiplier for the stage as the spawn page fades out to the wave clock.
    fade: f64,
}
/// An explicitly named view wins. Unknown names retain the Classic
/// fallback; no override follows the front end that launched the battle.
fn page_view(front: &str, override_name: &str) -> bool {
    if override_name.is_empty() {
        !matches!(front, "classic" | "original")
    } else {
        override_name == "page"
    }
}
impl PageBattle {
    /// Builds the stage's procedural textures off the window's thread; call
    /// when a battle starts loading.
    pub fn prefetch() {
        textures::prefetch();
    }
    pub fn new(
        scene: &mut Scene,
        size: [i32; 2],
        settings: &AppSettingsStore,
    ) -> Result<Self, String> {
        let front = &settings.player.shell.menu_theme;
        let models = std::mem::take(&mut scene.menu_models);
        // A 2005 battle's content has neither the 2004 hologram models nor the
        // room's grid: its stage stands in the battle behind, without logos.
        let swbf2 = scene.is_swbf2();
        let grid = if swbf2 {
            None
        } else {
            Some(scene.menu_grid.ok_or("grid room texture is absent")?)
        };
        let gpu = gpu::Gpu::new(&mut scene.bridge, &models, grid)?;
        scene.menu_models.clear();
        scene.bridge.r.core.state.reset();
        let gpu = Some(gpu);
            let layout = SpawnLayout::new(size[0] as f64, size[1] as f64, SpawnFacts::default());
            let map_metrics = spawn_map_metrics([size[0] as f64, size[1] as f64], 1., layout.map);
            Ok(Self {
            // The 2005 game always takes the launcher: the Classic view is the 2004 game's own screen.
            spawn: gpu.is_some() && (swbf2 || page_view(front, &settings.interface.get_string("spawnScreenView"))),
            // The 2005 game's boards have only their page screens.
            scoreboard: gpu.is_some() && (swbf2 || page_view(front, &settings.interface.get_string("scoreboardView"))),
            room: !swbf2,
            rig: rig::Rig::new(),
            gpu,
            was_open: false,
            class: String::new(),
            team: 0,
            layout,
            map_metrics,
            scale: 1.,
            drag: [0.; 2],
            dt: 0.,
            building: -0.35,
            pulse: 1.,
            walker: false,
            strength: 0.,
            dip: 0.,
            age: 0.,
            class_age: 0.,
            team_age: 0.,
            post_age: 0.,
            class_id: 0,
            framed: false,
            framing_look: 2,
            logo_spin: 0.,
            logo_swap: 0.,
            cursor: [size[0] as f64 * 0.5, size[1] as f64 * 0.5],
            pin_heights: Vec::new(),
            pin_waves: Vec::new(),
            flare: 0.,
            pins: Vec::new(),
            labels: labels::Labels::default(),
            drawn: None,
            kept: backdrop::Kept::default(),
            behind: Backdrop::Draw,
            undrawn: 0.,
            fresh: false,
            director: director::Director::new(scene.spawn_shots.clone()),
            post: None,
            shot: if swbf2 { scene.spawn_shots.first().copied() } else { None },
            fade: 1.,
        })
    }
    /// The look the stage's backdrop takes: the 2004 look's room hides the
    /// battle, and a stage without the room shows the battle as the others do.
    fn stage_look(&self, look: usize) -> usize {
        if look == 0 && !self.room {
            1
        } else {
            look
        }
    }
    /// Gives a side its emblem from a picture where the content has no hologram model.
    pub fn add_flat_logo(&mut self, scene: &mut Scene, side: &str, texture: i32) -> Result<(), String> {
        match self.gpu.as_mut() {
            Some(gpu) => gpu.add_flat_logo(&mut scene.bridge, side, texture),
            None => Ok(()),
        }
    }
    pub fn dragging(&self) -> bool {
        self.rig.dragging
    }
    pub fn drag_start(&mut self, p: [f64; 2]) {
        self.rig.dragging = true;
        self.rig.turned = true;
        self.drag = p;
    }
    pub fn drag_move(&mut self, p: [f64; 2]) {
        self.cursor = p;
        self.rig.pointer(
            p[0] / self.layout.width * 2. - 1.,
            1. - p[1] / self.layout.height * 2.,
        );
        if self.rig.dragging {
            let k = 1080. / self.layout.height;
            self.rig.drag(
                (p[0] - self.drag[0]) * k,
                (p[1] - self.drag[1]) * k,
                self.dt.max(1. / 60.),
            );
            self.drag = p;
        }
    }
    pub fn drag_end(&mut self) {
        self.rig.release();
    }
    /// A post's point on the disc as the stage on screen shows it.
    pub fn pin_point(&self, post: &SpawnPostEntry, projection: MapProjection) -> [f64; 2] {
        let [x, y] = labels::on_disc(post.position, projection);
        self.rig.point(self.shown_pose(), x, y, self.layout)
    }
    fn shown_pose(&self) -> rig::Pose {
        self.drawn.unwrap_or_else(|| self.rig.now(self.strength))
    }
    /// The label of the post at `index` of the spawn port's posts, carried by the disc.
    pub fn label(&self, index: usize) -> Option<LiveLabel> {
        self.labels.live(&self.rig, self.shown_pose(), index)
    }
    /// How far the labels have come up with the disc, 0 to 1.
    pub fn labels_up(&self) -> f64 {
        ((self.strength - 0.35) / 0.5).clamp(0., 1.)
    }
    /// The map is drawn as the selected team sees it. These UI relations
    /// are refreshed from authority facts before the next ordinary HUD frame.
    pub fn map_team(hud: &mut bfe_render::hud_model::HudModel, team: u8) {
        let locals: [bool; bfe_render::hud_model::MAX_TEAMS] = std::array::from_fn(|other| {
            hud.input[bfe_render::hud_model::TEAMS
                + other * bfe_render::hud_model::layout::HudTeam::WORDS
                + bfe_render::hud_model::layout::HudTeam::LOCALS]
                != 0.
        });
        Self::map_team_with(
            hud,
            team,
            |other| {
                if other == 0 || (other != usize::from(team) && locals.get(other).copied().unwrap_or(false)) {
                    0.
                } else if other == usize::from(team) {
                    1.
                } else {
                    -1.
                }
            },
            |other| {
                if other == 0 {
                    0.
                } else if other != usize::from(team) && locals.get(other).copied().unwrap_or(false) {
                    3.
                } else if other == usize::from(team) {
                    1.
                } else {
                    2.
                }
            },
        );
    }

    /// Rewrites the HUD model's team and post relations for `team` on the selection map:
    /// `signed` supplies the radar's signed team relation (+1 friend, 0 neutral, -1 enemy),
    /// while `color` supplies the post color code (0 neutral, 1 friendly, 2 enemy, 3 locals).
    pub fn map_team_with(
        hud: &mut bfe_render::hud_model::HudModel,
        team: u8,
        signed: impl Fn(usize) -> f64,
        color: impl Fn(usize) -> f64,
    ) {
        use bfe_render::hud_model::{
            layout::{HudFrame as H, HudPost as P, HudPostCount as PC, HudTeam as T},
            MAX_POSTS, MAX_TEAMS, POSTS, TEAMS,
        };
        let input = &mut hud.input;
        input[H::VIEWER_TEAM] = team as f64;
        for other in 0..MAX_TEAMS {
            input[TEAMS + other * T::WORDS + T::RELATION] = signed(other);
        }
        for index in 0..(input[H::POSTS] as usize).min(MAX_POSTS) {
            let at = POSTS + index * P::WORDS;
            input[at + P::RELATION] = color(input[at + P::TEAM] as usize);
            input[at + P::TOWARD_RELATION] = color(input[at + P::TOWARD] as usize);
            let first = input[at + P::COUNTS] as usize;
            for i in 0..(input[at + P::COUNTS_LENGTH] as usize).min(MAX_TEAMS) {
                let at = first + i * PC::WORDS;
                input[at + PC::RELATION] = color(input[at + PC::TEAM] as usize);
            }
        }
    }

    /// RGB color for a command post hologram pin on the selection map.
    pub fn pin_color(swbf2: bool, owner: u8, team: u8) -> [f64; 3] {
        if owner == team {
            if swbf2 {
                [1. / 255., 86. / 255., 213. / 255.]
            } else {
                [32. / 255., 223. / 255., 32. / 255.]
            }
        } else if owner == 0 {
            [192. / 255., 192. / 255., 192. / 255.]
        } else {
            [223. / 255., 32. / 255., 32. / 255.]
        }
    }
    pub fn turned(&self) -> bool {
        self.rig.turned
    }
    pub fn closed(&mut self) {
        if self.was_open {
            eprintln!("page spawn view closed");
        }
        self.was_open = false;
        self.kept.forget();
        self.strength = 0.;
        self.rig.dragging = false;
        self.labels.forget();
        self.drawn = None;
    }
    /// The page put itself away while its player waits for a server battle's spawn wave (only the count shows):
    /// as a close, so bringing it back plays its entry again.
    pub fn put_away(&mut self) {
        if self.was_open {
            eprintln!("page spawn view put away for the wave");
        }
        self.was_open = false;
        self.kept.forget();
        self.strength = 0.;
        self.rig.dragging = false;
    }
    pub fn update(
        &mut self,
        dt: f64,
        model: &SpawnModel,
        port: &super::battle::LiveSpawnPort,
        size: [i32; 2],
        theme: &str,
        countdown: bool,
        first_life: bool,
        projection: MapProjection,
    ) {
        self.dt = dt;
        self.undrawn += dt;
        let goals = port.teams[usize::from(model.team == 2)]
            .objectives
            .iter()
            .filter(|s| !s.is_empty())
            .count();
        let previous_layout = self.layout;
        let roster = &port.rosters[usize::from(model.team == 2)];
        let mut facts = SpawnFacts {
            look: BattleLook::new(theme).index,
            goals,
            countdown,
            switchable: model.can_switch_teams(port),
            classes: roster.len().min(MAX_CLASSES),
            scale: self.scale,
            picked: model.class_index,
            ..SpawnFacts::default()
        };
        for (row, class) in facts.rows.iter_mut().zip(roster) {
            *row = class.weapons.len().clamp(1, 6).div_ceil(2) as u8;
        }
        self.layout = SpawnLayout::new(size[0] as f64, size[1] as f64, facts);
        self.map_metrics = spawn_map_metrics(
            [size[0] as f64 * self.scale, size[1] as f64 * self.scale],
            self.scale,
            self.layout.map,
        );
        let opening = !self.was_open;
        if opening {
            eprintln!(
                "page spawn view opened: team={} class={} post={}",
                model.team,
                model.class_index,
                model.post.as_deref().unwrap_or("none")
            );
            self.age = 0.;
            self.logo_swap = 0.;
            self.rig.open();
            self.building = -0.35;
            self.pulse = 1.;
            self.director.open(!self.room && first_life);
            self.post = None;
            self.fresh = true;
            self.labels.forget();
            self.drawn = None;
            self.was_open = true;
        }
        self.class_id = port.class_registry_ids[usize::from(model.team == 2)]
            .get(model.class_index)
            .copied()
            .unwrap_or(0);
        let class = port.rosters[usize::from(model.team == 2)]
            .get(model.class_index)
            .map_or("", |c| c.class_name.as_str());
        if self.team != model.team {
            self.team = model.team;
            self.team_age = 0.;
            self.logo_swap = 0.;
            if !opening {
                self.rig.changed(true);
            }
        }
        if self.class != class {
            self.class_age = 0.;
            if !opening {
                self.building = 0.;
            }
            self.pulse = 1.;
            self.walker = class.to_ascii_lowercase().contains("droideka");
            self.class.clear();
            self.class.push_str(class);
            if !opening {
                self.rig.changed(false);
            }
        }
        self.pin_waves.resize(port.posts.len(), f64::INFINITY);
        if self.post != model.post {
            if !opening {
                self.post_age = 0.;
            }
            self.post = model.post.clone();
            if let Some(i) = port
                .posts
                .iter()
                .position(|p| Some(p.name.as_str()) == self.post.as_deref())
            {
                self.pin_waves[i] = 0.;
                self.flare = 1.;
            }
            if let Some(post) = port
                .posts
                .iter()
                .find(|p| Some(p.name.as_str()) == self.post.as_deref())
            {
                self.director.follow(post.position);
            }
        }
        self.age += dt;
        self.class_age += dt;
        self.team_age += dt;
        self.post_age += dt;
        self.strength += (1. - self.strength) * (dt * 3.5).min(1.);
        self.building += dt;
        self.pulse = (self.pulse - dt * 1.6).max(0.);
        self.shot = self.director.update(dt);
        if self.director.take_cut() && self.strength > 0.5 && theme != "bf1" {
            self.dip = 1.;
        }
        self.dip = (self.dip - dt * 3.).max(0.);
        let look = BattleLook::new(theme).index;
        if !self.framed || previous_layout != self.layout || self.framing_look != look {
            self.rig.frame(self.layout, theme == "bf2");
            self.framed = true;
            self.framing_look = look;
        }
        self.logo_swap = (self.logo_swap + dt).min(0.4);
        self.logo_spin += if self.logo_swap < 0.4 {
            (-720f64).to_radians() * dt
        } else {
            (-14f64).to_radians() * dt
        };
        self.pin_heights.resize(port.posts.len(), 0.07);
        for wave in &mut self.pin_waves {
            *wave += dt;
        }
        self.flare = (self.flare - dt * 2.5).max(0.);
        self.rig.update(dt, size[0] as f64 / size[1] as f64);
        self.labels.update(
            &self.rig,
            self.layout,
            look,
            self.map_metrics,
            projection,
            &port.posts,
            model.post.as_deref(),
            dt,
        );
        self.behind = self.kept.choose(self.stage_look(look), dt);
    }
    pub fn pointer(&mut self, p: [f64; 2]) {
        self.cursor = p;
        self.rig.pointer(
            p[0] / self.layout.width * 2. - 1.,
            1. - p[1] / self.layout.height * 2.,
        );
        if self.rig.dragging {
            let k = 1080. / self.layout.height;
            self.rig.drag(
                (p[0] - self.drag[0]) * k,
                (p[1] - self.drag[1]) * k,
                self.dt,
            );
            self.drag = p;
        }
    }
    pub fn button(&mut self, p: [f64; 2], button: u8, down: bool) -> bool {
        if button != 0 {
            return false;
        }
        if !down {
            let was = self.rig.dragging;
            self.rig.release();
            return was;
        }
        let r = self.layout.figure;
        if p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3] {
            self.rig.dragging = true;
            self.rig.turned = true;
            self.drag = p;
            true
        } else {
            false
        }
    }
    /// The battlefield pass builds the same 360-unit map that the Page
    /// browser projects. Its temporary geometry never replaces the UI batch.
    pub fn map_texture(&self, scene: &mut Scene, _view: &ClassicSpawnView, ih: f64) {
        let Some(gpu) = self.gpu.as_ref() else { return };
        // A kept frame already shows the hologram.
        if self.behind == Backdrop::Reuse {
            return;
        }
        let bridge = &mut scene.bridge;
        let saved: [f64; M::WORDS] = bridge.hud_model.input[MAP_DRAW..MAP_DRAW + M::WORDS]
            .try_into()
            .unwrap();
        let mut m = bfe_render::interface::translate(root_anchor(ih), 512., ih * 0.5, 0.);
        m = scale_xyz(m, 1024. / 360., ih / 360., 1.);
        let values = &mut bridge.hud_model.input;
        let saved_map_scale = values[H::MAP_SCALE];
        let ring_count = (saved[M::RINGS] as usize).min(128);
        let mut saved_ring_sizes = [0.; 128];
        for (i, slot) in saved_ring_sizes.iter_mut().take(ring_count).enumerate() {
            let o = RINGS + i * R::WORDS;
            *slot = values[o + R::SIZE];
            values[o + R::SIZE] = self.map_metrics.holo_icon_units;
        }
        values[H::MAP_SCALE] = self.map_metrics.holo_icon_units / 6.;
        values[MAP_DRAW..MAP_DRAW + M::WORDS].fill(0.);
        values[MAP_DRAW + M::MATRIX..MAP_DRAW + M::MATRIX + 16].copy_from_slice(&m);
        values[MAP_DRAW + M::SIZE] = 360.;
        // Screen-space vector labels in battle.slint replace the tiny foreshortened bitmap
        // labels that otherwise blur under the tilted disc's chromatic split and scanlines.
        values[MAP_DRAW + M::LABELS] = 0.;
        values[MAP_DRAW + M::SPAWN] = 1.;
        values[MAP_DRAW + M::RINGS] = saved[M::RINGS];
        let mask = scene
            .online
            .as_ref()
            .and_then(|r| r.hud.names.get("map_mask").copied())
            .unwrap_or(0);
        // A 2005 battle's HUD lists a mask whose picture it never loads; masked by it
        // the whole map would vanish.
        let mask = if self.room || bridge.hud_model.asset(mask as u32).texture >= 0 { mask } else { 0 };
        let values = &mut bridge.hud_model.input;
        values[MAP_DRAW + M::MASK] = mask as f64;
        bridge.hud_model.build(2);
        bridge.hud_sync_batch(true);
        let viewport = [
            bridge.r.hud.input[draw::IN_VIEWPORT],
            bridge.r.hud.input[draw::IN_VIEWPORT + 1],
        ];
        bridge.r.hud.input[draw::IN_VIEWPORT] = 1024.;
        bridge.r.hud.input[draw::IN_VIEWPORT + 1] = 1024.;
        unsafe {
            let gl = &bridge.r.core.gl;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(gpu.target));
            gl.viewport(0, 0, 1024, 1024);
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(0., 0., 0., 0.);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        bridge.r.core.state.reset();
        bridge
            .r
            .hud
            .draw_to(&mut bridge.r.core, Some(gpu.target));
        bridge.r.hud.input[draw::IN_VIEWPORT..draw::IN_VIEWPORT + 2].copy_from_slice(&viewport);
        bridge.hud_model.input[MAP_DRAW..MAP_DRAW + M::WORDS].copy_from_slice(&saved);
        bridge.hud_model.input[H::MAP_SCALE] = saved_map_scale;
        for (i, &size) in saved_ring_sizes.iter().take(ring_count).enumerate() {
            bridge.hud_model.input[RINGS + i * R::WORDS + R::SIZE] = size;
        }
        unsafe {
            bridge
                .r
                .core
                .gl
                .bind_framebuffer(glow::FRAMEBUFFER, Some(scene.canvas.framebuffer));
            bridge
                .r
                .core
                .gl
                .viewport(0, 0, scene.size[0], scene.size[1]);
        }
        bridge.r.core.state.reset();
    }
    pub fn post_regions(
        &self,
        model: &SpawnModel,
        port: &super::battle::LiveSpawnPort,
        projection: MapProjection,
        ih: f64,
        regions: &mut Vec<([f64; 4], SpawnHitTarget)>,
    ) {
        for (index, post) in port.posts.iter().enumerate() {
            let Some(target) = port.post_target(model.team, index) else { continue };
            let p = self.pin_point(post, projection);
            let reach = self.map_metrics.hit_diameter_logical * 0.5;
            regions.push((
                self.layout
                    .interface([p[0] - reach, p[1] - reach, p[0] + reach, p[1] + reach], ih),
                target,
            ));
        }
    }
    pub fn set_fade(&mut self, fade: f64) {
        self.fade = fade.clamp(0., 1.);
    }
    pub fn draw(
        &mut self,
        scene: &mut Scene,
        class: usize,
        theme: &str,
        projection: MapProjection,
        model: &SpawnModel,
        port: &super::battle::LiveSpawnPort,
    ) -> Result<(), String> {
        let Some(gpu) = self.gpu.as_mut() else { return Ok(()) };
        let pose = self.rig.now(self.strength);
        self.drawn = Some(pose);
        let look = BattleLook::new(theme);
        let aspect = self.layout.width / self.layout.height;
        let fade = self.fade;
        let strength = self.strength * fade;
        gpu.before(
            &mut scene.bridge,
            &self.rig,
            aspect,
            look.index,
            strength,
            self.dip,
        );
        unsafe {
            scene.bridge.r.core.gl.depth_mask(true);
            scene.bridge.r.core.gl.clear(glow::DEPTH_BUFFER_BIT);
        }
        let dt = std::mem::take(&mut self.undrawn);
        gpu.projector(
            &mut scene.bridge,
            &self.rig,
            look.index,
            strength,
            self.pulse,
            dt,
        );
        let scale = if self.walker { 0.9 } else { 1. };
        let locked = port.mission.specialist(model.team, model.class_index).is_some()
            && !port.rosters[usize::from(model.team == 2)].get(model.class_index).is_some_and(|entry| entry.eligible);
        let walker = scene.online.as_ref().is_some_and(|units| units.has_walker_model(class));
        let saber_enhanced = scene.saber_enhanced;
        // A unit shown again starts over: its reload plays at once. A 2005
        // battle draws soldiers and droidekas by two stages; the one not
        // drawn forgets what it last showed.
        let fresh = std::mem::take(&mut self.fresh);
        let soldier_stage = !walker && scene.characters.is_some();
        if let Some(online) = scene.online.as_mut().filter(|_| fresh || soldier_stage) {
            online.restart_preview();
        }
        if let Some(characters) = scene.characters.as_mut().filter(|_| fresh || !soldier_stage) {
            characters.restart_preview();
        }
        // Opaque stage props (unit figure and emblems) leave as the fade away begins so they never sit opaque over
        // the fading backdrop and count panel.
        if fade >= 0.999 {
            if let Some(characters) = scene.characters.as_mut().filter(|_| !walker) {
                // The 2005 soldier stage uses the same model and attachments as the battle.
                characters.set_saber_enhanced(saber_enhanced);
                let records = characters.preview(
                    &mut scene.bridge,
                    class,
                    &self.rig.parent(scale),
                    dt,
                    &self.rig.inverse,
                    &self.rig.projection,
                    look.index,
                    self.building,
                );
                scene.draw_deployment_figure(records, locked)?;
            } else if let Some(online) = &mut scene.online {
                let records = online.preview(
                    &mut scene.bridge,
                    class,
                    &self.rig.parent(scale),
                    dt,
                    &self.rig.inverse,
                    &self.rig.projection,
                    look.index,
                    self.building,
                );
                scene.draw_deployment_figure(records..records, locked)?;
            }
        }
        self.pins.clear();
        for (index, post) in port.posts.iter().enumerate() {
            let [x, y] = labels::on_disc(post.position, projection);
            let picked = model.post.as_deref() == Some(post.name.as_str());
            let own = post.owner == model.team;
            let point = self.rig.point(pose, x, y, self.layout);
            let hover_reach = self.map_metrics.hit_diameter_logical * 0.5;
            let hovered = (point[0] - self.cursor[0]).hypot(point[1] - self.cursor[1]) < hover_reach;
            let target = if picked {
                0.42
            } else if hovered {
                0.26
            } else if own {
                0.12
            } else {
                0.07
            };
            let height = &mut self.pin_heights[index];
            *height += (target - *height) * (dt * 9.).min(1.);
            self.pins.push(gpu::Pin {
                x,
                y,
                height: *height,
                scale: self.map_metrics.pin_scale,
                picked,
                wave: self.pin_waves[index],
                // Friendly blue in Battlefront II, green in Battlefront (2004); red for enemies, gray for neutral.
                color: Self::pin_color(!self.room, post.owner, model.team),
            });
        }
        gpu.map(
            &mut scene.bridge,
            &self.rig,
            look.index,
            strength,
            self.flare,
            &self.pins,
        );
        if fade >= 0.999 {
            let sides = &port.teams;
            // The other team's emblem wakes (larger, opaque, spinning the other way) while the pointer is over
            // its plate or emblem and the player may switch to it (hoverTeam / woken).
            let woken = if model.can_switch_teams(port) {
                let l = self.layout;
                let boxed = (l.height * 0.074).clamp(46., 80.) + l.width * 0.007;
                (0..2).find(|&i| {
                    let plate = l.teams[i];
                    let (left, right) = if i == 0 {
                        (plate[0] - boxed, plate[2])
                    } else {
                        (plate[0], plate[2] + boxed)
                    };
                    i as u8 + 1 != model.team
                        && self.cursor[0] >= left
                        && self.cursor[0] <= right
                        && self.cursor[1] >= plate[1]
                        && self.cursor[1] <= plate[3]
                })
            } else {
                None
            };
            gpu.logos(
                &mut scene.bridge,
                &self.rig,
                self.layout,
                model.team,
                self.logo_spin,
                self.logo_swap / 0.4,
                woken,
                [sides[0].side.as_str(), sides[1].side.as_str()],
            );
        }
        scene.bridge.r.core.state.reset();
        Ok(())
    }
    pub fn direct(&self, view: &mut crate::scene::View) {
        if let Some(shot) = self.shot {
            view.values[16..32].copy_from_slice(&director::inverse(shot));
            if let Some(index) = bfe_render::shader::FRAME_MEMBERS
                .iter()
                .position(|(name, _)| *name == "cameraPosition")
            {
                let at = bfe_render::shader::FRAME_OFFSETS[index];
                view.values[at..at + 3].copy_from_slice(&shot.position);
            }
        }
    }
    /// What goes under the screen's chrome this frame (backdrop.rs), chosen in update().
    pub fn backdrop(&self) -> Backdrop {
        self.behind
    }
    /// After the battle and the stage were drawn under the chrome.
    pub fn drawn_behind(&mut self, scene: &Scene) {
        self.kept.keep(&scene.bridge.r.core.gl, scene.canvas.framebuffer, scene.size);
    }
    /// Instead of drawing the battle (and, for a kept frame, the stage) under the chrome.
    pub fn show_behind(&self, scene: &mut Scene, choice: Backdrop) {
        self.kept.show(&scene.bridge.r.core.gl, scene.canvas.framebuffer, scene.size, choice);
        scene.bridge.r.core.state.reset();
    }
    pub fn dispose(&mut self, scene: &Scene) {
        self.kept.release(&scene.bridge.r.core.gl);
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn view_selection_retains_explicit_classic() {
        assert!(super::page_view("eternal", ""));
        assert!(super::page_view("bf1", ""));
        assert!(!super::page_view("classic", ""));
        assert!(!super::page_view("eternal", "classic"));
        assert!(super::page_view("classic", "page"));
        assert!(!super::page_view("eternal", "unknown"));
    }

    #[test]
    fn selection_map_team_relations_and_pin_colors_match_each_game() {
        use bfe_render::hud_model::{
            layout::{HudFrame as H, HudPost as P, HudTeam as T, HudUnit as U},
            HudModel, BLUE, GREEN, POSTS, RED, TEAMS, UNITS, YELLOW,
        };
        let mut hud = HudModel::new();
        hud.friendly_blue = true;
        for (id, asset) in hud.assets.iter_mut().enumerate() {
            asset.texture = id as i32;
            asset.ready = true;
            asset.width = 32.;
            asset.height = 32.;
        }
        hud.input[H::HEIGHT] = 768.;
        hud.input[H::MAP] = 1.;
        hud.input[H::MAP_HALF] = 100.;
        hud.input[H::MAP_SCALE] = 2.5;
        hud.input[H::MAP_IMAGE] = 40.;
        hud.input[H::HAS_VIEWER] = 1.;
        hud.input[H::HAS_CONTROL] = 1.;
        hud.input[H::CONTROL_SCAN] = 100.;
        hud.input[TEAMS + 3 * T::WORDS + T::LOCALS] = 1.;
        for (slot, team) in [(0, 1.), (1, 2.), (2, 3.)] {
            let o = UNITS + slot * U::WORDS;
            hud.input[o + U::ID] = (slot + 1) as f64;
            hud.input[o + U::GENERATION] = 1.;
            hud.input[o + U::TEAM] = team;
            hud.input[o + U::ALIVE] = 1.;
            hud.input[o + U::HAS_POSITION] = 1.;
            hud.input[o + U::SOLDIER] = 1.;
            hud.input[o + U::HAS_MAP_TEXTURE] = 1.;
            hud.input[o + U::TEXTURE] = 50. + slot as f64;
            hud.input[o + U::SCALE] = 1.;
            hud.input[o + U::X] = 10. * (slot as f64 + 1.);
            hud.input[o + U::VISUAL_X] = 10. * (slot as f64 + 1.);
            hud.input[TEAMS + team as usize * T::WORDS + T::TICKETS] = 100.;
            hud.input[TEAMS + team as usize * T::WORDS + T::LIVING] = f64::NAN;
        }
        hud.input[H::UNITS] = 3.;
        for (idx, team) in [1., 2., 0.].into_iter().enumerate() {
            let o = POSTS + idx * P::WORDS;
            hud.input[o + P::MAPPED] = 1.;
            hud.input[o + P::ACTIVE] = 1.;
            hud.input[o + P::TEAM] = team;
        }
        hud.input[H::POSTS] = 3.;
        for viewer in [1u8, 2u8] {
            super::PageBattle::map_team(&mut hud, viewer);
            let enemy = if viewer == 1 { 2 } else { 1 };
            // Radar reads signed relations (+1 friend, -1 enemy, 0 neutral); writing 2 would mark enemies friendly.
            assert_eq!(hud.input[TEAMS + usize::from(viewer) * T::WORDS + T::RELATION], 1.);
            assert_eq!(hud.input[TEAMS + enemy * T::WORDS + T::RELATION], -1.);
            assert_eq!(hud.input[TEAMS + 3 * T::WORDS + T::RELATION], 0.);
            assert_eq!(hud.input[POSTS + (usize::from(viewer) - 1) * P::WORDS + P::RELATION], 1.);
            assert_eq!(hud.input[POSTS + (enemy - 1) * P::WORDS + P::RELATION], 2.);
            assert_eq!(hud.input[POSTS + 2 * P::WORDS + P::RELATION], 0.);
            hud.input[H::LAYER] = 1.;
            hud.input[H::SPAWN_MAP] = 1.;
            hud.update();
            hud.build(0);
            let tint = |tex: u32| {
                let d = hud.batch.draws.iter().find(|d| d.texture == tex).unwrap();
                let q = (d.first / 6) as usize;
                [hud.batch.tint[q * 16], hud.batch.tint[q * 16 + 1], hud.batch.tint[q * 16 + 2], hud.batch.tint[q * 16 + 3]]
            };
            let (ally_tex, foe_tex) = if viewer == 1 { (50, 51) } else { (51, 50) };
            assert_eq!(tint(ally_tex), BLUE.map(|v| v as f32));
            assert_eq!(tint(foe_tex), RED.map(|v| v as f32));
            assert_eq!(tint(52), YELLOW.map(|v| v as f32));
        }
        assert_eq!(super::PageBattle::pin_color(true, 2, 2), [BLUE[0], BLUE[1], BLUE[2]]);
        assert_eq!(super::PageBattle::pin_color(false, 2, 2), [GREEN[0], GREEN[1], GREEN[2]]);
        assert_eq!(super::PageBattle::pin_color(true, 1, 2), [RED[0], RED[1], RED[2]]);
        assert_eq!(super::PageBattle::pin_color(true, 0, 2), [192. / 255.; 3]);
    }
}
