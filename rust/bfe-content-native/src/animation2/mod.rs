//! Admit the character assets and presentation tables for a battle.
pub mod player;
pub mod state;
pub use bfe_pose::character::*;
use bfe_content::{content::Content, Value};

pub struct Class {
    pub side: String,
    pub name: String,
    pub model: String,
    pub animation: Character,
    pub tables: state::Tables,
}
/// The sphere a soldier is culled by, how high over his feet and how wide (metres). It holds every pose but a few
/// clips' and a throw's, which carry what it lacks (`Clip::reach`).
pub const BODY_HEIGHT: f64 = 0.8;
pub const BODY_RADIUS: f64 = 2.5;

impl Class {
    /// Measure how far each clip takes the soldier: his skinned `vertices` at rest, and what else he wears or
    /// holds, each at a joint with how far it reaches from there.
    pub fn measure(&mut self, vertices: &[(usize, three::Vector3)], held: &[(usize, f64)]) {
        let flesh = bfe_pose::reach::Flesh::new(&self.animation.rest(), vertices.iter().copied());
        self.animation.measure(&flesh, held, three::Vector3::new(0., BODY_HEIGHT, 0.), BODY_RADIUS);
    }
}
/// Build palettes only for bodies in the admitted mission. Every track resolves
/// to a named mesh joint or an authored joint of this character's animation rig.
pub fn admit(battle_content: &crate::BattleContent) -> Result<Vec<Class>, String> {
    let mut classes = Vec::new();
    visit(
        &battle_content.content,
        &|path| battle_content.textures.read(path),
        &battle_content.looks,
        false,
        &mut |_, class| {
            classes.push(class?);
            Ok(())
        },
    )?;
    Ok(classes)
}

/// The classes a mod's look cannot draw, with why: each must bind its clips and combo states on
/// the look's body and definition, or it keeps its prepared look.
pub fn unbound_looks(
    content: &Content,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    looks: &crate::looks::Looks,
) -> Result<Vec<(String, String)>, String> {
    let mut unbound = Vec::new();
    visit(content, read, looks, true, &mut |unit, class| {
        if let Err(e) = class {
            unbound.push((unit.to_string(), e));
        }
        Ok(())
    })?;
    Ok(unbound)
}

/// What [`visit`] does with each class it binds (or why it could not), by unit.
type Found<'a> = dyn FnMut(&str, Result<Class, String>) -> Result<(), String> + 'a;

/// Bind each class (only those a mod's look draws when `only_looks`) and hand it to `found`.
fn visit(
    content: &Content,
    read: &dyn Fn(&str) -> Result<Vec<u8>, String>,
    looks: &crate::looks::Looks,
    only_looks: bool,
    found: &mut Found<'_>,
) -> Result<(), String> {
    let Some(battle) = &content.battle.swbf2 else {
        return Ok(());
    };
    let shared = Archive::new(&battle.common_anim_banks, &battle.common_anim_bin)?;
    for (side_name, meta, bytes) in &battle.side_anim_banks {
        let side = Archive::new(meta, bytes)?;
        let Some(definitions) = content
            .battle
            .sides
            .iter()
            .find(|s| &s.name == side_name)
            .and_then(|s| s.units.as_object())
        else {
            continue;
        };
        if only_looks && !definitions.keys().any(|name| looks.class(side_name, name).is_some()) {
            continue;
        }
        let has_combo = definitions.values().any(|def| {
            array(def, "weapons")
                .iter()
                .any(|w| !array(w, "comboBindings").is_empty())
        });
        let machines = if has_combo {
            bfe_content::json::parse_bytes(&read(&format!("sides/{side_name}/combos.json"))?)
                .map_err(|e| e.to_string())?
        } else {
            Value::Null
        };
        for (name, def) in definitions.entries() {
            // A mod's look draws the class with its own body and skeleton scale (crate::looks).
            let look = looks.class(side_name, name);
            if only_looks && look.is_none() {
                continue;
            }
            let def = look.map_or(def, |l| &l.def);
            let model = field(def, "model");
            let own_key = format!("{side_name}/{model}");
            let body_key = look.and_then(|l| l.body.clone()).unwrap_or_else(|| own_key.clone());
            let actor = content
                .actors
                .iter()
                .find(|(k, _)| *k == body_key)
                .map(|(_, actor)| actor)
                .or_else(|| looks.body(&body_key).map(|b| &b.actor));
            let Some(actor) = actor else {
                continue;
            };
            let unit = format!("{side_name}/{name}");
            let class = (|| {
                let banks = battle
                    .unit_anim_banks
                    .iter()
                    .find(|(key, _)| key == &unit)
                    .ok_or_else(|| format!("missing animation banks for {unit}"))?;
                let animation = Character::bind(name, def, &banks.1, actor, &side, &shared)
                    .map_err(|e| format!("{side_name}/{name}: {e}"))?;
                let body_clips = content.body_clips.iter()
                    .find(|(key, _)| key == &body_key)
                    .or_else(|| content.body_clips.iter().find(|(key, _)| key == &own_key))
                    .map(|(_, clips)| clips.as_ref());
                let profile = stance::movement_clips(content, &unit, body_clips);
                let tables = state::Tables::with_roll_slot(
                    &animation,
                    def,
                    battle.common_anim_banks.get("sets").unwrap_or(&Value::Null),
                    &machines,
                    Some(stance::RollSlot::movement(profile)),
                )?;
                Ok(Class {
                    tables,
                    side: side_name.clone(),
                    name: name.into(),
                    model: body_key.clone(),
                    animation,
                })
            })();
            found(&unit, class)?;
        }
    }
    Ok(())
}
