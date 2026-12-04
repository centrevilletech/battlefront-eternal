//! Synchronous Instant Action playback for repeatable battle frames.
use crate::{
    generated_input::{ClientCommand, ClientFlightCommand, ClientLook},
    local::{launch::Prepared, options::Options, runtime::Runtime},
    online::replay::History,
    scene::Scene,
};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use glow::HasContext;
use three::{Matrix4, Vector3};

pub(super) fn capture(
    opts: &super::super::cli::StandaloneOptions,
    map: &str,
    mut load: impl FnMut() -> glow::Context,
) -> Result<bool, String> {
    let root = opts
        .content_dir
        .as_deref()
        .ok_or("fixed battle needs content")?;
    let out = opts
        .shots_dir
        .as_deref()
        .ok_or("fixed battle needs output")?;
    let unit = super::value("unit");
    let desired = super::value("subject").unwrap_or_default();
    let tick = super::value("tick")
        .and_then(|t| t.parse::<u32>().ok())
        .unwrap_or(90)
        .max(2);
    let view_file = super::value("view").ok_or("fixed battle needs a camera file")?;
    let (mut world, mut scene, mut camera) = if bfe_family::swbf2::is_entry(map) {
        // A 2005 battle, named as `--script ia:` names one (`swbf2/cor1:cw:con`): admitted as
        // the game admits it, by its mission script, with the player left at the spawn screen,
        // and its scene read from the mission that script composed.
        use bfe_sim::world::admit::mission::{MissionPreferences, MissionSelection};
        let entry = bfe_family::swbf2::Entry::parse_short(map).ok_or_else(|| format!("invalid map name {map:?}"))?;
        let family = bfe_family::GameFamily::Swbf2;
        let side = super::value("side").unwrap_or_else(|| entry.side().into());
        let era = entry.era.clone().unwrap_or_else(|| if side == "all" || side == "imp" { "gcw" } else { "cw" }.into());
        let root = super::super::instant::battle_root(root, family, &entry.map);
        let selection = MissionSelection { family, map: entry.map.clone(), era, mode: entry.mode.clone(), seed: 7 };
        let options = bfe_sim::world::admit::Options {
            family, map: selection.map.clone(), mode: selection.mode.clone(), side, seed: 7, ..Default::default()
        };
        // aiUnits=N fields N bots a team; without it the mission's own count.
        let preferences = MissionPreferences { bots_per_team: super::value("aiUnits").and_then(|v| v.parse().ok()), ..Default::default() };
        let (mut setup, journal) = Prepared::developer_mission(&root, &options, &selection, preferences)?;
        setup.engine.use_mission_spawn_screen();
        let world = Runtime::new(*setup.engine, *setup.admission, CLOCK_START_MS, CLOCK_UNIX_MS)?;
        let textures = crate::scene::TextureOptions::discover(&load(), true);
        let prepared = Scene::prepare_scripted(
            &root, &selection.map, &journal.resources.query, &journal.resources.mission_json, textures, true,
        )?;
        let (scene, camera) = crate::loading_work::finish(Scene::open_prepared(prepared, opts.size, load))?;
        (world, scene, camera)
    } else {
        let side = super::value("side").unwrap_or_else(|| "rep".into());
        let root_str = root.to_str().ok_or("invalid content path")?;
        let mut args: Vec<String> = [
            "--local", map, root_str, "--side", &side, "--seed", "7", "--ai", "classic", "--heroes",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        if let Some(name) = &unit {
            args.push("--unit".into());
            args.push(name.clone());
        }
        let mut options = Options::parse(&args, None)?.ok_or("invalid fixed battle options")?;
        // aiUnits=N on a 2004 battle is Instant Action's own rule: a share
        // of the map's own count against the game's 16, never more.
        if let Some(units) = super::value("aiUnits").and_then(|v| v.parse::<u32>().ok()) {
            options.bots.scale_percent = (units.min(16) * 100 / 16).max(1) as u8;
        }
        let setup = Prepared::new(&options)?;
        let world = Runtime::new(
            *setup.engine,
            *setup.admission,
            CLOCK_START_MS,
            CLOCK_UNIX_MS,
        )?;
        let query = format!("?map={map}&side={side}&ai=classic&seed=7&heroes=on");
        let (scene, camera) = Scene::load_online(root, &query, opts.size, load)?;
        (world, scene, camera)
    };
    // The bench's own graphics choices (owner=1 is one player's set:
    // renderScale 1.5, shadows ultra, AA 4x, temporal, view max, water
    // ultra), so a frozen frame is also a repeatable frame-cost measure.
    // Any named choice overrides its part.
    let owner = super::value("owner").is_some();
    let pick = |key: &str, owner_value: &str| super::value(key).unwrap_or_else(|| if owner { owner_value.into() } else { String::new() });
    let scale: f64 = pick("renderScale", "1.5").parse().unwrap_or(1.);
    if scale != 1. || owner { scene.set_resolution(scale, 0., 0.)?; }
    let shadows = pick("shadows", "ultra");
    if !shadows.is_empty() { scene.set_shadows(&shadows)?; }
    let upscaler = pick("upscaler", "temporal");
    if owner || super::value("bloom").is_some() || super::value("upscaler").is_some() {
        let on = |key: &str| super::value(key).map_or(owner, |v| v != "0" && v != "false");
        scene.set_post_effects(on("bloom"), on("bloom"), on("softFocus"), if upscaler.is_empty() { "temporal" } else { &upscaler })?;
    }
    let aa = pick("antialiasing", "4x");
    if !aa.is_empty() { scene.set_antialiasing(&aa, if upscaler.is_empty() { "temporal" } else { &upscaler })?; }
    let view_distance = pick("viewDistance", "max");
    if !view_distance.is_empty() { scene.set_view_distance(&view_distance); }
    let water = pick("waterQuality", "ultra");
    if !water.is_empty() {
        scene.set_water_settings(&crate::water_host::Settings { quality: water, ..Default::default() })?;
    }
    let online = scene.online.as_mut().ok_or("missing battle presentation")?;
    let replay = online
        .replay
        .take()
        .ok_or("missing battle prediction resources")?;
    let history = History::default();
    let mut subject = None;
    for t in 1..=tick {
        let command = ClientCommand {
            generation: world.receiver().own.generation,
            sequence: t as f64,
            ..Default::default()
        };
        world.step(
            &command,
            &ClientLook::default(),
            &ClientFlightCommand::default(),
        )?;
        let receiver = world.receiver_mut();
        receiver.clock.shown = receiver.latest;
        if t == tick.saturating_sub(24).max(1) {
            let online = scene.online.as_ref().unwrap();
            let mut census = std::collections::BTreeMap::new();
            let mut candidates = Vec::new();
            for row in receiver.active() {
                let kind = row[r::KIND] as u32;
                if kind > k::VEHICLE || row[r::DEAD] != 0. {
                    continue;
                }
                let name = if kind == k::VEHICLE {
                    "vehicle"
                } else {
                    online.class_name(row[r::CLASS_ID] as usize)
                };
                *census.entry(name.to_string()).or_insert(0usize) += 1;
                candidates.push((
                    row[r::ID] as u32,
                    name.to_string(),
                    std::array::from_fn::<_, 3, _>(|i| row[r::POSITION + i]),
                ));
            }
            candidates.sort_by_key(|(id, _, _)| *id);
            let picked = candidates
                .iter()
                .find(|(_, name, _)| !desired.is_empty() && name.contains(&desired))
                .or_else(|| candidates.first())
                .ok_or("fixed battle has no living subjects")?;
            let (_, name, p) = picked;
            let far = name == "vehicle";
            let dist = if far { 13. } else { 4.2 };
            let aim = Vector3::new(p[0], p[1] + if far { 1.8 } else { 0.9 }, p[2]);
            let eye = Vector3::new(aim.x - dist * 0.63, aim.y + dist * 0.27, aim.z + dist);
            let mut m = Matrix4::default();
            m.look_at(&eye, &aim, &Vector3::new(0., 1., 0.))
                .set_position_v3(&eye)
                .invert();
            let view = serde_json::json!({"position":[eye.x,eye.y,eye.z],"inverse":m.elements,"projection":camera.snapshot().values[..16].to_vec()});
            std::fs::write(&view_file, serde_json::to_vec(&view).unwrap())
                .map_err(|e| e.to_string())?;
            eprintln!("fixed battle {map} target {picked:?} census={census:?}");
            subject = Some(picked.0);
        }
        scene.present_network(receiver, &replay, &history, &mut camera, 1. / 60.);
        receiver.publications.clear();
    }
    if super::value("parade").is_some() {
        let field = Field { receiver: world.receiver(), replay: &replay, history: &history, view_file: &view_file };
        return parade(opts, map, tick, &field, &mut scene, &mut camera, out);
    }
    if subject.is_none() {
        return Err("missing fixed camera subject".into());
    }
    let mut view = *camera.snapshot();
    super::apply_view(&mut view);
    scene.draw(&view)?;
    scene.canvas.show();
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    super::super::script::write_png(
        &out.join("world.png"),
        opts.size[0] as u32,
        opts.size[1] as u32,
        &scene.pixels()?,
    )?;
    let draws: usize = super::value("draws").and_then(|v| v.parse().ok()).unwrap_or(48).clamp(8, 960);
    let mut times = vec![0.; draws];
    for t in &mut times {
        let start = std::time::Instant::now();
        scene.draw(&view)?;
        unsafe {
            scene.bridge.r.core.gl.finish();
        }
        *t = start.elapsed().as_secs_f64() * 1000.;
    }
    times.sort_by(f64::total_cmp);
    eprintln!(
        "fixed battle {map} tick={tick} draws={draws} median_ms={} p95_ms={}",
        times[draws / 2], times[draws * 95 / 100]
    );
    Ok(true)
}

/// The battle a parade walks: its units at the tick, what the frame's records are made from,
/// and the file the fixed eye is read from.
struct Field<'a> {
    receiver: &'a crate::online::receiver::Receiver,
    replay: &'a crate::online::replay::Replay,
    history: &'a History,
    view_file: &'a str,
}

