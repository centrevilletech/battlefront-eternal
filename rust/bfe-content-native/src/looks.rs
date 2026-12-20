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
    /// A draw key per owning side so side-local fallback materials stay independent.
    pub key: String,
    /// The actor file path without an extension, shared by its sidecars.
    pub stem: String,
    pub side: String,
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
    /// Its drawing definition, with the pictures, skeleton scale and selected body's cloth.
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
    ("firstperson", "FirstPerson"),
    ("animatedaddon", "AnimatedAddon"),
    ("animationaddon", "AnimationAddon"),
    ("addonattachjoint", "AddonAttachJoint"),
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
        "overridetexture" | "overridetexture2" => Value::str(rule.asset.as_deref().unwrap_or(&rule.value).trim()),
        _ => Value::str(&rule.value),
    };
    object.set(Rc::from(*key), value);
}

fn set_addon(object: &mut Object, mods: &[ModRules], rule: &Rule) {
    let name = rule.value.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("rep_addon_blank") {
        // An explicit empty value shadows the inherited equipment in the ordered ODF.
        object.set(Rc::from("GeometryAddon"), Value::str(""));
        object.set(Rc::from("addonActor"), Value::str(""));
        return;
    }
    let id = rule.asset.as_deref().unwrap_or(name).to_ascii_lowercase();
    if let Some(path) = mods.iter().find(|m| m.dir == rule.dir).and_then(|m| m.actors.get(&id)) {
        object.set(Rc::from("GeometryAddon"), Value::str(name));
        object.set(Rc::from("addonActor"), Value::str(&format!("{}/{path}", rule.dir)));
    } else {
        eprintln!("mod looks: missing accessory {name} in {}", rule.dir);
    }
}

