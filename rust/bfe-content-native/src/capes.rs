//! What a 2004 class wears on a bone of its body: a model with bones and two clips of its own
//! (`GeometryAddon`, `AnimationAddon`, `AddonAttachJoint`; Count Dooku's and Darth Vader's
//! capes). Only drawn, from `sides/<side>/addons`: data prepared before those files has none, and
//! neither play nor the content fingerprint reads them.
use crate::{
    geometry,
    loader::{actor_draw, actor_mesh, table, ActorMesh},
    textures::Library,
    GameFamily,
};
use bfe_content::{
    actor::{build_actor, Actor},
    battle::BodyFiles,
    clips::load_clips,
    content::Content,
    Value,
};
use std::rc::Rc;

pub struct Cape {
    pub mesh: ActorMesh,
    /// The body's bone it hangs from, in lower case.
    pub joint: String,
    pub moves: Rc<Moves>,
}

/// A cape's skeleton and how it moves.
pub struct Moves {
    pub actor: Actor,
    /// Played while the body does anything but run forward, and while it does.
    pub idle: Option<bfe_pose::Clip>,
    pub run: Option<bfe_pose::Clip>,
}

fn text<'a>(class: &'a Value, key: &str) -> &'a str {
    class.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// Every class's cape. One that cannot be read is reported and left off its body.
pub(crate) fn load(content: &Content, resolve: &impl Fn(&str) -> Option<String>, library: &mut Library) -> Vec<(String, Cape)> {
    let mut out = Vec::new();
    for side in &content.battle.sides {
        let own = table(&side.dir, side.units_file.get("textures"));
        let units = side.units.as_object();
        for (class, def) in units.into_iter().flat_map(|units| units.entries()) {
            let (model, joint) = (text(def, "GeometryAddon"), text(def, "AddonAttachJoint"));
            if model.is_empty() || joint.is_empty() || model.contains(['/', '\\', ':', '?']) || model.starts_with('.') {
                continue;
            }
            let texture = |name: &str| own.get(&name.to_lowercase()).cloned().or_else(|| resolve(name));
            match read(&format!("{}/addons/{model}", side.dir), joint, &texture, library) {
                Ok(Some(cape)) => out.push((format!("{}/{class}", side.name), cape)),
                Ok(None) => {}
                Err(error) => eprintln!("native unit admission: class {}/{class} has no cape: {error}", side.name),
            }
        }
    }
    out
}

/// None where the side was prepared before capes were.
fn read(stem: &str, joint: &str, resolve: &impl Fn(&str) -> Option<String>, library: &mut Library) -> Result<Option<Cape>, String> {
    if !library.path(&format!("{stem}.json"))?.exists() {
        return Ok(None);
    }
    let json = |bytes: Vec<u8>| bfe_content::json::parse_bytes(&bytes).map_err(|e| e.to_string());
    let body = BodyFiles {
        def: json(library.read(&format!("{stem}.json"))?)?,
        buf: library.read(&format!("{stem}.bin"))?.into(),
        index_buf: library.read(&format!("{stem}_index.bin"))?.into(),
    };
    let actor = build_actor(&body.def, &geometry::floats(&body.buf)?)?;
    let bones = actor.bones.len();
    if bones == 0 || actor.skin_index.as_chunks::<4>().0.iter().any(|v| usize::from(v[0]) >= bones) {
        return Err("a vertex names a bone it does not have".into());
    }
    let mut mesh = actor_mesh(stem, stem, &body, GameFamily::Swbf1, resolve, library)?;
    // Its cloth bends between bones; a body's vertices follow one each.
    actor_draw::read(&mut mesh.geometry, &body, library, stem)?;
    let names: Vec<String> = actor.bones.iter().map(|bone| bone.name.clone()).collect();
    let floats: Rc<[f32]> = geometry::floats(&library.read(&format!("{stem}_anims.bin"))?)?.into();
    let clips = load_clips(&json(library.read(&format!("{stem}_anims.json"))?)?, &floats, Some(&names))?;
    let clip = |name: &str| {
        let clip = clips.get(name)?;
        let frames = clip.frames_f64() as usize;
        let whole = frames > 0 && clip.fps > 0. && clip.data().len() == frames * clip.tracks.len() * 7;
        whole.then(|| bfe_pose::Clip {
            frames,
            fps: clip.fps,
            root_motion: false,
            tracks: clip.tracks.iter().map(|&bone| bone as i32).collect(),
            data: clip.data().to_vec(),
        })
    };
    let (idle, run) = (clip("idle"), clip("runforward"));
    Ok(Some(Cape { mesh, joint: joint.to_ascii_lowercase(), moves: Rc::new(Moves { actor, idle, run }) }))
}
