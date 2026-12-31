//! How far a 2004 soldier reaches while a blast turns him in the air: his body, the longest weapon and his cape,
//! measured from the loaded models and clips.
use bfe_content_native::BattleContent;
use bfe_pose::reach::{extra, Flesh};
use bfe_presentation::units::{Units, BODY_HEIGHT, BODY_RADIUS};
use three::{Box3, Matrix4, Vector3};

/// Give the bodies of `unit` the sphere that holds the drawn body `name` thrown, `held` metres of weapon in hand.
pub(crate) fn measure(content: &BattleContent, units: &mut Units, name: &str, unit: usize, held: f64) {
    let Some((_, actor)) = content.content.actors.iter().find(|(n, _)| n == name) else { return };
    let data = units.content(unit);
    let bind = Matrix4 { elements: actor.bind_matrix.elements };
    let rest: Vec<_> = actor.bones.iter().map(|b| *Matrix4 { elements: b.inverse.elements }.multiply(&bind).invert()).collect();
    let mut flesh = Flesh::new(&rest, vertices(actor));
    if let Some(hand) = actor.attach.as_ref().and_then(|name| actor.bone_by_name(name)) {
        flesh.wear(hand, held);
    }
    for class in content.defs().iter().flat_map(|defs| defs.classes.iter().map(move |class| (defs, class))) {
        let (defs, class) = class;
        if class.body.is_none_or(|body| content.content.actors[body].0 != name) {
            continue;
        }
        let key = format!("{}/{}", defs.names.text(class.side), defs.names.text(class.name));
        for (_, cape) in content.capes.iter().filter(|(name, _)| *name == key) {
            if let Some(joint) = actor.bones.iter().position(|b| b.name.eq_ignore_ascii_case(&cape.joint)) {
                flesh.wear(joint, cape_reach(&cape.moves));
            }
        }
    }
    let centre = Vector3::new(0., BODY_HEIGHT, 0.);
    if let Some(reach) = data.tables.thrown_reach(&data.skeleton, &data.clips, &flesh, centre) {
        units.set_thrown_radius(unit, BODY_RADIUS + extra(reach, BODY_RADIUS));
    }
}

/// How far the farthest corner of a box is from the origin.
pub(super) fn from_origin(bounds: &Box3) -> f64 {
    if bounds.is_empty() {
        return 0.;
    }
    let far = |low: f64, high: f64| bfe_pose::js_max(low.abs(), high.abs());
    let (low, high) = (&bounds.min, &bounds.max);
    Vector3::new(far(low.x, high.x), far(low.y, high.y), far(low.z, high.z)).length()
}

/// Each vertex with the one bone it follows.
pub(crate) fn vertices(actor: &bfe_content::actor::Actor) -> impl Iterator<Item = (usize, Vector3)> + Clone + '_ {
    actor.positions.as_chunks::<3>().0.iter().zip(actor.skin_index.as_chunks::<4>().0)
        .map(|(p, joints)| (usize::from(joints[0]), Vector3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]))))
}

/// How far a cape reaches from the bone it hangs on, however its clips bend it.
fn cape_reach(moves: &bfe_content_native::capes::Moves) -> f64 {
    let bones = &moves.actor.bones;
    let parent = |i: usize| (bones[i].parent >= 0.).then_some(bones[i].parent as usize);
    let rest: Vec<_> = bones.iter().map(|b| *Matrix4 { elements: b.inverse.elements }.invert()).collect();
    let flesh = Flesh::new(&rest, vertices(&moves.actor));
    let mut lengths = vec![0.; bones.len()];
    for clip in [&moves.idle, &moves.run].into_iter().flatten() {
        for (track, &bone) in clip.tracks.iter().enumerate() {
            for key in clip.data[track * clip.frames * 7..].as_chunks::<7>().0.iter().take(clip.frames) {
                let length = Vector3::new(f64::from(key[4]), f64::from(key[5]), f64::from(key[6])).length();
                let longest = &mut lengths[bone as usize];
                *longest = bfe_pose::js_max(*longest, length);
            }
        }
    }
    (0..bones.len()).filter(|&i| parent(i).is_none()).fold(0., |most, root| {
        let own = Vector3::new(bones[root].position.x, bones[root].position.y, bones[root].position.z).length();
        bfe_pose::js_max(most, bfe_pose::js_max(own, lengths[root]) + flesh.turned(root, parent, &lengths))
    })
}