/// The share of a frame's middle window (half its width and height given as shares of the
/// frame's) whose pixels are brighter in `lit` than in `dark` by more than a rounding step.
fn answering_share(lit: &[u8], dark: &[u8], size: [usize; 2], half: [f64; 2]) -> f64 {
    let (w, h) = (size[0], size[1]);
    let reach = [((w as f64 * half[0]) as usize).max(1), ((h as f64 * half[1]) as usize).max(1)];
    let (x0, x1) = ((w / 2).saturating_sub(reach[0]), (w / 2 + reach[0]).min(w));
    let (y0, y1) = ((h / 2).saturating_sub(reach[1]), (h / 2 + reach[1]).min(h));
    let (mut answering, mut all) = (0usize, 0usize);
    for y in y0..y1 {
        for x in x0..x1 {
            let at = (y * w + x) * 4;
            let (Some(a), Some(b)) = (lit.get(at..at + 3), dark.get(at..at + 3)) else { continue };
            all += 1;
            if a.iter().zip(b).any(|(a, b)| a.saturating_sub(*b) >= 8) {
                answering += 1;
            }
        }
    }
    if all == 0 { 0. } else { answering as f64 / all as f64 }
}

/// A class of units in the field: its kind, and the ids and feet of a few of its units.
type Class = (u32, Vec<(u32, [f64; 3])>);

