//! Synchronous Instant Action playback for repeatable battle frames.
mod audit;
mod tow;
use crate::{
    generated_input::{ClientCommand, ClientFlightCommand, ClientLook},
    local::{launch::Prepared, options::Options, runtime::Runtime},
    online::replay::History,
    scene::Scene,
};
use bfe_content_native::setup::admission::{CLOCK_START_MS, CLOCK_UNIX_MS};
use bfe_presentation::network_layout::{net_kind as k, net_record as r};
use three::{Matrix4, Vector3};

pub(super) fn capture(
    opts: &super::super::cli::StandaloneOptions,
    map: &str,
    graphics: &crate::graphics::Context,
) -> Result<bool, String> {
    let load = || graphics.gl();
    let root = opts
        .content_dir
        .as_deref()
        .ok_or("fixed battle needs content")?;
    let out = opts
        .shots_dir
        .as_deref()
        .ok_or("fixed battle needs output")?;
    let compress = super::value("textureCompression").is_none_or(|v| v != "0" && v != "false");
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
        // Held while the bench battle reads it.
        let played = super::super::instant::battle_root(root, bfe_shell::launch::PlannedBattle {
            family, map: &entry.map, era: Some(&era), mode: &entry.mode,
        });
        let root = played.root.clone();
        let selection = MissionSelection { family, map: entry.map.clone(), era, mode: entry.mode.clone(), seed: 7 };
        // heroes=1 turns the battle's heroes on, a team's unlocked for a bot after a second.
        use bfe_sim::battle::rules::hero_award::{HeroAssign, HeroSettings, HeroUnlock};
        let heroes = super::value("heroes").is_some();
        let options = bfe_sim::world::admit::Options {
            family, map: selection.map.clone(), mode: selection.mode.clone(), side, seed: 7, heroes, ..Default::default()
        };
        // aiUnits=N fields N bots a team; without it the mission's own count.
        let preferences = MissionPreferences {
            bots_per_team: super::value("aiUnits").and_then(|v| v.parse().ok()),
            heroes: heroes.then_some(HeroSettings { unlock: HeroUnlock::Seconds(1), assign: HeroAssign::Random, respawn: Some(1), ..Default::default() }),
            ..Default::default()
        };
        let (mut setup, journal) = Prepared::developer_mission(&root, &options, &selection, preferences)?;
        setup.engine.use_mission_spawn_screen();
        let world = Runtime::new(*setup.engine, *setup.admission, CLOCK_START_MS, CLOCK_UNIX_MS)?;
        let textures = crate::scene::TextureOptions::discover(&load(), compress);
        let prepared = Scene::prepare_scripted(
            &root, &selection.map, &journal.resources.query, &journal.resources.mission_json, textures, true, "",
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
        let textures = crate::scene::TextureOptions::discover(&load(), compress);
        let prepared = Scene::prepare_online(root, &query, textures, "")?;
        let (scene, camera) = crate::loading_work::finish(Scene::open_prepared(prepared, opts.size, load))?;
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
    if let Some(choice) = super::value("ambientOcclusion") {
        scene.set_ambient_occlusion(&choice);
    }
    if let Some(enabled) = super::value("lamps") {
        crate::loading_work::finish(scene.set_lamp_lighting(enabled == "1"))?;
    }
    let upscaler = pick("upscaler", "temporal");
    let sharpness = super::value("upscaleSharpness").and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite()).unwrap_or(0.4).clamp(0., 1.);
    scene.bridge.r.post_chain.input[bfe_render::post_chain::layout::facts::SHARPNESS] = sharpness;
    if owner || super::value("bloom").is_some() || super::value("upscaler").is_some() {
        let on = |key: &str| super::value(key).map_or(owner, |v| v != "0" && v != "false");
        scene.set_post_effects(on("bloom"), on("bloom"), on("softFocus"), if upscaler.is_empty() { "temporal" } else { &upscaler })?;
    }
    let aa = pick("antialiasing", "4x");
    if !aa.is_empty() { scene.set_antialiasing(&aa, if upscaler.is_empty() { "temporal" } else { &upscaler })?; }
    if let Some(quality) = super::value("farTerrain") {
        scene.set_far_terrain(quality == "reduced")?;
    }
    let view_distance = pick("viewDistance", "max");
    if !view_distance.is_empty() {
        let (fade, far) = scene.set_view_distance(&view_distance);
        camera.set_view_range(fade, far);
    }
    // `look=classic` or `look=enhanced`: the looks a player's Classic or Enhanced choices set (ocean and
    // sky, splashes and steam, tree and terrain detail, sabers); without it, the client's defaults.
    let look = super::value("look");
    let enhanced = look.as_deref() != Some("classic");
    let water = pick("waterQuality", "ultra");
    if !water.is_empty() || look.is_some() {
        let mut settings = crate::water_host::Settings::default();
        if !water.is_empty() {
            settings.quality = water;
        }
        if look.is_some() {
            let choice = if enhanced { "enhanced" } else { "original" };
            (settings.ocean, settings.environment) = (choice.into(), choice.into());
        }
        scene.set_water_settings(&settings)?;
    }
    if look.is_some() {
        scene.set_material_detail(true, enhanced);
        scene.set_tree_detail(enhanced)?;
        scene.saber_enhanced = super::value("saberEffects").map_or(enhanced, |s| s == "enhanced");
    }
    let online = scene.online.as_mut().ok_or("missing battle presentation")?;
    let mut replay = online
        .replay
        .take()
        .ok_or("missing battle prediction resources")?;
    let history = History::default();
    let mut subject = None;
    // The fixed eye, the point it looks at and the subject's feet.
    let mut look = None;
    // effects=1: the effects check (see `effects_check`). Its blast starts
    // ten ticks before the frozen frame, its bolt in the last tick.
    let check = super::value("effects").filter(|v| !v.is_empty() && v != "0");
    let cable = super::value("tow");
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
                // A vehicle is named by its class too (`subject=rep_walk_atte`).
                let name = if kind == k::VEHICLE {
                    format!("vehicle {}", online.class_name(row[r::CLASS_ID] as usize)).trim_end().to_string()
                } else {
                    online.class_name(row[r::CLASS_ID] as usize).to_string()
                };
                *census.entry(name.clone()).or_insert(0usize) += 1;
                candidates.push((
                    row[r::ID] as u32,
                    name,
                    std::array::from_fn::<_, 3, _>(|i| row[r::POSITION + i]),
                ));
            }
            candidates.sort_by_key(|(id, _, _)| *id);
            for (id, name, p) in candidates.iter().filter(|(_, name, _)| name.starts_with("vehicle")) {
                eprintln!("fixed battle {map} {name} {id} at {p:.2?}");
            }
            // near=x,y,z: the subject is the living unit (of the named class, with `subject`)
            // nearest that point, and the log lists the nearest few with where they stand.
            let near: Vec<f64> = super::value("near").map(|v| v.split(',').filter_map(|s| s.parse().ok()).collect()).unwrap_or_default();
            if near.len() >= 3 {
                let apart = |p: &[f64; 3]| (0..3).map(|i| (p[i] - near[i]).powi(2)).sum::<f64>().sqrt();
                candidates.retain(|(_, name, _)| desired.is_empty() || name.contains(&desired));
                candidates.sort_by(|a, b| apart(&a.2).total_cmp(&apart(&b.2)));
                for (id, name, p) in candidates.iter().take(6) {
                    eprintln!("fixed battle {map} tick={t} near: {id} {name} at [{:.2}, {:.2}, {:.2}] {:.2} m", p[0], p[1], p[2], apart(p));
                }
            }
            let picked = candidates
                .iter()
                .find(|(_, name, _)| near.len() >= 3 || (!desired.is_empty() && name.contains(&desired)))
                .or_else(|| if super::value("strictSubject").as_deref() == Some("1") && !desired.is_empty() {
                    None
                } else {
                    candidates.first()
                })
                .ok_or_else(|| format!("fixed battle has no living subject matching {desired:?}"))?;
            let (_, name, p) = picked;
            let far = name.starts_with("vehicle");
            let dist = if far { 13. } else { 4.2 };
            let aim = Vector3::new(p[0], p[1] + if far { 1.8 } else { 0.9 }, p[2]);
            let eye = Vector3::new(aim.x - dist * 0.63, aim.y + dist * 0.27, aim.z + dist);
            // eye=x,y,z,yaw,pitch[,fovY] (degrees; the yaw as a bug report's
            // facing gives it): an eye of its own in place of the one behind
            // the subject, looking that way, with that vertical field of view.
            let spot: Vec<f64> = super::value("eye").map(|v| v.split(',').filter_map(|s| s.parse().ok()).collect()).unwrap_or_default();
            let (eye, aim) = if spot.len() >= 5 {
                let (yaw, pitch) = (spot[3].to_radians(), spot[4].to_radians());
                let at = |d: f64| Vector3::new(spot[0] + d * pitch.cos() * yaw.sin(), spot[1] + d * pitch.sin(), spot[2] + d * pitch.cos() * yaw.cos());
                (at(0.), at(4.2))
            } else {
                (eye, aim)
            };
            let mut projection = camera.snapshot().values[..16].to_vec();
            if let Some(fov) = spot.get(5).filter(|_| projection[5] != 0.) {
                let focal = 1. / (fov.to_radians() / 2.).tan();
                projection[0] *= focal / projection[5];
                projection[5] = focal;
            }
            let mut m = Matrix4::default();
            m.look_at(&eye, &aim, &Vector3::new(0., 1., 0.))
                .set_position_v3(&eye)
                .invert();
            let feet = if spot.len() >= 5 { [aim.x, aim.y - 0.9, aim.z] } else { *p };
            look = Some(([eye.x, eye.y, eye.z], [aim.x, aim.y, aim.z], feet));
            let view = serde_json::json!({"position":[eye.x,eye.y,eye.z],"inverse":m.elements,"projection":projection});
            std::fs::write(&view_file, serde_json::to_vec(&view).unwrap())
                .map_err(|e| e.to_string())?;
            eprintln!("fixed battle {map} target {picked:?} census={census:?}");
            subject = Some(picked.0);
        }
        if let (Some(_), Some(look)) = (&check, look) {
            if t == tick.saturating_sub(10) || t == tick {
                start_check_effect(&mut scene, look, tick, t == tick)?;
            }
        }
        if let Some(mode) = cable.as_deref().filter(|_| t == tick) {
            tow::stage(mode, scene.online.as_deref().unwrap(), receiver, &mut replay)?;
        }
        scene.present_network(receiver, &replay, &history, &mut camera, 1. / 60.);
        receiver.publications.clear();
    }
    if super::value("parade").is_some() {
        let field = Field { graphics, receiver: world.receiver(), replay: &replay, history: &history, view_file: &view_file };
        return parade(opts, map, tick, &field, &mut scene, &mut camera, out);
    }
    if subject.is_none() {
        return Err("missing fixed camera subject".into());
    }
    let mut view = *camera.snapshot();
    super::apply_view(&mut view);
    // A capture must prove the requested method generated every frame.
    // Never label temporal fallback pixels as an SDK's output.
    let requested = bfe_interface::options::DeviceUpscaler::from_id(&upscaler);
    let draw = |scene: &mut Scene| -> Result<(), String> {
        super::draw_capture(graphics, scene, &view)?;
        if let Some(kind) = requested {
            if graphics.device_upscaler().map(|active| active.kind) != Some(kind) {
                return Err(format!("fixed battle did not use {} on {}", kind.label(), graphics.id()));
            }
        }
        Ok(())
    };
    let warmup = super::value("warmup").and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(if requested.is_some() { 32 } else { 0 }).min(128);
    for _ in 0..=warmup {
        draw(&mut scene)?;
    }
    scene.canvas.show();
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let pixels = scene.pixels()?;
    super::super::script::write_png(
        &out.join("world.png"),
        opts.size[0] as u32,
        opts.size[1] as u32,
        &pixels,
    )?;
    eprintln!("fixed battle {map} tick={tick} renderer={} draws={} warmup={warmup} device_upscaler={}",
        graphics.id(), scene.draws, graphics.device_upscaler().map_or("none", |active| active.kind.id()));
    if let Some(status) = scene.presentation(graphics.id()) {
        eprintln!("fixed battle presentation {status}");
    }
    if let Some(spec) = super::value("audit") {
        if spec != "1" && (upscaler != "off" || super::value("captureOnly").as_deref() != Some("1")) {
            return Err("layer comparisons require upscaler=off and captureOnly=1".into());
        }
        audit::record(graphics, &mut scene, &view, out, &pixels, &spec)?;
    }
    drop(pixels);
    // A single screenshot needs neither a timing run nor the full matrix
    // of depth and blend checks. The same effects have already been queued.
    if super::value("captureOnly").as_deref() == Some("1") {
        return Ok(true);
    }
    if let Some(spec) = check {
        // A settings change re-sizes what the frame's presentation sizes
        // (the particles' depth among them): each combination presents the
        // standing world once, as a frame of the game would.
        let mut present = |scene: &mut Scene| {
            let receiver = world.receiver_mut();
            scene.present_network(receiver, &replay, &history, &mut camera, 0.);
            receiver.publications.clear();
        };
        return effects_check(graphics, &mut scene, &view, opts.size, &spec, out, &mut present);
    }
    let draws: usize = super::value("draws").and_then(|v| v.parse().ok()).unwrap_or(48).clamp(8, 960);
    let mut times = vec![0.; draws];
    for t in &mut times {
        let start = std::time::Instant::now();
        draw(&mut scene)?;
        graphics.finish(&scene.bridge.r.core.gl)?;
        *t = start.elapsed().as_secs_f64() * 1000.;
    }
    times.sort_by(f64::total_cmp);
    eprintln!(
        "fixed battle {map} tick={tick} draws={draws} median_ms={} p95_ms={}",
        times[draws / 2], times[draws * 95 / 100]
    );
    Ok(true)
}

