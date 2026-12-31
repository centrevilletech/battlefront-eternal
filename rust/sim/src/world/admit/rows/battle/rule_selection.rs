//! Cold recording of the selected mode and the native instances it can address.
use crate::battle::rules::{events::ObjectHandle, objects::{NamedObject, RuleError, RuleResult}, ModeParameters, Selection};
use crate::gen::{F4Handle, F4ObjectKind, SpawnPost};
use crate::store::{Ref, StrId};
use crate::world::{admit::Call, owner::World};
use bfe_family::GameFamily;

pub(crate) const EXPORT: &str = "f4_select_rules";
// F4 kinds occupy the nonnegative values. Fleet hulls have a separate owner.
const DOOR: f64 = -3.0;
const FLAG: f64 = -4.0;
/// Values per region shape in a flag map's extension: name, type, whether a
/// matrix follows, 16 matrix (or centre) numbers, 3 size numbers.
const SHAPE: usize = 22;
/// Values per flag in a flag map's extension: team, home x y z, whether its
/// class gives a life span, the life span, its small-map picture's label and
/// size, its lying and carried models' labels (each absent as -1), and how far
/// it stands above its stand. An older recording has no stand value.
const FLAG_VALUES: usize = 11;
const OLD_FLAG_VALUES: usize = 10;
const HULL: f64 = -2.0;
const ABSENT: f64 = -1.0;

pub(crate) fn encode(request: &Selection, objects: Vec<NamedObject>, regions: Option<&[bfe_content::Value]>,
    flags: &[(String, crate::battle::ctf::FlagHome)], space: bool, mut intern: impl FnMut(&mut Call, &str) -> StrId) -> Call {
    let mut c = Call::default();
    let family = intern(&mut c, request.family.as_str());
    let mode = intern(&mut c, &request.mode);
    let p = request.parameters;
    c.args.extend([family.0.into(), mode.0.into(), p.command_limit.into(), p.timer_limit.into(),
        p.score_limit.map_or(ABSENT, f64::from), p.time_limit.unwrap_or(ABSENT)]);
    for row in objects {
        let (kind, slot, generation, life) = match row.object {
            ObjectHandle::Door(instance) => (DOOR, instance, 0, ABSENT),
            ObjectHandle::Flag(index) => (FLAG, index, 0, ABSENT),
            ObjectHandle::Prop(h) => (h.kind as u8 as f64, h.slot, h.generation, h.life),
            ObjectHandle::Vehicle { vehicle, life } => (HULL, vehicle.slot, vehicle.gen, life),
            ObjectHandle::Post(SpawnPost::Post(r)) => (F4ObjectKind::Post as u8 as f64, r.slot, r.gen, ABSENT),
            ObjectHandle::Post(SpawnPost::MobilePost(r)) => (F4ObjectKind::MobilePost as u8 as f64, r.slot, r.gen, ABSENT),
        };
        let name = row.name.as_ref().map_or(ABSENT, |n| f64::from(intern(&mut c, n).0));
        let class = row.class.as_ref().map_or(ABSENT, |n| f64::from(intern(&mut c, n).0));
        c.args.extend([kind, slot.into(), generation.into(), life, name, class]);
    }
    if let Some(records) = regions {
        // A present, empty index is distinct from an older recording without one.
        c.row.push(0.0);
        for record in records {
            let Some(name) = record.get("name").and_then(bfe_content::Value::as_str) else { continue };
            let Some(p) = crate::ai::goals::regions::region_center(record) else { continue };
            let id = intern(&mut c, name);
            c.row.extend([f64::from(id.0), p.x, p.y, p.z]);
        }
        c.row[0] = ((c.row.len() - 1) / 4) as f64;
    }
    // A map with flags (or a Campaign mission, whose objectives query map regions)
    // carries its region shapes and flag homes; other maps record exactly as before.
    if !flags.is_empty() || request.mode == "c" {
        if c.row.is_empty() { c.row.push(0.0); }
        let shapes = regions.unwrap_or(&[]).iter().filter_map(|r| region_record(r).map(|d| (r, d))).collect::<Vec<_>>();
        c.row.push(shapes.len() as f64);
        for (record, desc) in shapes {
            let name = record.get("name").and_then(bfe_content::Value::as_str).unwrap_or_default();
            let id = intern(&mut c, name);
            let kind = match desc.r#type { crate::gen::RegionType::Sphere => 0.0, crate::gen::RegionType::Box => 1.0, crate::gen::RegionType::Cylinder => 2.0 };
            let mut values = [0.0; 16];
            let has_matrix = match (&desc.matrix, &desc.center) {
                (Some(m), _) if m.len() >= 16 => { values.copy_from_slice(&m[..16]); 1.0 }
                (_, Some(centre)) => { for (v, x) in values.iter_mut().zip(centre.iter().take(3)) { *v = *x; } 0.0 }
                _ => continue,
            };
            c.row.extend([f64::from(id.0), kind, has_matrix]);
            c.row.extend(values);
            c.row.extend((0..3).map(|i| desc.size.get(i).copied().unwrap_or(0.0)));
        }
        c.row.push(flags.len() as f64);
        for (_, f) in flags {
            let icon = f.map_icon.as_ref().map_or(ABSENT, |n| f64::from(intern(&mut c, n).0));
            c.row.extend([f.team, f.home[0], f.home[1], f.home[2], f64::from(u8::from(f.life_span.is_some())), f.life_span.unwrap_or(0.0),
                icon, f.map_scale.filter(|s| *s >= 0.0).unwrap_or(ABSENT)]);
            for model in [&f.geometry, &f.carried_geometry] {
                let id = model.as_ref().map_or(ABSENT, |n| f64::from(intern(&mut c, n).0));
                c.row.push(id);
            }
            c.row.push(f.stand_rise.max(0.0));
        }
        c.row.push(f64::from(u8::from(space)));
    }
    c
}

