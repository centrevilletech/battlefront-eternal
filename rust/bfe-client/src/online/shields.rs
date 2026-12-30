//! The droidekas' shield bubbles, Enhanced or
//! Classic as the player's droidekaEffects setting says. Each drawn droideka
//! has one: it grows in when the shield goes up,
//! shows its charge, flares where a hit lands and shrinks away when the
//! shield drops. The bubble's fade, pop, flash and hit history are the
//! shared owner's (bfe_presentation::unit_effects::shield); this is its
//! page: the class's shield settings, the effect library's look, and one
//! sphere model drawn once for every visible bubble.
use crate::render_bridge::Bridge;
use bfe_content::Value;
use bfe_sim::combat::defs::Bubble;
use bfe_content_native::BattleContent;
use bfe_presentation::{unit_effects::shield::Shield, visual_effects_layout::shield_frame as f};
use bfe_render::{effect_layout as layout, effects as render};
use std::collections::BTreeMap;
use three::{Matrix4, Quaternion, Vector3};

// Droidekas drawn at once; a battle fields a handful.
pub const BUBBLES: usize = 64;

// A class's shield weapon: where the bubble sits over the body, its size
// when the class sets one, the charge it holds, and its look.
#[derive(Clone, Copy)]
struct Class {
    offset: [f64; 3],
    radius: Option<f64>,
    max: f64,
    look: usize,
    // An enabled mod changed the shield: the Enhanced look steps aside for it.
    own: bool,
}
// A Shield effect's settings (Effects.shields), with the renderer model that
// draws it and the material values the model starts from.
struct Look {
    image: Option<usize>,
    spheres: [u32; 2],
    radius: Option<f64>,
    height: Option<f64>,
    fade_in: f64,
    fade_out: f64,
    model: u32,
    values: Vec<f32>,
    // The Enhanced look's emission veil just outside the field: a coarser
    // sphere drawn additive from the front, with its own material values.
    aura: u32,
    aura_values: Vec<f32>,
}
// What a droideka shows this frame, read from its drawn body and its record.
pub struct Facts {
    pub class: usize,
    pub position: [f64; 3],
    pub yaw: f64,
    pub value: f64,
    pub on: bool,
    pub dead: bool,
    pub rolled: bool,
}
// Where each live value sits in the model's material values.
#[derive(Default)]
struct Fields {
    projection: usize,
    view: usize,
    time: usize,
    fade: usize,
    charge: usize,
    enhanced: usize,
    birth: usize,
    inside: usize,
    flash: usize,
    color: usize,
    specular: usize,
    sun_direction: usize,
    sun_color: usize,
    impacts: usize,
    powers: usize,
    blasts: usize,
    length: usize,
}
// The same for the aura's shorter list.
#[derive(Default)]
struct AuraFields {
    projection: usize,
    time: usize,
    fade: usize,
    birth: usize,
    inside: usize,
    flash: usize,
    length: usize,
}
pub struct Shields {
    // Each class's shield, by the class's registry id; None for a class
    // without a shield weapon or whose look the library lacks.
    classes: Vec<Option<Class>>,
    // Collision follows the weapon, even if its effect is missing or fading.
    collision: Vec<Option<Bubble>>,
    looks: Vec<Look>,
    fields: Fields,
    aura: AuraFields,
    /// The Enhanced look (`droidekaEffects` is not "classic"): the shell
    /// pops open and snaps shut, and the aura is drawn.
    pub enhanced: bool,
    // A bounded pool: a droideka takes a bubble when its body is first
    // drawn and returns it when the body is no longer anyone's.
    bubbles: Vec<Shield>,
    free: Vec<usize>,
    // The sun's direction and colour, which light the shell.
    sun: ([f64; 3], [f64; 3]),
    // Where the frame's material values start in the renderer's effect data.
    data: usize,
    // Bubbles drawn so far this frame; each has its own row of values.
    drawn: usize,
    /// Hits flared so far, and bubbles handed to the renderer.
    pub flared: u64,
    pub draws: u64,
}
/// Where a shield weapon puts its bubble over the body (ShieldBubble.facts: `offset?.[0] ?? 0`,
/// `?.[1] ?? 1`, `?.[2] ?? 0`). The 2004 side files give ShieldOffset as a list of numbers; a
/// 2005 class gives it as its text ("0.0 1.0 0.125"), read the same way.
fn shield_offset(shield: &Value) -> [f64; 3] {
    let at = |i: usize| match shield.get("ShieldOffset") {
        Some(Value::Array(list)) => list.get(i).and_then(Value::as_f64),
        Some(Value::String(text)) => text.split_whitespace().nth(i).and_then(|word| word.parse().ok()).filter(|v: &f64| v.is_finite()),
        _ => None,
    };
    [at(0).unwrap_or(0.), at(1).unwrap_or(1.), at(2).unwrap_or(0.)]
}

