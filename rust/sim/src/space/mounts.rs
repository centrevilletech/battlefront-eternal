//! Flight hardpoints. Only a fully airborne craft can fire, so the last
//! frame of the lift clip can be evaluated once for the entire class.

use super::flight::{banked_quaternion, gunner_mount_angles, rotate_vec, SpaceFlightProfile, SpaceWeaponSpec};
use bfe_content::vehicle_pack::{Swbf2VehicleClass, Swbf2VehiclePack, Swbf2VehiclePoint};
use bfe_content::{Object, Value};
use bfe_pose::rig::{content, hull::HullRig};
use std::rc::Rc;
use three::Vector3;

pub(super) fn airborne(
    profile: &mut SpaceFlightProfile,
    pack: &Swbf2VehiclePack,
    def: &Value,
    bank: (&Value, &Rc<[f32]>),
) {
    let Some(class) = pack.class(&profile.class_name) else { return };
    let Some(model) = class.model.as_deref().and_then(|name| pack.model(name)) else { return };
    if model.skeleton.is_empty() { return; }
    let bones = bfe_content::vehicle_swbf2::vehicle_bones(model);
    let Ok(Some(clip)) = bfe_content::content::craft_takeoff(def, &bones, Some(bank)) else { return };
    if clip.frames_f64() < 1. { return; }
    let rig = Value::Object(Rc::new(Object::from_written(vec![("bones".into(), bones)])));
    let desc = content::hull_records(def, &rig, &[], Vec::new(), true);
    let Ok(mut rig) = HullRig::try_new(&desc) else { return };
    let root = desc.bones.iter().position(|b| matches!(b.name.as_str(), "dummyroot" | "dummy_root")).unwrap_or(0);
    let mut pose = bfe_pose::Pose::new(rig.bones.len(), root as i32);
    rig.pose_flight(&mut pose, &content::clip(&clip), 1., root);
    for spec in &mut profile.weapons {
        bind(spec, class, Some(&rig));
    }
}

fn point(pt: &Swbf2VehiclePoint, class: &Swbf2VehicleClass, rig: Option<&HullRig>) -> Option<[f64; 3]> {
    let bind = pt.model_position()?;
    let (Some(rig), Some(joint)) = (rig, pt.joint) else { return Some(bind) };
    if pt.model != class.model { return Some(bind); }
    let Some(&bone) = rig.bones.get(joint) else { return Some(bind) };
    let node = rig.tree.node(bone);
    let [x, y, z] = pt.offset.unwrap_or_default();
    let mut p = Vector3::new(x, y, z);
    p.apply_matrix4(&node.matrix_world);
    let posed = [p.x, p.y, p.z];
    Some(if posed.iter().all(|v| v.is_finite()) { posed } else { bind })
}

pub(super) fn bind(spec: &mut SpaceWeaponSpec, class: &Swbf2VehicleClass, rig: Option<&HullRig>) {
    let Some(seat) = class.seats.get(usize::from(spec.seat)) else { return };
    let position = |&i: &usize| point(class.points.get(i)?, class, rig);
    let Some(weapon) = seat.weapons.iter()
        .filter(|w| w.class.eq_ignore_ascii_case(&spec.name) && (!w.fire_points.is_empty() || !w.extra_offsets.is_empty()))
        .min_by_key(|w| w.section != u32::from(spec.channel) + 1) else { return };
    let points: Vec<_> = weapon.fire_points.iter().filter_map(position).collect();
    if points.is_empty() {
        spec.muzzles.clone_from(&weapon.extra_offsets);
        return;
    }
    spec.muzzles = points;
    if spec.seat != 0 {
        let pivot = |key: &str| seat.points.iter().rev().find_map(|index| {
            let pt = class.points.get(*index)?;
            if pt.property.eq_ignore_ascii_case(key) { position(index) } else { None }
        });
        let turret = pivot("TurretNodeName");
        let aimer = pivot("AimerNodeName");
        spec.muzzle_pivots = turret.or(aimer).map(|yaw| [yaw, aimer.unwrap_or(yaw)]);
    }
}

/// Yaw turns towards +X, pitch towards +Y, as for the building guns.
pub(super) fn rotated(bind: [f64; 3], [turret, aimer]: [[f64; 3]; 2], yaw: f64, pitch: f64) -> [f64; 3] {
    let dx = bind[0] - turret[0];
    let dy = bind[1] - aimer[1];
    let dz = bind[2] - aimer[2];
    let cp = v8math::cos(pitch);
    let sp = v8math::sin(pitch);
    let cy = v8math::cos(yaw);
    let sy = v8math::sin(yaw);
    let y1 = dy * cp + dz * sp;
    let z1 = (aimer[2] - turret[2]) - dy * sp + dz * cp;
    [turret[0] + dx * cy + z1 * sy, aimer[1] + y1, turret[2] - dx * sy + z1 * cy]
}

