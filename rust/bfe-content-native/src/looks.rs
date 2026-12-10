//! A mod's class looks, drawn only (bfe_content::mod_rules): the bodies, pictures and skeleton
//! scales its user scripts' look rules give a battle's soldier classes. Nothing here reaches the
//! battle's content, its definitions or the fingerprint: the simulation keeps each class as
//! prepared (its body, gun tips and clearance).

use bfe_content::{
    actor::{build_actor, Actor},
    battle::{swbf2_body, Battle, BodyFiles},
    files::Files,
    mod_rules::{self, ModRules, Rule, Status},
    Object, Value,
};
use std::{collections::BTreeMap, rc::Rc};

/// A body a mod's look brings, from its `skins/<mod>/actors/`.
pub struct LookBody {
    /// `skins/<mod>/<model>`.
    pub key: String,
    /// `skins/<mod>`.
    pub dir: String,
    pub files: BodyFiles,
    pub actor: Actor,
}

/// One class's look.
pub struct ClassLook {
    /// `<side>/<class>`.
    pub unit: String,
    /// `skins/<mod>`: the mod whose look it is, where its pictures are.
    pub dir: String,
    /// The body it is drawn with when another: a mod's (`skins/<mod>/<model>`) or the side's.
    pub body: Option<String>,
    /// Its definition with its look in place (pictures, skeleton scale); a class drawn with
    /// another body leaves its own body's cloth out.
    pub def: Value,
}

/// A battle's class looks (none without a mod's rules).
#[derive(Default)]
pub struct Looks {
    pub bodies: Vec<LookBody>,
    pub classes: Vec<ClassLook>,
    /// A picture a mod's looks name, by its mod's folder and its name in lower case: its file.
    pub textures: BTreeMap<(String, String), String>,
}

/// The definition keys the look rules set, by rule property, as the client reads them.
const DEF_KEYS: &[(&str, &str)] = &[
    ("overridetexture", "OverrideTexture"),
    ("overridetexture2", "OverrideTexture2"),
    ("skeletonrootscale", "SkeletonRootScale"),
];

/// A look rule's value set on a class's definition. A skeleton scale is a finite number above
/// zero (any other is ignored), written as the text the drawing reads first
/// (`bfe_pose::character::Character::bind` reads a definition's own text before its ODF
/// properties), so it holds over a scale the class's prepared definition carries.
fn set_look_key(object: &mut Object, rule: &Rule) {
    let Some((_, key)) = DEF_KEYS.iter().find(|(p, _)| *p == rule.property) else { return };
    let value = match rule.property.as_str() {
        "skeletonrootscale" => match mod_rules::scale(&rule.value) {
            Some(scale) => Value::str(&mod_rules::number_text(scale)),
            None => return,
        },
        _ => Value::str(&rule.value),
    };
    object.set(Rc::from(*key), value);
}

impl Looks {
    pub fn read(files: &dyn Files, battle: &Battle, mission: &str) -> Looks {
        let mods = mod_rules::read(files, mission);
        let mut looks = Looks::default();
        for m in &mods {
            for (name, path) in &m.textures {
                looks.textures.insert((m.dir.clone(), name.clone()), format!("{}/{path}", m.dir));
            }
        }
        for side in &battle.sides {
            let Some(units) = side.units.as_object() else { continue };
            for (class, def) in units.entries() {
                if def.get("base").and_then(Value::as_str) != Some("soldier") {
                    continue;
                }
                let rules: Vec<Rule> = mod_rules::for_class(&mods, class, def)
                    .into_iter()
                    .filter(|r| r.status == Status::Look)
                    .collect();
                if rules.is_empty() {
                    continue;
                }
                match looks.class_look(files, battle, &mods, &side.name, class, def, &rules) {
                    Ok(look) => looks.classes.push(look),
                    Err(e) => eprintln!("mod looks: {}/{class} keeps its look: {e}", side.name),
                }
            }
        }
        looks
    }