/// The effects check's blast: a thermal detonator's where the battle has
/// one, else the first explosion it lists.
const CHECK_BLASTS: [&str; 2] = ["com_sfx_weap_grenade_thermal_exp", "com_sfx_weap_rad_exp_md"];

/// One of the effects check's two effects, started in front of the fixed eye
/// (`look`: the eye, the point it looks at and the subject's feet): a blast
/// two metres to the right of the point the eye looks at (the right half of
/// the window), its centre half way between that point and the subject's
/// feet, or (`bolt`) a rifle bolt flying leftward from a metre before that
/// point (the left half).
fn start_check_effect(scene: &mut Scene, look: ([f64; 3], [f64; 3], [f64; 3]), tick: u32, bolt: bool) -> Result<(), String> {
    let (eye, aim, feet) = look;
    let unit = |v: [f64; 3]| {
        let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
        v.map(|c| c / length)
    };
    let forward = unit(std::array::from_fn(|i| aim[i] - eye[i]));
    let right = unit([-forward[2], 0., forward[0]]);
    let combat = &mut scene.online.as_mut().ok_or("missing battle presentation")?.combat;
    if bolt {
        let origin = std::array::from_fn(|i| aim[i] - forward[i] - 0.5 * right[i]);
        // A 2005 battle draws its bolts from its mission's round classes, as
        // a shot another soldier fires; a 2004 one as the player's own round.
        // A 2005 bolt is short (a rifle round's streak is about a metre): it
        // starts well inside the left side the check counts.
        let start: [f64; 3] = std::array::from_fn(|i| origin[i] - 2. * right[i]);
        if combat.observe_check_bolt(start, right.map(|c| -c)) {
            eprintln!("effects check: 2005 bolt from {start:.2?}");
            return Ok(());
        }
        let weapon = combat.bolt_weapon().ok_or("no weapon of the battle fires a bolt")?;
        combat.predict(weapon, 0, f64::from(tick), 0, origin, right.map(|c| -c), [0., 0.], &mut |_, _, _| None);
        eprintln!("effects check: bolt of weapon {weapon} from {origin:.2?}");
    } else {
        let blast = CHECK_BLASTS.iter().find_map(|name| combat.find_effect_group(name))
            .or_else(|| combat.effect_names.iter().find(|(name, _)| name.contains("_exp")).map(|(_, id)| *id))
            .ok_or("no explosion effect in the battle")?;
        let name = combat.effect_names.iter().find(|(_, id)| *id == blast).map_or("?", |(name, _)| name.as_str()).to_string();
        let at: [f64; 3] = std::array::from_fn(|i| (aim[i] + feet[i]) / 2. + 2. * right[i]);
        // Between two frames, as a droid's death blast is asked for: it joins
        // the next frame's spawn batch.
        combat.present_effect(Some(blast), at, 7);
        eprintln!("effects check: blast {name} at {at:.2?}");
    }
    Ok(())
}