/// The unit light check on a real battle (`parade` in BFE_BENCH, beside `fixed_battle`): a
/// living unit of every class in the field at the tick (soldiers, walkers, vehicles) is put in
/// the middle of the frame and drawn twice, under its game's plain white light and under no
/// light (`Scene::light_plain`). The pixels that differ are the ones the game's light reaches.
/// A unit drawn by a program that reads none of its game's light, or drawn without its texture,
/// is as black in the lit frame as in the unlit one: the droidekas of the 2005 game were, on the
/// 2004 game's program, wherever a map's light was in its shade regions alone.
///
/// The eye is tried from six sides (a wall may stand in one), from two distances and at the
/// heights a body of the unit's kind may be at, on up to four units of the class (one may stand
/// in a bush), and the class takes its best. The shots folder gets `parade.json`, every class
/// with the share of its window that answered, and the white frame of each class that answered
/// on less than a fifth. Such a class is black: the capture then ends as an error that names
/// them.
fn parade(
    opts: &super::super::cli::StandaloneOptions,
    map: &str,
    tick: u32,
    field: &Field,
    scene: &mut Scene,
    camera: &mut crate::scene::MapCamera,
    out: &std::path::Path,
) -> Result<bool, String> {
    const ANSWERS: f64 = 0.2;
    const STAND_INS: usize = 4;
    let receiver = field.receiver;
    // Every class in the field.
    let mut subjects: std::collections::BTreeMap<String, Class> = Default::default();
    {
        let online = scene.online.as_ref().ok_or("missing battle presentation")?;
        for row in receiver.active() {
            let kind = row[r::KIND] as u32;
            if kind > k::VEHICLE || row[r::DEAD] != 0. || row[r::HEALTH] <= 0. || (kind == k::SOLDIER && row[r::SEAT_PRESENT] != 0.) {
                continue;
            }
            let class = online.class_name(row[r::CLASS_ID] as usize);
            let name = if class.is_empty() { format!("{} {}", if kind == k::VEHICLE { "vehicle" } else { "class" }, row[r::CLASS_ID]) } else { class.to_string() };
            let units = &mut subjects.entry(name).or_insert((kind, Vec::new())).1;
            if units.len() < STAND_INS {
                units.push((row[r::ID] as u32, std::array::from_fn(|i| row[r::POSITION + i])));
            }
        }
    }
    if subjects.is_empty() {
        return Err(format!("unit light: {map} has no living unit at tick {tick}"));
    }
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let size = [opts.size[0] as usize, opts.size[1] as usize];
    let projection = camera.snapshot().values[..16].to_vec();
    let (mut rows, mut black) = (Vec::new(), Vec::new());
    for (name, (kind, units)) in &subjects {
        // How high over its feet a unit's body may be and how far off the eye stands: a soldier
        // or a creature half his height, a droideka's shell over its legs, a speeder at the
        // knee or a walker's hull many metres up. `half` is the window a body fills from there.
        let (lifts, dists, half): (&[f64], &[f64], [f64; 2]) = match *kind {
            k::VEHICLE => (&[1.8, 0.8, 5., 9., 14.], &[13., 6.], [0.05, 0.07]),
            k::DROIDEKA => (&[1.3, 0.6], &[3.2, 1.8], [0.04, 0.08]),
            _ => (&[1.05, 0.55], &[3.2, 1.8], [0.04, 0.09]),
        };
        let (mut best, mut kept, mut shown) = (-1., Vec::new(), 0);
        'stands: for (id, p) in units {
            for &dist in dists {
                for &lift in lifts {
                    let aim = Vector3::new(p[0], p[1] + lift, p[2]);
                    for side in 0..6 {
                        let turn = std::f64::consts::TAU * f64::from(side) / 6. + 0.55;
                        let eye = Vector3::new(aim.x + dist * turn.sin(), aim.y + dist * 0.27, aim.z + dist * turn.cos());
                        let mut m = Matrix4::default();
                        m.look_at(&eye, &aim, &Vector3::new(0., 1., 0.)).set_position_v3(&eye).invert();
                        let shot = serde_json::json!({"position":[eye.x,eye.y,eye.z],"inverse":m.elements,"projection":projection});
                        std::fs::write(field.view_file, serde_json::to_vec(&shot).unwrap()).map_err(|e| e.to_string())?;
                        // The frame's records are made for the eye that draws them.
                        scene.present_network(receiver, field.replay, field.history, camera, 1. / 60.);
                        let mut view = *camera.snapshot();
                        super::apply_view(&mut view);
                        scene.light_plain(&mut view, 1.);
                        scene.draw(&view)?;
                        let lit = scene.pixels()?;
                        scene.light_plain(&mut view, 0.);
                        scene.draw(&view)?;
                        let share = answering_share(&lit, &scene.pixels()?, size, half);
                        if share > best {
                            (best, kept, shown) = (share, lit, *id);
                        }
                        if best >= 0.5 {
                            break 'stands;
                        }
                    }
                }
            }
        }
        eprintln!("unit light: {map} {name}: the game's white light reaches {:.0}% of its window", best * 100.);
        if best < ANSWERS {
            let file = format!("parade-{}.png", name.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
            super::super::script::write_png(&out.join(file), opts.size[0] as u32, opts.size[1] as u32, &kept)?;
            black.push(name.clone());
        }
        rows.push(serde_json::json!({"class": name, "kind": kind, "id": shown, "share": (best * 1000.).round() / 1000., "ok": best >= ANSWERS}));
    }
    let report = serde_json::json!({"map": map, "tick": tick, "swbf2": scene.is_swbf2(), "answers": ANSWERS, "classes": rows, "black": black});
    std::fs::write(out.join("parade.json"), serde_json::to_vec_pretty(&report).unwrap()).map_err(|e| e.to_string())?;
    eprintln!("unit light: {map} tick {tick}: {} classes in the field, {} black", subjects.len(), black.len());
    if black.is_empty() { Ok(true) } else { Err(format!("unit light: drawn black under the game's white light on {map}: {}", black.join(", "))) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_window_answers_where_the_white_light_made_it_brighter() {
        // A 10 x 10 frame; the middle window is 4 x 4 (a fifth of each side either way).
        let size = [10usize, 10];
        let frame = |paint: &dyn Fn(usize, usize) -> u8| -> Vec<u8> {
            (0..100).flat_map(|i| { let v = paint(i % 10, i / 10); [v, v, v, 255] }).collect()
        };
        let dark = frame(&|_, _| 0);
        // A lit unit over the whole window, a black one, and one that fills its left half.
        assert_eq!(super::answering_share(&frame(&|_, _| 120), &dark, size, [0.2, 0.2]), 1.);
        assert_eq!(super::answering_share(&dark, &dark, size, [0.2, 0.2]), 0.);
        assert_eq!(super::answering_share(&frame(&|x, _| if x < 5 { 120 } else { 0 }), &dark, size, [0.2, 0.2]), 0.5);
        // What is bright in both frames (a lamp, a glowing part, the world behind) answers nothing,
        // and a rounding step is no answer.
        let bright = frame(&|_, _| 200);
        assert_eq!(super::answering_share(&bright, &bright, size, [0.2, 0.2]), 0.);
        assert_eq!(super::answering_share(&frame(&|_, _| 7), &dark, size, [0.2, 0.2]), 0.);
        // A frame that is no frame answers nothing.
        assert_eq!(super::answering_share(&[], &[], size, [0.2, 0.2]), 0.);
    }
}