    #[allow(clippy::too_many_arguments)]
    fn class_look(
        &mut self,
        files: &dyn Files,
        battle: &Battle,
        mods: &[ModRules],
        side: &str,
        class: &str,
        def: &Value,
        rules: &[Rule],
    ) -> Result<ClassLook, String> {
        let mut object = def.as_object().cloned().ok_or("invalid class definition")?;
        let mut body = None;
        let dir = rules.first().map(|r| r.dir.clone()).unwrap_or_default();
        for rule in rules {
            if rule.property == "geometryname" {
                let model = rule.value.to_ascii_lowercase();
                let own = format!("{side}/{model}");
                let path = mods.iter().find(|m| m.dir == rule.dir).and_then(|m| m.actors.get(&model));
                if let Some(path) = path {
                    let key = format!("{}/{model}", rule.dir);
                    if self.body(&key).is_none() {
                        let stem = path.strip_suffix(".json").unwrap_or(path);
                        let files = swbf2_body(files, &format!("/{}/{stem}", rule.dir))?;
                        let floats = bfe_content::bin_arrays::f32s(&files.buf).map_err(|e| e.to_string())?;
                        let actor = build_actor(&files.def, &floats)?;
                        self.bodies.push(LookBody { key: key.clone(), dir: rule.dir.clone(), files, actor });
                    }
                    body = Some(key);
                } else if battle.bodies.iter().any(|(k, _)| *k == own) {
                    body = Some(own);
                } else {
                    return Err(format!("no body {model}"));
                }
                object.set(Rc::from("cloth"), Value::Array(Rc::new(Vec::new())));
            } else {
                set_look_key(&mut object, rule);
            }
        }
        Ok(ClassLook { unit: format!("{side}/{class}"), dir, body, def: Value::Object(Rc::new(object)) })
    }

    /// A class's look, if it has one.
    pub fn class(&self, side: &str, class: &str) -> Option<&ClassLook> {
        self.classes.iter().find(|c| c.unit.split_once('/') == Some((side, class)))
    }

    /// A picture of the mod at `dir` (`skins/<mod>`) by name: its file. Another mod's picture
    /// of the same name is never it.
    pub fn texture(&self, dir: &str, name: &str) -> Option<&String> {
        self.textures.get(&(dir.to_string(), name.to_ascii_lowercase()))
    }

    /// Drop the looks a class cannot be drawn with (crate::animation2::unbound_looks): it keeps
    /// its prepared look. Bodies no look draws any more go too.
    pub fn step_aside(&mut self, unbound: &[(String, String)]) {
        for (unit, why) in unbound {
            eprintln!("mod looks: {unit} keeps its look: {why}");
        }
        self.classes.retain(|c| !unbound.iter().any(|(unit, _)| *unit == c.unit));
        let classes = &self.classes;
        self.bodies.retain(|b| classes.iter().any(|c| c.body.as_deref() == Some(b.key.as_str())));
        eprintln!(
            "mod looks: {} classes drawn with their mod's look, {} bodies",
            self.classes.len(),
            self.bodies.len()
        );
    }

    /// A body a look brings.
    pub fn body(&self, key: &str) -> Option<&LookBody> {
        self.bodies.iter().find(|b| b.key == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A look's skeleton scale holds over the one a class's prepared definition carries, in its
    /// own number and in its ODF properties alike: the drawing reads the definition's text first.
    /// A scale that is not a finite number above zero is ignored.
    #[test]
    fn a_looks_skeleton_scale_holds_over_the_prepared_one() {
        let def = bfe_content::json::parse_bytes(br#"{"SkeletonRootScale":0.9,"properties":[["SkeletonRootScale","0.9"]]}"#).unwrap();
        let rule = |value: &str| Rule {
            property: "skeletonrootscale".into(),
            value: value.into(),
            status: Status::Look,
            dir: "skins/pack".into(),
        };
        let mut object = def.as_object().unwrap().clone();
        set_look_key(&mut object, &rule("1.10"));
        assert_eq!(object.get("SkeletonRootScale").and_then(Value::as_str), Some("1.1"));
        for bad in ["NaN", "inf", "0", "-1", "tall"] {
            let mut kept = def.as_object().unwrap().clone();
            set_look_key(&mut kept, &rule(bad));
            assert_eq!(kept.get("SkeletonRootScale").and_then(Value::as_f64), Some(0.9), "{bad}");
        }
    }
}