/// A named region record of the composed map as a region shape.
fn region_record(record: &bfe_content::Value) -> Option<crate::gen::RegionDesc> {
    use bfe_content::Value;
    record.get("name").and_then(Value::as_str).filter(|n| !n.is_empty())?;
    let kind = match record.get("type").and_then(Value::as_str) {
        Some("box") => crate::gen::RegionType::Box, Some("cylinder") => crate::gen::RegionType::Cylinder, _ => crate::gen::RegionType::Sphere,
    };
    let list = |v: Option<&Value>| v.and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<f64>>());
    let size = list(record.get("size"))?;
    Some(crate::gen::RegionDesc { r#type: kind, matrix: list(record.get("matrix")), center: list(record.get("center")).or_else(|| list(record.get("position"))), size })
}

fn uint(n: f64) -> RuleResult<u32> {
    (f64::from(n as u32) == n).then_some(n as u32).ok_or(RuleError::InvalidValue)
}

pub(crate) fn apply(w: &mut World, c: &Call) -> RuleResult<()> {
    let invalid = RuleError::InvalidValue;
    if w.tick.running { return Err(invalid); }
    let [family, mode, commands, timers, score, time, rows @ ..] = c.args.as_slice() else { return Err(invalid) };
    if !rows.len().is_multiple_of(6) { return Err(invalid); }
    let label = |n: f64| {
        let utf16 = w.sim.strings.list.get(uint(n)? as usize).ok_or(invalid)?;
        String::from_utf16(utf16).map_err(|_| invalid)
    };
    let optional = |n| if n == ABSENT { Ok(None) } else { label(n).map(Some) };
    let family = GameFamily::parse(&label(*family)?).ok_or(invalid)?;
    let mode = label(*mode)?;
    if family != GameFamily::Swbf2 || mode.is_empty() { return Err(invalid); }
    if *time != ABSENT && (!time.is_finite() || *time < 0.0) { return Err(invalid); }
    let parameters = ModeParameters {
        command_limit: uint(*commands)?, timer_limit: uint(*timers)?,
        score_limit: (*score != ABSENT).then(|| uint(*score)).transpose()?,
        time_limit: (*time != ABSENT).then_some(*time),
    };
    let mut objects = Vec::with_capacity(rows.len() / 6);
    for &[kind, slot, generation, life, name, class] in rows.as_chunks::<6>().0 {
        let (slot, generation) = (uint(slot)?, uint(generation)?);
        let object = if kind == DOOR && generation == 0 && life == ABSENT {
            ObjectHandle::Door(slot)
        } else if kind == FLAG && generation == 0 && life == ABSENT {
            ObjectHandle::Flag(slot)
        } else if kind == F4ObjectKind::Post as u8 as f64 && life == ABSENT {
            ObjectHandle::Post(SpawnPost::Post(Ref::new(slot, generation)))
        } else if kind == F4ObjectKind::MobilePost as u8 as f64 && life == ABSENT {
            ObjectHandle::Post(SpawnPost::MobilePost(Ref::new(slot, generation)))
        } else {
            if !life.is_finite() || life < 0.0 { return Err(invalid); }
            if kind == HULL {
                ObjectHandle::Vehicle { vehicle: Ref::new(slot, generation), life }
            } else {
                let kind = [F4ObjectKind::Building, F4ObjectKind::Trap, F4ObjectKind::Animated].into_iter()
                    .find(|k| *k as u8 as f64 == kind).ok_or(invalid)?;
                ObjectHandle::Prop(F4Handle { kind, slot, generation, life })
            }
        };
        objects.push(NamedObject { object, name: optional(name)?, class: optional(class)? });
    }
    let Some((&count, coords)) = c.row.split_first() else {
        return crate::battle::f4_tail::select_rules(w, family, &mode, parameters, objects);
    };
    if !(count >= 0.0 && count.fract() == 0.0) || coords.len() < count as usize * 4 { return Err(invalid); }
    let (coords, extension) = coords.split_at(count as usize * 4);
    let mut ctf = if extension.is_empty() { None } else { Some(Box::new(decode_ctf(extension, &objects, &label)?)) };
    let (rows, remainder) = coords.as_chunks::<4>();
    if !remainder.is_empty() { return Err(invalid); }
    let mut centres = Vec::with_capacity(rows.len());
    for &[name, x, y, z] in rows {
        if !(x.is_finite() && y.is_finite() && z.is_finite()) { return Err(invalid); }
        centres.push((label(name)?.into_bytes().into_boxed_slice(), crate::ai::nav::math::Vec3::new(x, y, z)));
    }
    if let Some(flags) = ctf.as_mut().filter(|_| crate::battle::f4_tail::enhanced(&w.battle)) {
        for r in flags.prepare_short_names(&mode) {
            let [x, y, z] = r.centre;
            centres.push((r.name.as_bytes().into(), crate::ai::nav::math::Vec3::new(x, y, z)));
        }
    }
    let previous = w.battle.map_goal_regions.replace(crate::ai::goals::GoalRegions::new(centres));
    let result = crate::battle::f4_tail::select_rules_with_ctf(w, family, &mode, parameters, objects, ctf);
    if result.is_err() { w.battle.map_goal_regions = previous; }
    result
}

/// A flag map's extension: its region shapes, then its flags' teams, homes,
/// life spans and small-map pictures, then whether it is a space battle (the
/// flags' names are their object rows', in the same order).
fn decode_ctf(values: &[f64], objects: &[NamedObject], label: &impl Fn(f64) -> RuleResult<String>) -> RuleResult<crate::battle::ctf::Ctf> {
    use crate::gen::{RegionDesc, RegionType};
    let invalid = RuleError::InvalidValue;
    let count = |n: f64| (n >= 0.0 && n.fract() == 0.0).then_some(n as usize).ok_or(invalid);
    let (&shapes, rest) = values.split_first().ok_or(invalid)?;
    let shapes = count(shapes)?;
    if rest.len() < shapes * SHAPE + 1 { return Err(invalid); }
    let (records, rest) = rest.split_at(shapes * SHAPE);
    let mut regions = Vec::with_capacity(shapes);
    for r in records.chunks_exact(SHAPE) {
        if r.iter().any(|v| !v.is_finite()) { return Err(invalid); }
        let kind = match r[1] as u8 { 0 => RegionType::Sphere, 1 => RegionType::Box, 2 => RegionType::Cylinder, _ => return Err(invalid) };
        let (matrix, center) = if r[2] == 1.0 { (Some(r[3..19].to_vec()), None) } else { (None, Some(r[3..6].to_vec())) };
        regions.push((label(r[0])?, RegionDesc { r#type: kind, matrix, center, size: r[19..22].to_vec() }));
    }
    let (&flags, rest) = rest.split_first().ok_or(invalid)?;
    let flags = count(flags)?;
    let per = if rest.len() == flags * FLAG_VALUES + 1 {
        FLAG_VALUES
    } else if rest.len() == flags * OLD_FLAG_VALUES + 1 {
        OLD_FLAG_VALUES
    } else {
        return Err(invalid);
    };
    let (rest, space) = rest.split_at(flags * per);
    let space = match space[0] { 0.0 => false, 1.0 => true, _ => return Err(invalid) };
    let names = objects.iter().filter_map(|o| match o.object { ObjectHandle::Flag(i) => Some((i, o.name.clone())), _ => None }).collect::<Vec<_>>();
    if names.len() != flags || names.iter().enumerate().any(|(n, (i, _))| *i as usize != n) { return Err(invalid); }
    let mut homes = Vec::with_capacity(flags);
    for ((_, name), f) in names.into_iter().zip(rest.chunks_exact(per)) {
        if f.iter().any(|v| !v.is_finite()) || !(f[4] == 0.0 || f[4] == 1.0) { return Err(invalid); }
        homes.push(crate::battle::ctf::FlagHome {
            name: name.unwrap_or_default(), team: f[0], home: [f[1], f[2], f[3]], life_span: (f[4] == 1.0).then_some(f[5]),
            map_icon: if f[6] == ABSENT { None } else { Some(label(f[6])?) },
            map_scale: (f[7] != ABSENT).then_some(f[7]),
            geometry: if f[8] == ABSENT { None } else { Some(label(f[8])?) },
            carried_geometry: if f[9] == ABSENT { None } else { Some(label(f[9])?) },
            stand_rise: f.get(10).copied().unwrap_or(0.0).max(0.0),
        });
    }
    let mut ctf = crate::battle::ctf::Ctf::new(regions, homes);
    ctf.space = space;
    Ok(ctf)
}