/// Initial rounds and continuing beams follow the same barrel. A gunner's
/// input is world-space, while his pivot and muzzle are in the hull frame.
pub(super) fn world_muzzle(
    profile: &SpaceFlightProfile,
    spec: &SpaceWeaponSpec,
    barrel: usize,
    position: [f64; 3],
    attitude: [f64; 4],
    bank: f64,
    aim: [f64; 3],
) -> [f64; 3] {
    if spec.muzzles.is_empty() {
        let distance = v8math::max(super::combat::PROVISIONAL_MIN_MUZZLE_DISTANCE,
            profile.bounds_max[2] + super::flight::PROVISIONAL_DEFAULT_MUZZLE_PAD);
        return std::array::from_fn(|i| position[i] + aim[i] * distance);
    }
    let mut local = spec.muzzles[barrel % spec.muzzles.len()];
    let attitude = banked_quaternion(attitude, bank);
    if let Some(pivots) = spec.muzzle_pivots {
        let [yaw, pitch] = gunner_mount_angles(attitude, aim);
        local = rotated(local, pivots, yaw, pitch);
    }
    let offset = rotate_vec(attitude, local);
    std::array::from_fn(|i| position[i] + offset[i])
}

#[cfg(test)]
mod tests {
    use super::*;
    use bfe_content::{json::parse, zero_hash::crc_hex};

    #[test]
    fn elevation_turns_at_the_aimer_and_the_banked_hull_carries_both_pivots() {
        let pack = Swbf2VehiclePack::from_value(&parse(r#"{
            "version":1,"models":{},"classes":{"ship":{"points":[
                {"property":"TurretNodeName","offset":[1,2,3]},
                {"property":"AimerNodeName","offset":[1,3,4]},
                {"property":"FirePointName","offset":[1,3,5]}
            ],"seats":[{},{"points":[0,1,2],"weapons":[
                {"class":"gun","section":1,"firePoints":[1]},
                {"class":"gun","section":2,"firePoints":[2]}
            ]}]}}
        }"#).unwrap(), "ship").unwrap();
        let mut spec = SpaceWeaponSpec { name: "gun".into(), seat: 1, channel: 1, ..Default::default() };
        bind(&mut spec, pack.class("ship").unwrap(), None);
        let muzzle = |bank, aim| world_muzzle(&SpaceFlightProfile::default(), &spec, 0, [0.; 3],
            [0., 0., 0., 1.], bank, aim);
        let elevated = muzzle(0., [0., 1., 0.]);
        let banked = muzzle(std::f64::consts::FRAC_PI_2, [0., 1., 0.]);
        for (actual, expected) in [(elevated, [1., 4., 4.]), (banked, [-3., 3., 3.])] {
            assert!(actual.iter().zip(expected).all(|(a, b)| (a - b).abs() < 1e-8), "{actual:?}");
        }
    }

    #[test]
    fn firing_uses_the_raised_wing_without_reapplying_root_motion_or_socket_offsets() {
        let pack = Swbf2VehiclePack::from_value(&parse(r#"{
            "version":1,"models":{"ship":{"skeleton":[
                {"name":"DummyRoot","parent":-1},
                {"name":"wing","parent":0},
                {"name":"tip","parent":1,"local":[1,0,0,0,0,1,0,0,0,0,1,0,2,0,4,1]}
            ]}},"classes":{"fighter":{"model":"ship","points":[
                {"property":"FirePointName","model":"ship","joint":2,"offset":[0,0,1],
                 "matrix":[1,0,0,0,0,1,0,0,0,0,1,0,2,0,5,1]},
                {"property":"FirePointName","offset":[-2,0,5]}
            ],"seats":[{"weapons":[{"class":"laser","section":1,"firePoints":[0,1]}]}]}}
        }"#).unwrap(), "test").unwrap();
        let def = parse(r#"{"properties":[["AnimationName","fighter"]]}"#).unwrap();
        let mut spec = SpaceWeaponSpec { name: "laser".into(), ..Default::default() };
        bind(&mut spec, pack.class("fighter").unwrap(), None);
        assert_eq!(spec.muzzles, [[2.,0.,5.], [-2.,0.,5.]]);
        let mut profile = SpaceFlightProfile { class_name: "fighter".into(), weapons: vec![spec], ..Default::default() };
        let bank = parse(&format!(r#"{{"banks":{{"fighter":{{"clips":[{{
            "crc":"{}","tracks":["{}","{}"],"frames":2,"offset":0
        }}]}}}}}}"#, crc_hex("takeoff"), crc_hex("DummyRoot"), crc_hex("wing"))).unwrap();
        let samples: Rc<[f32]> = Rc::from([
            0.,0.,0.,1.,0.,10.,0., 0.,0.,0.,1.,0.,10.,0.,
            0.,0.,0.,1.,0.,0.,0., 0.,0.,0.,1.,0.,3.,0.,
        ]);
        airborne(&mut profile, &pack, &def, (&bank, &samples));
        let spec = &profile.weapons[0];
        assert_eq!(spec.muzzles, [[2.,3.,5.], [-2.,0.,5.]]);
        assert_eq!(spec.muzzle_pivots, None);
    }
}