impl Looks {
    pub fn read(files: &dyn Files, battle: &Battle, mission: &str, skin_requests: Option<&[String]>) -> Looks {
        let mods = mod_rules::read_for_setup(files, mission, skin_requests);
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
                let rules: Vec<Rule> = mod_rules::for_class(&mods, &format!("{}/{class}", side.name), def)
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
            if rule.property == "geometryaddon" {
                set_addon(&mut object, mods, rule);
            } else if rule.property == "geometryname" {
                let model = rule.asset.as_deref().unwrap_or(&rule.value).to_ascii_lowercase();
                let own = format!("{side}/{model}");
                let path = mods.iter().find(|m| m.dir == rule.dir).and_then(|m| m.actors.get(&model));
                if let Some(path) = path {
                    let key = format!("{}/{side}/{model}", rule.dir);
                    if self.body(&key).is_none() {
                        let stem = format!("{}/{}", rule.dir, path.strip_suffix(".json").unwrap_or(path));
                        let files = swbf2_body(files, &format!("/{stem}"))?;
                        let floats = bfe_content::bin_arrays::f32s(&files.buf).map_err(|e| e.to_string())?;
                        let actor = build_actor(&files.def, &floats)?;
                        self.bodies.push(LookBody {
                            key: key.clone(), stem, side: side.to_owned(), dir: rule.dir.clone(), files, actor,
                        });
                    }
                    body = Some(key);
                } else if rule.asset.is_none() && battle.bodies.iter().any(|(k, _)| *k == own) {
                    body = Some(own);
                } else {
                    return Err(format!("no body {model}"));
                }
                self.select_cloth(files, &mut object, side, rule, path.map(String::as_str))?;
            } else {
                set_look_key(&mut object, rule);
            }
        }
        Ok(ClassLook { unit: format!("{side}/{class}"), dir, body, def: Value::Object(Rc::new(object)) })
    }

    /// The model in the simulation definition stays unchanged. The look's cloth follows the
    /// authored mesh name inside the chosen actor's file, even for two variants of that name.
    fn select_cloth(
        &self, files: &dyn Files, object: &mut Object, side: &str, rule: &Rule, actor: Option<&str>,
    ) -> Result<(), String> {
        #[derive(serde::Deserialize)]
        struct Surface {
            name: String,
            #[serde(rename = "textureKey")]
            texture: Option<String>,
        }
        let model = rule.value.to_ascii_lowercase();
        let path = match actor {
            Some(path) => format!("{}/{}.cloth", rule.dir, path.strip_suffix(".json").unwrap_or(path)),
            None => format!("sides/{side}/cloth.json"),
        };
        let mut names = Vec::new();
        let mut textures = Object::new();
        if let Some(bytes) = files.read(&format!("/{path}")) {
            let all: BTreeMap<String, Vec<Surface>> = serde_json::from_slice(&bytes)
                .map_err(|e| format!("{path}: {e}"))?;
            for surface in all.get(&model).into_iter().flatten() {
                names.push(Value::str(&surface.name));
                if let Some(key) = &surface.texture {
                    if let Some(file) = self.texture(&rule.dir, key) {
                        textures.set(Rc::from(key.as_str()), Value::str(file));
                    }
                }
            }
        } else if object.get("model").and_then(Value::as_str).is_some_and(|m| m.eq_ignore_ascii_case(&model)) {
            // Older looks have no actor cloth file. A same-body rule can keep its side's cloth.
            return Ok(());
        }
        object.set(Rc::from("cloth"), Value::Array(Rc::new(names)));
        object.set(Rc::from("clothModel"), Value::str(&model));
        object.set(Rc::from("clothFile"), Value::str(&path));
        object.set(Rc::from("clothTextures"), Value::Object(Rc::new(textures)));
        object.set(Rc::from("clothMeshes"), Value::Null);
        Ok(())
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

    #[test]
    fn blank_addon_clears_a_pack_and_a_named_addon_uses_the_indexed_variant() {
        let mut object = Object::new();
        let mut pack = ModRules { dir: "skins/pack".into(), ..ModRules::default() };
        pack.actors.insert("kit1".into(), "actors/kit1.json".into());
        let mut rule = Rule {
            property: "geometryaddon".into(), value: "radio".into(), asset: Some("kit1".into()),
            status: Status::Look, dir: pack.dir.clone(),
        };
        set_addon(&mut object, &[pack], &rule);
        assert_eq!(object.get("addonActor").and_then(Value::as_str), Some("skins/pack/actors/kit1.json"));
        assert_eq!(object.get("GeometryAddon").and_then(Value::as_str), Some("radio"));
        rule.value = "rep_addon_blank".into();
        rule.asset = None;
        set_addon(&mut object, &[], &rule);
        assert_eq!(object.get("GeometryAddon").and_then(Value::as_str), Some(""));
        assert_eq!(object.get("addonActor").and_then(Value::as_str), Some(""));
    }

    #[test]
    fn body_swaps_use_the_selected_actor_file_even_for_same_named_variants() {
        let mut files = bfe_content::files::MemFiles::default();
        files.insert("skins/pack/actors/first.cloth", br#"{"coat":[{"name":"kama","textureKey":"snow"}]}"#.to_vec());
        files.insert("skins/pack/actors/second.cloth", br#"{"coat":[{"name":"split"}]}"#.to_vec());
        files.insert("skins/pack/actors/bare.cloth", br#"{"coat":[]}"#.to_vec());
        files.insert("sides/army/cloth.json", br#"{"coat":[{"name":"cape"}],"other":[{"name":"hood"}]}"#.to_vec());
        let mut looks = Looks::default();
        looks.textures.insert(("skins/pack".into(), "snow".into()), "skins/pack/textures/snow.png".into());
        let def = bfe_content::json::parse_bytes(br#"{"model":"coat","cloth":["cape"],"clothMeshes":{"belt":"sash"}}"#).unwrap();
        let rule = Rule {
            property: "geometryname".into(),
            value: "Coat".into(),
            asset: None,
            status: Status::Look,
            dir: "skins/pack".into(),
        };
        let mut obj = def.as_object().unwrap().clone();
        for (file, expected) in [
            (Some("actors/first.json"), Some("kama")), (Some("actors/second.json"), Some("split")),
            (Some("actors/bare.json"), None), (None, Some("cape")),
        ] {
            looks.select_cloth(&files, &mut obj, "army", &rule, file).unwrap();
            assert_eq!(obj.get("cloth").unwrap().at(0).and_then(Value::as_str), expected);
            assert_eq!(obj.get("clothModel").and_then(Value::as_str), Some("coat"));
            assert_eq!(obj.get("clothTextures").unwrap().get("snow").and_then(Value::as_str),
                       (expected == Some("kama")).then_some("skins/pack/textures/snow.png"));
            assert!(matches!(obj.get("clothMeshes"), Some(Value::Null)));
        }
        assert_eq!(def.get("cloth").unwrap().at(0).and_then(Value::as_str), Some("cape"));
    }

    #[test]
    fn first_person_arms_change_only_on_the_draw_definition() {
        let def = bfe_content::json::parse_bytes(br#"{"FirstPerson":"army/summer;scout"}"#).unwrap();
        let mut drawing = def.as_object().unwrap().clone();
        set_look_key(&mut drawing, &Rule {
            property: "firstperson".into(), value: "army/snow;winter".into(),
            asset: None, status: Status::Look, dir: "skins/pack".into(),
        });
        assert_eq!(drawing.get("FirstPerson").and_then(Value::as_str), Some("army/snow;winter"));
        assert_eq!(def.get("FirstPerson").and_then(Value::as_str), Some("army/summer;scout"));
    }

    /// A look's skeleton scale holds over the one a class's prepared definition carries, in its
    /// own number and in its ODF properties alike: the drawing reads the definition's text first.
    /// A scale that is not a finite number above zero is ignored.
    #[test]
    fn a_looks_skeleton_scale_holds_over_the_prepared_one() {
        let def = bfe_content::json::parse_bytes(br#"{"SkeletonRootScale":0.9,"properties":[["SkeletonRootScale","0.9"]]}"#).unwrap();
        let rule = |value: &str| Rule {
            property: "skeletonrootscale".into(),
            value: value.into(),
            asset: None,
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