/// effects=1 (`all`: the whole matrix; any other value: the bench's own
/// settings alone): the effects check. With the check's bolt and blast in
/// view, the frozen frame is drawn at every combination of upscaler, render
/// scale, antialiasing and water quality three times: as it is, with its
/// soft particles reading no depth (`reference`: every effect drawn whole,
/// whatever the frame did with the scene's depth), and without its effect
/// draws. The window pixels the effects change are counted on each side
/// (`bolt` left, `blast` right; `noise` is the same count between two draws
/// without them). A line per combination, then `effects check: done`, or
/// `effects check: FAILED` naming each combination where a count is under
/// nine tenths of its reference or a quarter of the largest seen (bolts only
/// in a battle where a reference frame shows the check's bolt).
fn effects_check(
    graphics: &crate::graphics::Context,
    scene: &mut Scene,
    view: &crate::scene::View,
    size: [i32; 2],
    spec: &str,
    out: &std::path::Path,
    present: &mut dyn FnMut(&mut Scene),
) -> Result<bool, String> {
    let mut combos = Vec::new();
    if spec == "all" {
        for upscaler in ["spatial", "temporal", "off"] {
            for scale in [1.0, 1.5, 2.0] {
                for aa in ["off", "4x", "8x"] {
                    for water in ["low", "ultra"] {
                        combos.push(Some((upscaler, scale, aa, water)));
                    }
                }
            }
        }
    } else {
        combos.push(None);
    }
    let settle = |scene: &mut Scene| -> Result<Vec<u8>, String> {
        // A temporal history settles over a few frames.
        for _ in 0..6 {
            super::draw_capture(graphics, scene, view)?;
        }
        scene.pixels()
    };
    let mut rows = Vec::new();
    for combo in combos {
        if let Some((upscaler, scale, aa, water)) = combo {
            scene.set_resolution(scale, 0., 0.)?;
            scene.set_post_effects(true, true, true, upscaler)?;
            scene.set_antialiasing(aa, upscaler)?;
            scene.set_water_settings(&crate::water_host::Settings { quality: water.into(), ..Default::default() })?;
            present(scene);
        }
        use bfe_render::effects::{IN_DRAWS, IN_SOFT};
        let with = settle(scene)?;
        let soft = scene.bridge.r.effects.input[IN_SOFT];
        scene.bridge.r.effects.input[IN_SOFT] = 0.;
        let reference = settle(scene);
        scene.bridge.r.effects.input[IN_SOFT] = soft;
        let reference = reference?;
        let draws = scene.bridge.r.effects.input[IN_DRAWS];
        scene.bridge.r.effects.input[IN_DRAWS] = 0.;
        let without = settle(scene).and_then(|without| Ok((without, settle(scene)?)));
        scene.bridge.r.effects.input[IN_DRAWS] = draws;
        let (without, again) = without?;
        let drawn = changed_sides(&with, &without, size);
        let whole = changed_sides(&reference, &without, size);
        let noise = changed_sides(&without, &again, size);
        let name = combo.map_or("bench settings".to_string(), |(u, s, a, w)| format!("upscaler={u} scale={s} antialiasing={a} water={w}"));
        eprintln!(
            "effects check: {name} bolt={} blast={} reference={}/{} noise={}",
            drawn.0, drawn.1, whole.0, whole.1, noise.0 + noise.1
        );
        if rows.is_empty() {
            super::super::script::write_png(&out.join("effects-without.png"), size[0] as u32, size[1] as u32, &without)?;
        }
        rows.push((name, drawn, whole));
    }
    let most = |pick: fn(&(usize, usize)) -> usize| rows.iter().map(|r| pick(&r.1)).max().unwrap_or(0);
    let (bolts, blasts) = (most(|d| d.0), most(|d| d.1));
    // A battle whose check bolt shows in no reference frame (none of its
    // weapons fires a bolt) has its blast judged alone. Bolts are judged
    // where a reference draws one (more than a temporal frame's shimmer).
    let judge_bolts = rows.iter().any(|r| (r.2).0 > 1000);
    if !judge_bolts {
        eprintln!("effects check: the check's bolt shows in no reference frame of this battle; bolts not judged");
    }
    let failed: Vec<&str> = rows
        .iter()
        // Softening trims an effect only where it meets the scene: an effect
        // drawn with its depth reads shows at least nine tenths of what it
        // shows without them.
        .filter(|(_, (bolt, blast), (whole_bolt, whole_blast))| {
            let bolt_short = judge_bolts && (bolt * 10 < whole_bolt * 9 || bolt * 4 < bolts || *bolt == 0);
            bolt_short || blast * 10 < whole_blast * 9 || blast * 4 < blasts || *blast == 0
        })
        .map(|r| r.0.as_str())
        .collect();
    if failed.is_empty() {
        eprintln!("effects check: done, {} combinations", rows.len());
    } else {
        eprintln!("effects check: FAILED at {}", failed.join("; "));
    }
    Ok(true)
}

/// The pixels of two RGBA images of `size` that differ by more than a
/// faint step (summed over red, green and blue), in the left two fifths of
/// the window (the bolt's side) and the right two fifths (the blast's), so
/// that neither's glow is counted as the other.
fn changed_sides(a: &[u8], b: &[u8], size: [i32; 2]) -> (usize, usize) {
    let width = size[0].max(1) as usize;
    let mut sides = (0, 0);
    for (i, (p, q)) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).enumerate() {
        let step: i32 = (0..3).map(|c| (i32::from(p[c]) - i32::from(q[c])).abs()).sum();
        if step > 48 {
            let x = i % width;
            if x * 5 < width * 2 {
                sides.0 += 1;
            } else if x * 5 >= width * 3 {
                sides.1 += 1;
            }
        }
    }
    sides
}

/// The battle a parade walks: its units at the tick, what the frame's records are made from,
/// and the file the fixed eye is read from.
struct Field<'a> {
    graphics: &'a crate::graphics::Context,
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
                        super::draw_capture(field.graphics, scene, &view)?;
                        let lit = scene.pixels()?;
                        scene.light_plain(&mut view, 0.);
                        super::draw_capture(field.graphics, scene, &view)?;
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