/// Every Shield effect's texture, for the particle owner to load with its own.
pub fn textures(content: &BattleContent) -> Vec<String> {
    looks(content).into_iter().filter_map(|(_, look)| look.get("Texture").and_then(Value::as_str).map(str::to_string)).collect()
}
// Effects' `shields` table: each effect of the merged
// library whose definitions hold a Shield, by name.
fn looks(content: &BattleContent) -> Vec<(String, Value)> {
    let battle = &content.content.battle;
    let mut libraries = vec![battle.props.as_ref().and_then(|v| v.get("effects")), content.visual_effects().get("effects")];
    for side in battle.sides.iter().skip(1) {
        libraries.push(side.fx.as_ref().and_then(|v| v.get("effects")));
    }
    libraries.push(battle.side_fx.as_ref().and_then(|v| v.get("effects")));
    libraries.push(battle.vehicle_def.as_ref().and_then(|v| v.get("effects")));
    let library = bfe_content_native::effects::merge(libraries);
    let mut out = Vec::new();
    for (name, group) in library.as_object().into_iter().flat_map(|o| o.entries()) {
        if let Some(look) = group.as_array().into_iter().flatten().find_map(|def| def.get("shield").filter(|v| v.truthy())) {
            out.push((name.to_string(), look.clone()));
        }
    }
    out
}
impl Shields {
    // `images` are the textures the particle owner loaded, by name; `data`
    // is the first float of the effect data nothing else writes.
    pub fn new(
        content: &BattleContent,
        bridge: &mut Bridge,
        textures: &[u32],
        images: &BTreeMap<String, usize>,
        data: usize,
    ) -> Result<Self, String> {
        let shadow_cascades = bridge.shadow_cascades();
        let defs = content.defs()?;
        let authored = looks(content);
        let number = |v: &Value, key: &str| v.get(key).and_then(Value::as_f64);
        let mut classes = vec![None; defs.registry.classes.len() + 1];
        let mut collision = vec![None; classes.len()];
        // Looks already given a model, by their place in the library.
        let mut made: Vec<(usize, usize)> = Vec::new();
        let mut list = Vec::new();
        // The model's material values, in the catalog's order.
        let mut fields = Fields::default();
        for &(name, size) in layout::PRODUCERS[layout::ACTOR_SHIELD].1 {
            let at = fields.length;
            fields.length += size as usize;
            match name {
                "projectionMatrix" => fields.projection = at,
                "viewMatrix" => fields.view = at,
                "shieldTime" => fields.time = at,
                "shieldFade" => fields.fade = at,
                "charge" => fields.charge = at,
                "enhanced" => fields.enhanced = at,
                "birth" => fields.birth = at,
                "inside" => fields.inside = at,
                "flash" => fields.flash = at,
                "fieldColor" => fields.color = at,
                "specularColor" => fields.specular = at,
                "sunDirection" => fields.sun_direction = at,
                "sunColor" => fields.sun_color = at,
                "impacts" => fields.impacts = at,
                "powers" => fields.powers = at,
                "blasts" => fields.blasts = at,
                _ => {}
            }
        }
        let mut aura = AuraFields::default();
        for &(name, size) in layout::PRODUCERS[layout::ACTOR_AURA].1 {
            match name {
                "projectionMatrix" => aura.projection = aura.length,
                "shieldTime" => aura.time = aura.length,
                "shieldFade" => aura.fade = aura.length,
                "birth" => aura.birth = aura.length,
                "inside" => aura.inside = aura.length,
                "flash" => aura.flash = aura.length,
                _ => {}
            }
            aura.length += size as usize;
        }
        // a walker's bubble takes the look its shield weapon names.
        for class in &defs.classes {
            let Some(id) = class.registry_id else {
                continue;
            };
            let Some(weapon) = class.weapons.iter().map(|w| &defs.weapons[*w]).find(|w| w.record.get("base").and_then(Value::as_str) == Some("shield"))
            else {
                continue;
            };
            let shield = &weapon.record;
            collision[id as usize] = shield_body(shield);
            // An enabled mod that changed the shield (its weapon's effect, the effect or its picture)
            // keeps it as the mod has it: the Enhanced shell and aura step aside.
            let changes = &content.mod_changes;
            let effect = shield.get("ShieldEffect").and_then(Value::as_str);
            let own = weapon.class.is_some_and(|name| changes.class_look("wpnc", defs.names.text(name), &["base", "ShieldEffect"]))
                || effect.is_some_and(|name| changes.effect(name))
                || effect
                    .and_then(|name| authored.iter().find(|(known, _)| known == name))
                    .and_then(|(_, look)| look.get("Texture").and_then(Value::as_str))
                    .is_some_and(|texture| changes.picture(texture));
            if own {
                super::mod_look("droideka shield", defs.names.text(class.name));
            }
            let Some(source) = authored.iter().position(|(name, _)| Some(name.as_str()) == shield.get("ShieldEffect").and_then(Value::as_str)) else {
                continue;
            };
            let look = match made.iter().find(|(known, _)| *known == source) {
                Some((_, look)) => *look,
                None => {
                    let look = &authored[source].1;
                    // ShieldBubble: a unit sphere, 80 by 48 segments, with
                    // the look's field and specular colours.
                    let sphere = bridge
                        .actor_source(r#"{"kind":"sphere","radius":1,"widthSegments":80,"heightSegments":48}"#, &[], &[])?
                        .ok_or("shield sphere refused")?;
                    let colors = |key: &str| {
                        look.get(key).and_then(Value::as_array).map(|c| c.iter().map(|v| v.as_f64().unwrap_or(0.)).collect::<Vec<_>>())
                    };
                    let policy = serde_json::json!({"Color": colors("Color"), "SpecularColor": colors("SpecularColor")}).to_string();
                    let image = look.get("Texture").and_then(Value::as_str).and_then(|name| images.get(name)).copied();
                    let texture = image.map_or(-1, |image| textures[image] as i32);
                    let row = bridge.actor_effect(sphere, layout::ACTOR_SHIELD as u32, shadow_cascades > 0, false, texture, &policy)?;
                    if row.len() != 4 + fields.length {
                        return Err("shield model values differ from the catalog".into());
                    }
                    // The aura's sphere is 48 by 24, as ShieldBubble makes it.
                    let veil = bridge
                        .actor_source(r#"{"kind":"sphere","radius":1,"widthSegments":48,"heightSegments":24}"#, &[], &[])?
                        .ok_or("shield aura sphere refused")?;
                    let spheres = [sphere, veil];
                    let veil = bridge.actor_effect(veil, layout::ACTOR_AURA as u32, shadow_cascades > 0, false, texture, &policy)?;
                    if veil.len() != 4 + aura.length {
                        return Err("shield aura values differ from the catalog".into());
                    }
                    list.push(Look {
                        image,
                        spheres,
                        radius: number(look, "Radius"),
                        height: number(look, "Height"),
                        fade_in: number(look, "FadeIn").unwrap_or(0.),
                        fade_out: number(look, "FadeOut").unwrap_or(0.),
                        model: row[0] as u32,
                        values: row[4..].iter().map(|v| *v as f32).collect(),
                        aura: veil[0] as u32,
                        aura_values: veil[4..].iter().map(|v| *v as f32).collect(),
                    });
                    made.push((source, list.len() - 1));
                    list.len() - 1
                }
            };
            classes[id as usize] = Some(Class {
                offset: shield_offset(shield),
                radius: number(shield, "ShieldRadius"),
                max: number(shield, "MaxShield").unwrap_or(0.),
                look,
                own,
            });
        }
        bridge.fx_reserve((data + BUBBLES * (fields.length + aura.length)) as u32);
        // The sun as the scene's lighting sets it for every lit material.
        let lighting = &content.map["lighting"];
        let mut sun = Vector3::new(0., -1., 0.);
        if let Ok(v) = serde_json::from_value::<[f64; 3]>(lighting["sunDirection"].clone()) {
            sun.set(v[0], v[1], v[2]).normalize();
        }
        let color = std::array::from_fn(|i| lighting["sunColor"][i].as_f64().unwrap_or(128.) / 255.);
        Ok(Self {
            classes,
            collision,
            looks: list,
            fields,
            aura,
            enhanced: true,
            bubbles: (0..BUBBLES).map(|_| Shield::default()).collect(),
            free: (0..BUBBLES).rev().collect(),
            sun: ([sun.x, sun.y, sun.z], color),
            data,
            drawn: 0,
            flared: 0,
            draws: 0,
        })
    }
    pub fn blocks(&self, facts: Facts, from: &Vector3, along: &Vector3, reach: f64) -> bool {
        self.collision.get(facts.class).copied().flatten().is_some_and(|body| {
            facts.on && !facts.dead && !facts.rolled && facts.value > 0.
                && bfe_sim::units::shapes::segment_bubble(from, along, reach,
                    &body.center(facts.position, facts.yaw), facts.yaw, &body.radii).is_some()
        })
    }
    /// One past the last float of effect data this owner writes.
    pub fn end(&self) -> usize {
        self.data + BUBBLES * (self.fields.length + self.aura.length)
    }
    /// A bubble for a droideka of this class as its body is first drawn, None
    /// for a class without a shield look or when every bubble is out.
    pub fn take(&mut self, class: usize) -> Option<usize> {
        self.classes.get(class).copied().flatten()?;
        let bubble = self.free.pop()?;
        self.bubbles[bubble] = Shield::default();
        Some(bubble)
    }
    pub fn release(&mut self, bubble: usize) {
        self.free.push(bubble);
    }
    // ShieldBubble.facts: what the bubble reads of its droideka. The look's
    // Radius and Height stand in where the class sets no ShieldRadius.
    fn facts(&mut self, bubble: usize, facts: &Facts) -> Option<usize> {
        let class = self.classes.get(facts.class).copied().flatten()?;
        let look = &self.looks[class.look];
        let x = &mut self.bubbles[bubble].input;
        x[f::POSITION..f::POSITION + 3].copy_from_slice(&facts.position);
        x[f::YAW] = facts.yaw;
        x[f::OFFSET..f::OFFSET + 3].copy_from_slice(&class.offset);
        x[f::RADIUS] = class.radius.or(look.radius).unwrap_or(1.25);
        x[f::HEIGHT] = look.height.unwrap_or(x[f::RADIUS]);
        x[f::MAX] = class.max;
        x[f::VALUE] = facts.value;
        x[f::ON] = facts.on as u8 as f64;
        x[f::DEAD] = facts.dead as u8 as f64;
        x[f::ROLLED] = facts.rolled as u8 as f64;
        x[f::ENHANCED] = (self.enhanced && !class.own) as u8 as f64;
        x[f::FADE_IN] = look.fade_in;
        x[f::FADE_OUT] = look.fade_out;
        Some(class.look)
    }
    /// ShieldBubble.hit: the shield took `amount` from `source` (None for a
    /// hit without a direction); a blast marks its own kind of flare.
    pub fn hit(&mut self, bubble: usize, facts: &Facts, amount: f64, source: Option<[f64; 3]>, explosion: bool) {
        if self.facts(bubble, facts).is_none() {
            return;
        }
        let owner = &mut self.bubbles[bubble];
        owner.input[f::COMMAND] = 1.;
        owner.input[f::AMOUNT] = amount;
        owner.input[f::HAS_SOURCE] = source.is_some() as u8 as f64;
        if let Some(source) = source {
            owner.input[f::SOURCE..f::SOURCE + 3].copy_from_slice(&source);
        }
        owner.input[f::EXPLOSION] = explosion as u8 as f64;
        owner.frame();
        self.flared += 1;
    }
    /// The shell as last drawn, while any of it shows: its centre and its
    /// radii, which an arc that strikes the droideka lands on.
    pub fn shell(&self, bubble: usize) -> Option<([f64; 3], [f64; 3])> {
        let x = &self.bubbles[bubble].input;
        (x[f::ON] != 0. && x[f::VISIBLE] != 0.)
            .then(|| (std::array::from_fn(|axis| x[f::CENTER + axis]), std::array::from_fn(|axis| x[f::SCALE + axis])))
    }
    /// Unit.undraw: a body no longer drawn shows no bubble.
    pub fn hide(&mut self, bubble: usize) {
        self.bubbles[bubble].input[f::COMMAND] = 2.;
        self.bubbles[bubble].frame();
    }
    /// The first bubble of a frame restarts the frame's draws.
    pub fn begin(&mut self) {
        self.drawn = 0;
    }
    /// ShieldBubble.update, then its draw when any of it shows: the sphere
    /// at the bubble's centre and size, with the frame's camera (`camera`:
    /// the projection matrix, then the view matrix) and the bubble's values.
    pub fn update(&mut self, bubble: usize, facts: &Facts, dt: f64, eye: [f64; 3], camera: &[f64], bridge: &mut Bridge) {
        let Some(look) = self.facts(bubble, facts) else {
            return;
        };
        // An ordinary update: the fade, pop and flash advance by the frame.
        let owner = &mut self.bubbles[bubble];
        owner.input[f::DT] = dt;
        owner.input[f::COMMAND] = 0.;
        owner.frame();
        // Wholly faded out, nothing of it is drawn.
        if owner.input[f::VISIBLE] == 0. {
            return;
        }
        let draws = bridge.r.effects.input[render::IN_DRAWS] as usize;
        if self.drawn == BUBBLES || draws + 2 > render::MAX_DRAWS {
            return;
        }
        // ShieldBubble.prepareActor: whether the camera is inside the shell.
        owner.input[f::CAMERA..f::CAMERA + 3].copy_from_slice(&eye);
        owner.input[f::COMMAND] = 3.;
        owner.frame();
        let x = &owner.input;
        let look = &self.looks[look];
        let fields = &self.fields;
        let at = self.data + self.drawn * (fields.length + self.aura.length);
        let values = &mut bridge.r.effects.data[at..at + fields.length];
        // The look's standing values (its colours, whether it has a map),
        // then what this bubble shows now.
        values.copy_from_slice(&look.values);
        for (slot, value) in values[fields.projection..fields.projection + 16].iter_mut().zip(&camera[..16]) {
            *slot = *value as f32;
        }
        for (slot, value) in values[fields.view..fields.view + 16].iter_mut().zip(&camera[16..32]) {
            *slot = *value as f32;
        }
        values[fields.time] = x[f::TIME] as f32;
        values[fields.fade] = x[f::FADE] as f32;
        values[fields.charge] = x[f::CHARGE] as f32;
        values[fields.enhanced] = x[f::ENHANCED] as f32;
        values[fields.birth] = x[f::BIRTH] as f32;
        values[fields.inside] = x[f::INSIDE] as f32;
        values[fields.flash] = x[f::FLASH] as f32;
        for axis in 0..3 {
            values[fields.sun_direction + axis] = self.sun.0[axis] as f32;
            values[fields.sun_color + axis] = self.sun.1[axis] as f32;
        }
        for (slot, value) in values[fields.impacts..fields.impacts + 24].iter_mut().zip(&owner.impacts) {
            *slot = *value as f32;
        }
        values[fields.powers..fields.powers + 6].copy_from_slice(&owner.powers);
        values[fields.blasts..fields.blasts + 6].copy_from_slice(&owner.blasts);
        // The unit sphere at the bubble's centre, scaled to its radius and
        // height times the pop.
        let center = Vector3::new(x[f::CENTER], x[f::CENTER + 1], x[f::CENTER + 2]);
        let mut matrix = Matrix4::default();
        matrix.compose(&center, &Quaternion::default(), &Vector3::new(x[f::SCALE], x[f::SCALE + 1], x[f::SCALE + 2]));
        let matrix_at = (super::effect_slots::SHIELDS + 2 * self.drawn) * 16;
        bridge.r.effects.matrices[matrix_at..matrix_at + 16].copy_from_slice(&matrix.elements);
        // The mesh sorts as three sorts it: render order 4, by its centre.
        let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
        row.fill(0.);
        row[..3].copy_from_slice(&[render::KIND_MODEL as f64, look.model as f64, matrix_at as f64]);
        row[3] = at as f64;
        row[render::DRAW_KEY + 1] = 4.;
        row[render::DRAW_KEY + 2..render::DRAW_KEY + 5].copy_from_slice(&[center.x, center.y, center.z]);
        row[render::DRAW_KEY + 5] = (self.drawn + 1) as f64;
        let mut draws = draws + 1;
        // The aura hangs on the shell, a little larger (`scale.setScalar
        // (1.035)`), and reads the shell's own inside test.
        if x[f::AURA] != 0. {
            let scale = Vector3::new(x[f::SCALE] * 1.035, x[f::SCALE + 1] * 1.035, x[f::SCALE + 2] * 1.035);
            matrix.compose(&center, &Quaternion::default(), &scale);
            bridge.r.effects.matrices[matrix_at + 16..matrix_at + 32].copy_from_slice(&matrix.elements);
            let aura = &self.aura;
            let values_at = at + fields.length;
            let values = &mut bridge.r.effects.data[values_at..values_at + aura.length];
            values.copy_from_slice(&look.aura_values);
            for (slot, value) in values[aura.projection..aura.projection + 16].iter_mut().zip(&camera[..16]) {
                *slot = *value as f32;
            }
            values[aura.time] = x[f::TIME] as f32;
            values[aura.fade] = x[f::FADE] as f32;
            values[aura.birth] = x[f::BIRTH] as f32;
            values[aura.inside] = x[f::INSIDE] as f32;
            values[aura.flash] = x[f::FLASH] as f32;
            let row = &mut bridge.r.effects.input[render::DRAW_AT + draws * render::DRAW_STRIDE..][..render::DRAW_STRIDE];
            row.fill(0.);
            row[..3].copy_from_slice(&[render::KIND_MODEL as f64, look.aura as f64, (matrix_at + 16) as f64]);
            row[3] = values_at as f64;
            row[render::DRAW_KEY + 1] = 4.;
            row[render::DRAW_KEY + 2..render::DRAW_KEY + 5].copy_from_slice(&[center.x, center.y, center.z]);
            row[render::DRAW_KEY + 5] = (BUBBLES + self.drawn + 1) as f64;
            draws += 1;
        }
        bridge.r.effects.input[render::IN_DRAWS] = draws as f64;
        self.drawn += 1;
        self.draws += 1;
    }
}

/// The current shell and its six live contacts. Both renderers use the
/// already published state so neither eye advances the animation clock.
pub(crate) struct Visible {
    pub image: Option<usize>,
    pub center: [f32; 3],
    pub scale: [f32; 3],
    pub color: [f32; 3],
    pub specular: [f32; 3],
    pub direction: [f32; 3],
    pub sunlight: [f32; 3],
    pub time: f32,
    pub fade: f32,
    pub charge: f32,
    pub enhanced: bool,
    pub aura: bool,
    pub birth: f32,
    pub flash: f32,
    pub impacts: [[f32; 4]; 6],
    pub powers: [f32; 6],
    pub blasts: [f32; 6],
}

impl Shields {
    pub(crate) fn spheres(&self) -> Option<[u32; 2]> {
        self.looks.first().map(|look| look.spheres)
    }

    pub(crate) fn visit(&self, bridge: &Bridge, mut visit: impl FnMut(Visible)) {
        if self.drawn == 0 {
            return;
        }
        let fx = &bridge.r.effects;
        let fields = &self.fields;
        let mut rows = fx.input[render::DRAW_AT..].as_chunks::<{ render::DRAW_STRIDE }>().0.iter()
            .take(fx.input[render::IN_DRAWS] as usize).peekable();
        while let Some(row) = rows.next() {
            if row[0] != render::KIND_MODEL as f64 {
                continue;
            }
            let Some(look) = self.looks.iter().find(|look| look.model == row[1] as u32) else {
                continue;
            };
            let Some(values) = fx.data.get(row[3] as usize..).and_then(|v| v.get(..fields.length)) else {
                continue;
            };
            let Some(matrix) = fx.matrices.get(row[2] as usize..).and_then(|v| v.get(..16)) else {
                continue;
            };
            let color = |i: usize| [values[i], values[i + 1], values[i + 2]];
            visit(Visible {
                image: look.image,
                center: [12, 13, 14].map(|i| matrix[i] as f32),
                scale: [0, 5, 10].map(|i| matrix[i] as f32),
                color: color(fields.color),
                specular: color(fields.specular),
                direction: color(fields.sun_direction),
                sunlight: color(fields.sun_color),
                time: values[fields.time],
                fade: values[fields.fade],
                charge: values[fields.charge],
                enhanced: values[fields.enhanced] > 0.5,
                aura: rows.peek().is_some_and(|next| next[0] == render::KIND_MODEL as f64 && next[1] == look.aura as f64),
                birth: values[fields.birth],
                flash: values[fields.flash],
                impacts: std::array::from_fn(|i| std::array::from_fn(|j| values[fields.impacts + 4 * i + j])),
                powers: std::array::from_fn(|i| values[fields.powers + i]),
                blasts: std::array::from_fn(|i| values[fields.blasts + i]),
            });
        }
    }
}

fn shield_body(shield: &Value) -> Option<Bubble> {
    use bfe_sim::combat::defs::{Js, JsObj};
    let mut obj = JsObj::default();
    for key in ["ShieldRadius", "ShieldOffset"] {
        let field = match shield.get(key) {
            Some(Value::String(s)) => Js::Str(s.clone()),
            Some(Value::Number(n)) => Js::Num(*n),
            Some(Value::Array(a)) => Js::Arr(std::rc::Rc::new(a.iter().map(|v| Js::Num(bfe_content::odf::num(Some(v), 0.))).collect())),
            _ => continue,
        };
        obj.fields.push((key.into(), field));
    }
    Bubble::read(&obj)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weapon(text: &str) -> Value {
        bfe_content::json::parse(text).unwrap()
    }

    #[test]
    fn a_barrel_can_enter_a_shield_before_it_reaches_the_droid() {
        let body = shield_body(&weapon(r#"{"ShieldOffset":"0 1 0.125","ShieldRadius":1.25}"#)).unwrap();
        let center = body.center([0., 0., 3.], 0.);
        let hit = bfe_sim::units::shapes::segment_bubble(&Vector3::new(0., 1., 0.), &Vector3::new(0., 0., 1.), 2., &center, 0., &body.radii);
        assert!((hit.unwrap().0 - 1.875).abs() < 1e-9);
    }

    // An invented shield weapon's offset, as a 2004 side file lists it and as a 2005 class
    // writes it, and with parts missing.
    #[test]
    fn a_shield_offset_reads_from_a_list_or_from_text() {
        assert_eq!(shield_offset(&weapon(r#"{"ShieldOffset": [0.5, 1.5, -0.25]}"#)), [0.5, 1.5, -0.25]);
        assert_eq!(shield_offset(&weapon(r#"{"ShieldOffset": "0.0 1.0 0.125"}"#)), [0.0, 1.0, 0.125]);
        assert_eq!(shield_offset(&weapon(r#"{"ShieldOffset": " 0.2   0.9 "}"#)), [0.2, 0.9, 0.0]);
        assert_eq!(shield_offset(&weapon(r#"{"ShieldOffset": [0.3]}"#)), [0.3, 1.0, 0.0]);
        assert_eq!(shield_offset(&weapon(r#"{"ShieldOffset": "x 2"}"#)), [0.0, 2.0, 0.0]);
        assert_eq!(shield_offset(&weapon(r#"{}"#)), [0.0, 1.0, 0.0]);
    }
}
