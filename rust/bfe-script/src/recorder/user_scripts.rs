//! A mission's setup replayed with the game's user scripts (`user_script_<n>.lvl`), for the
//! preparation of what a mod's user script changes in a battle (its skins).
//!
//! The patched 2005 `game_interface` runs each `user_script_<n>` when a mission's `ScriptInit`
//! reads `ingame.lvl`: after the mission's chunk defined its `ScriptPostLoad` and before the
//! mission reads its sides and its world. A user script may wrap `ReadDataFile`,
//! `SetHeroClass` and `ScriptPostLoad` there. [`replay_with_user_scripts`] replays that order
//! under a recording host, as [`super::record_manifest_with_config`] records a setup: the
//! mission's chunk, `ScriptPreInit`, `ScriptInit` (the user scripts run at its
//! `ReadDataFile("ingame.lvl")`), then `ScriptPostLoad`. The mission's own `ScriptPostLoad`
//! is a recorded no-op, so only what the user scripts add to it runs.
//!
//! Recorded: every call of the host functions in [`ReplayOptions::record`] and of
//! `ReadDataFile` and `SetHeroClass` as the host receives them, and, once a user script
//! has run, the mission's own calls of those two before any wrapper changed them (named
//! `mission:ReadDataFile` and `mission:SetHeroClass`).
//! A user script can also supply a Lua `ChangeSkin` helper. Its outer setup calls are
//! recorded in order as `mission:ChangeSkin`, alongside the properties the helper sets.
//!
//! The patch's `utility_functions2` names the map from the world the mission reads
//! (`__thisMapsCode__`, `__thisMapsMode__`), keeps an index of the classes the mission adds
//! (`uf_updateClassIndex`, `uf_isKnownClass`) and sets properties on a list of classes
//! (`uf_changeClassProperties`); the host does the same. `ScriptCB_IsFileExist`
//! answers from [`ReplayOptions::present_files`] and `IsCampaign` from
//! [`ReplayOptions::campaign`]; every other host function returns nothing.

use std::collections::BTreeSet;

use super::{
    recorder_chunk_limits, scan_archive, snapshot_value_bounded, Manifest, RecordedCall,
    RecorderLimits, RecorderOptions, MANIFEST_SCHEMA_VERSION,
};
use crate::archive::ScriptArchive;
use crate::error::ScriptError;
use crate::value::Value;
use crate::vm::{CallCtx, OutputSink, Vm};

/// One user script: the archive that holds it and its name there (`user_script_9`).
pub struct UserScript<'a> {
    /// The archive (`user_script_9.lvl`).
    pub archive: &'a ScriptArchive<'a>,
    /// The script's name in the archive.
    pub script: String,
}

/// What one replay answers and records.
#[derive(Debug, Clone, Default)]
pub struct ReplayOptions {
    /// Files `ScriptCB_IsFileExist` finds, relative to the game's `data/_lvl_pc`, in lower
    /// case with `/` (`side/skinchanger/501st.txt`).
    pub present_files: BTreeSet<String>,
    /// What `IsCampaign()` answers.
    pub campaign: bool,
    /// Host functions whose calls are recorded besides `ReadDataFile` and `SetHeroClass`.
    pub record: BTreeSet<String>,
}

const READ_DATA_FILE: &str = "ReadDataFile";
const SET_HERO_CLASS: &str = "SetHeroClass";
const CHANGE_SKIN: &str = "ChangeSkin";

struct ReplayHost<'a> {
    mission: &'a ScriptArchive<'a>,
    users: &'a [UserScript<'a>],
    options: &'a ReplayOptions,
    phase: String,
    users_ran: bool,
    loaded_scripts: Vec<String>,
    calls: Vec<RecordedCall>,
    limits: RecorderLimits,
    total_nodes: usize,
    total_string_bytes: usize,
    /// The classes the patch's `uf_classes` index would hold: each one added with
    /// `AddUnitClass`, `SetHeroClass` or `uf_updateClassIndex`.
    known_classes: BTreeSet<String>,
    /// A mission may call the skin helper after reading the sides but before adding
    /// the classes to its teams. Keep those packages local to this lookup.
    side_packages: BTreeSet<String>,
    in_skin: bool,
}

/// The host functions the scripts of `archives` call (see [`scan_archive`]), for
/// [`replay_with_user_scripts`]: scanned once, used for every replay.
pub fn replay_host_functions(archives: &[&ScriptArchive<'_>], recorder: &RecorderOptions) -> BTreeSet<String> {
    let limits = recorder_chunk_limits(&recorder.vm_limits);
    archives
        .iter()
        .flat_map(|archive| scan_archive(archive, limits).host_functions)
        .collect()
}

/// Replay `mission_script` of `mission` with `users` run at its `ReadDataFile("ingame.lvl")`,
/// and return what was recorded as a manifest (`phases` ends with `ScriptPostLoad` when it
/// ran; `loaded_scripts` names each user script that ran). `host_functions` are the names
/// [`replay_host_functions`] gives for the mission's and the users' archives.
pub fn replay_with_user_scripts(
    mission: &ScriptArchive<'_>,
    mission_script: &str,
    users: &[UserScript<'_>],
    host_functions: &BTreeSet<String>,
    options: &ReplayOptions,
    recorder: &RecorderOptions,
) -> Result<Manifest, ScriptError> {
    let entry = mission.get(mission_script).ok_or_else(|| {
        ScriptError::runtime(format!("script '{mission_script}' not found in archive"))
    })?;
    let canonical = entry.name.clone();
    let mut host = ReplayHost {
        mission,
        users,
        options,
        phase: "chunk".to_string(),
        users_ran: false,
        loaded_scripts: vec![canonical.clone()],
        calls: Vec::new(),
        limits: recorder.recorder_limits,
        total_nodes: 0,
        total_string_bytes: 0,
        known_classes: BTreeSet::new(),
        side_packages: BTreeSet::new(),
        in_skin: false,
    };

    let mut vm: Vm<ReplayHost<'_>> = Vm::with_limits(recorder.vm_limits)?;
    vm.set_output_sink(OutputSink::Discard);
    vm.open_stdlib()?;
    vm.register_fn("ScriptCB_DoFile", replay_dofile)?;
    vm.register_fn(READ_DATA_FILE, replay_read_data_file)?;
    vm.register_fn("ScriptCB_IsFileExist", replay_file_exists)?;
    vm.register_fn("IsCampaign", replay_is_campaign)?;
    vm.register_fn("uf_changeClassProperties", replay_change_class_properties)?;
    vm.register_fn("uf_updateClassIndex", replay_update_class_index)?;
    vm.register_fn("uf_isKnownClass", replay_is_known_class)?;
    for name in host_functions {
        if !vm.get_global(name)?.is_nil() {
            continue;
        }
        let sid = vm.intern_str(name)?;
        let fid = vm.create_native_fn_with_upval_slice(replay_host_call, &[Value::String(sid)])?;
        vm.with_temp_roots(&[Value::NativeFn(fid)], |vm| vm.set_global(name, Value::NativeFn(fid)))?;
    }

    let mut phases = vec!["chunk".to_string()];
    let mut out = Vec::new();
    let chunk = vm.load_chunk_bytes(entry.body)?;
    vm.call_into(&mut host, Value::Closure(chunk), &[], &mut out)?;

    if vm.get_global("ScriptPreInit")?.is_function() {
        run_phase(&mut vm, &mut host, &mut phases, "ScriptPreInit")?;
    }
    // The mission's own ScriptPostLoad: a recorded no-op, for a user script to wrap.
    if vm.get_global("ScriptPostLoad")?.is_function() {
        let sid = vm.intern_str("mission:ScriptPostLoad")?;
        let fid = vm.create_native_fn_with_upval_slice(replay_recorded_noop, &[Value::String(sid)])?;
        vm.with_temp_roots(&[Value::NativeFn(fid)], |vm| vm.set_global("ScriptPostLoad", Value::NativeFn(fid)))?;
    }
    if vm.get_global("ScriptInit")?.is_function() {
        run_phase(&mut vm, &mut host, &mut phases, "ScriptInit")?;
    }
    if host.users_ran && vm.get_global("ScriptPostLoad")?.is_function() {
        run_phase(&mut vm, &mut host, &mut phases, "ScriptPostLoad")?;
    }

    Ok(Manifest {
        schema: MANIFEST_SCHEMA_VERSION,
        profile: "pc-user-scripts".to_string(),
        script: canonical,
        loaded_scripts: host.loaded_scripts,
        phases,
        unresolved_queries: Vec::new(),
        extension_features: Vec::new(),
        probed_globals: Vec::new(),
        skipped_scripts: Vec::new(),
        calls: host.calls,
    })
}

fn run_phase<'a>(
    vm: &mut Vm<ReplayHost<'a>>,
    host: &mut ReplayHost<'a>,
    phases: &mut Vec<String>,
    phase: &str,
) -> Result<(), ScriptError> {
    host.phase = phase.to_string();
    phases.push(phase.to_string());
    let func = vm.get_global(phase)?;
    let mut out = Vec::new();
    vm.call_into(host, func, &[], &mut out)
}

fn push_call(ctx: &mut CallCtx<'_, ReplayHost<'_>>, name: String) -> Result<(), ScriptError> {
    if ctx.host().calls.len() >= ctx.host().limits.max_calls {
        return Err(ScriptError::ResourceLimit("recorder call limit exceeded"));
    }
    let mut args = Vec::with_capacity(ctx.arg_count());
    for i in 0..ctx.arg_count() {
        let arg = ctx.arg(i);
        let (vm, host) = ctx.split();
        let limits = host.limits;
        args.push(snapshot_value_bounded(vm, arg, limits, &mut host.total_nodes, &mut host.total_string_bytes)?);
    }
    let phase = ctx.host().phase.clone();
    ctx.host_mut().calls.push(RecordedCall { phase, name, args });
    Ok(())
}

fn upvalue_name(ctx: &CallCtx<'_, ReplayHost<'_>>) -> String {
    match ctx.upvalue(0) {
        Value::String(sid) => ctx.vm().string_latin1_unchecked(sid),
        _ => "<unknown>".to_string(),
    }
}

fn string_arg(ctx: &CallCtx<'_, ReplayHost<'_>>, idx: usize) -> Option<String> {
    match ctx.arg(idx) {
        Value::String(sid) => ctx.vm().string_latin1(sid),
        _ => None,
    }
}

fn replay_host_call(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let name = upvalue_name(ctx);
    if name == "AddUnitClass" || name == SET_HERO_CLASS {
        if let Some(class) = string_arg(ctx, 1) {
            ctx.host_mut().known_classes.insert(class);
        }
    }
    if name == SET_HERO_CLASS || ctx.host().options.record.contains(&name) {
        push_call(ctx, name)?;
    }
    Ok(())
}

/// The patch's `uf_changeClassProperties(classes, {{name =, value =}, ...})`: each property set
/// on each class (the patch skips a class the game has not loaded; such a class is in no
/// battle, so a reader of the record skips it the same way). Recorded as the
/// `SetClassProperty` calls it makes.
fn replay_change_class_properties(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let (Value::Table(classes), Value::Table(properties)) = (ctx.arg(0), ctx.arg(1)) else {
        return Ok(());
    };
    let mut sets = Vec::new();
    // Each set is a recorded call: no more are gathered than the record has room for.
    let room = ctx.host().limits.max_calls.saturating_sub(ctx.host().calls.len());
    {
        let vm = ctx.vm_mut();
        let class_count = vm.table_getn(classes)?;
        let property_count = vm.table_getn(properties)?;
        let mut pairs = Vec::new();
        for p in 1..=property_count {
            if let Value::Table(property) = vm.table_raw_get_int(properties, p)? {
                if pairs.len() >= room {
                    return Err(ScriptError::ResourceLimit("recorder call limit exceeded"));
                }
                pairs.push((vm.table_get_str(property, "name")?, vm.table_get_str(property, "value")?));
            }
        }
        if !pairs.is_empty() {
            for c in 1..=class_count {
                let class = vm.table_raw_get_int(classes, c)?;
                for (name, value) in &pairs {
                    if sets.len() >= room {
                        return Err(ScriptError::ResourceLimit("recorder call limit exceeded"));
                    }
                    sets.push([class, *name, *value]);
                }
            }
        }
    }
    for args in sets {
        if ctx.host().calls.len() >= ctx.host().limits.max_calls {
            return Err(ScriptError::ResourceLimit("recorder call limit exceeded"));
        }
        let mut recorded = Vec::with_capacity(3);
        for arg in args {
            let (vm, host) = ctx.split();
            let limits = host.limits;
            recorded.push(snapshot_value_bounded(vm, arg, limits, &mut host.total_nodes, &mut host.total_string_bytes)?);
        }
        let phase = ctx.host().phase.clone();
        ctx.host_mut().calls.push(RecordedCall { phase, name: "SetClassProperty".to_string(), args: recorded });
    }
    Ok(())
}

/// The patch's `uf_updateClassIndex(class)`: the class joins the index.
fn replay_update_class_index(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    if ctx.host().options.record.contains("uf_updateClassIndex") {
        push_call(ctx, "uf_updateClassIndex".to_string())?;
    }
    if let Some(class) = string_arg(ctx, 0) {
        ctx.host_mut().known_classes.insert(class);
    }
    Ok(())
}

/// The patch's `uf_isKnownClass(class)`: whether the index holds the class.
fn replay_is_known_class(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    if ctx.host().options.record.contains("uf_isKnownClass") {
        push_call(ctx, "uf_isKnownClass".to_string())?;
    }
    let known = string_arg(ctx, 0).is_some_and(|class| {
        let host = ctx.host();
        host.known_classes.contains(&class)
            || (host.in_skin && host.side_packages.contains(&class.to_ascii_lowercase()))
    });
    ctx.push_return(Value::Bool(known))
}

fn replay_recorded_noop(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let name = upvalue_name(ctx);
    push_call(ctx, name)
}

fn replay_is_campaign(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    if ctx.host().options.record.contains("IsCampaign") {
        push_call(ctx, "IsCampaign".to_string())?;
    }
    let campaign = ctx.host().options.campaign;
    ctx.push_return(Value::Bool(campaign))
}

/// The game's answer: 1 when the file is there, 0 when not.
fn replay_file_exists(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    if ctx.host().options.record.contains("ScriptCB_IsFileExist") {
        push_call(ctx, "ScriptCB_IsFileExist".to_string())?;
    }
    let path = string_arg(ctx, 0).map(|p| normalize_game_path(&p)).unwrap_or_default();
    let found = ctx.host().options.present_files.contains(&path);
    ctx.push_return(Value::Number(if found { 1.0 } else { 0.0 }))
}

/// A path as the game's scripts name a file, relative to `data/_lvl_pc`, in lower case with `/`.
pub fn normalize_game_path(path: &str) -> String {
    path.trim().replace('\\', "/").trim_start_matches('/').to_ascii_lowercase()
}

fn replay_dofile(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let name = string_arg(ctx, 0).ok_or_else(|| ScriptError::runtime("ScriptCB_DoFile: expected a script name"))?;
    let host = ctx.host();
    let found = host.mission.get(&name).or_else(|| host.users.iter().find_map(|user| user.archive.get(&name)));
    // As the game runs them: once each, nothing for one nobody holds, and an error ends only that script.
    let Some((canonical, body)) = found.map(|script| (script.name.clone(), script.body)) else { return Ok(()) };
    let ran = host.loaded_scripts.contains(&canonical);
    ctx.host_mut().loaded_scripts.push(canonical);
    if !ran {
        let chunk = ctx.vm_mut().load_chunk_bytes(body)?;
        ctx.pcall_into(Value::Closure(chunk), &[], &mut Vec::new())?.ok();
    }
    Ok(())
}

fn replay_read_data_file(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    push_call(ctx, READ_DATA_FILE.to_string())?;
    let first = string_arg(ctx, 0);
    if let Some(path) = first.as_deref() {
        let (path, package) = path.split_once(';').unwrap_or((path, ""));
        let path = normalize_game_path(path);
        let side = path.strip_prefix("dc:").unwrap_or(&path);
        if side.strip_prefix("side/").is_some_and(|file| file.ends_with(".lvl") && !file.contains('/')) {
            if !package.is_empty() {
                ctx.host_mut().side_packages.insert(package.to_ascii_lowercase());
            }
            for i in 1..ctx.arg_count() {
                if let Some(name) = string_arg(ctx, i) {
                    ctx.host_mut().side_packages.insert(name.to_ascii_lowercase());
                }
            }
        }
    }
    if let (Some(path), Some(mode)) = (first.as_deref(), string_arg(ctx, 1)) {
        if let Some(code) = world_code(path) {
            let code = Value::String(ctx.vm_mut().intern_str(&code)?);
            ctx.vm_mut().set_global("__thisMapsCode__", code)?;
            let mode = Value::String(ctx.vm_mut().intern_str(&mode.to_ascii_lowercase())?);
            ctx.vm_mut().set_global("__thisMapsMode__", mode)?;
        }
    }
    if !ctx.host().users_ran && first.is_some_and(|p| p.eq_ignore_ascii_case("ingame.lvl")) {
        ctx.host_mut().users_ran = true;
        run_user_scripts(ctx)?;
    }
    Ok(())
}

/// The map code the patch's `utility_functions2` takes from a world read: the three letters
/// before the first `\` when they match the three after it (`cor\cor1.lvl`, `dc:cor\cor1.lvl`).
fn world_code(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let slash = bytes.iter().position(|&b| b == b'\\')?;
    if slash < 3 || slash + 4 > bytes.len() {
        return None;
    }
    let before = path.get(slash - 3..slash)?.to_ascii_lowercase();
    let after = path.get(slash + 1..slash + 4)?.to_ascii_lowercase();
    (before == after).then_some(after)
}

fn run_user_scripts(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let mission_skin = ctx.vm_mut().get_global(CHANGE_SKIN)?;
    let users: Vec<(String, &[u8])> = {
        let host = ctx.host();
        host.users
            .iter()
            .filter_map(|user| user.archive.get(&user.script).map(|s| (s.name.clone(), s.body)))
            .collect()
    };
    for (name, body) in users {
        ctx.host_mut().loaded_scripts.push(name);
        let chunk = ctx.vm_mut().load_chunk_bytes(body)?;
        let mut out = Vec::new();
        ctx.call_into(Value::Closure(chunk), &[], &mut out)?;
    }
    // The mission's own calls, before a user script's wrapper changes them.
    for name in [READ_DATA_FILE, SET_HERO_CLASS, CHANGE_SKIN] {
        let inner = ctx.vm_mut().get_global(name)?;
        // Only intercept a helper supplied by a user script. A native placeholder
        // or a mission's own unchanged Lua function is not a mod skin request.
        if name == CHANGE_SKIN && (!matches!(inner, Value::Closure(_)) || inner.rawequal(mission_skin)) {
            continue;
        }
        if !inner.is_function() {
            continue;
        }
        let label = Value::String(ctx.vm_mut().intern_str(&format!("mission:{name}"))?);
        let vm = ctx.vm_mut();
        let fid = vm.with_temp_roots(&[inner, label], |vm| {
            vm.create_native_fn_with_upval_slice(replay_mission_call, &[label, inner])
        })?;
        vm.with_temp_roots(&[Value::NativeFn(fid)], |vm| vm.set_global(name, Value::NativeFn(fid)))?;
    }
    Ok(())
}

fn replay_mission_call(ctx: &mut CallCtx<'_, ReplayHost<'_>>) -> Result<(), ScriptError> {
    let name = upvalue_name(ctx);
    // Nested calls implement a single request. A script's later choices in
    // ScriptPostLoad may override it, but are not requests from the mission.
    let skin = name == "mission:ChangeSkin";
    let outer = skin && !ctx.host().in_skin && ctx.host().phase == "ScriptInit";
    if !skin || outer {
        push_call(ctx, name)?;
    }
    let inner = ctx.upvalue(1);
    let args = ctx.args().to_vec();
    let mut out = Vec::new();
    if outer {
        ctx.host_mut().in_skin = true;
    }
    let result = ctx.call_into(inner, &args, &mut out);
    if outer {
        ctx.host_mut().in_skin = false;
    }
    result?;
    for value in out {
        ctx.push_return(value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table of classes and one of properties that would set more than the record holds is
    /// refused at the bound, before the sets are gathered; within it, each set is recorded.
    #[test]
    fn class_property_changes_stop_at_the_call_limit() {
        let data = *b"ucfb\0\0\0\0";
        let mission = ScriptArchive::parse(&data).unwrap();
        let options = ReplayOptions::default();
        let host = |max_calls| ReplayHost {
            mission: &mission,
            users: &[],
            options: &options,
            phase: String::new(),
            users_ran: false,
            loaded_scripts: Vec::new(),
            calls: Vec::new(),
            limits: RecorderLimits { max_calls, ..RecorderLimits::default() },
            total_nodes: 0,
            total_string_bytes: 0,
            known_classes: BTreeSet::new(),
            side_packages: BTreeSet::new(),
            in_skin: false,
        };
        let mut vm: Vm<ReplayHost<'_>> = Vm::with_limits(crate::VmLimits::default()).unwrap();
        let change = vm.register_fn("uf_changeClassProperties", replay_change_class_properties).unwrap();
        // Each table is held by a global (or the table it is put in) as soon as it is made, so
        // the collector keeps it while the rest are made.
        let mut tables = |count: u16, name: &str| {
            let classes = vm.create_table().unwrap();
            vm.set_global(&format!("{name}_classes"), Value::Table(classes)).unwrap();
            let properties = vm.create_table().unwrap();
            vm.set_global(&format!("{name}_properties"), Value::Table(properties)).unwrap();
            for n in 1..=count {
                let class = Value::String(vm.intern_str(&format!("class_{n}")).unwrap());
                vm.table_raw_set(classes, Value::Number(f32::from(n)), class).unwrap();
                let property = vm.create_table().unwrap();
                vm.table_raw_set(properties, Value::Number(f32::from(n)), Value::Table(property)).unwrap();
                for (key, text) in [("name", "CollisionRootScale"), ("value", "1.1")] {
                    let key = Value::String(vm.intern_str(key).unwrap());
                    vm.table_set_str(property, "pending", key).unwrap();
                    let text = Value::String(vm.intern_str(text).unwrap());
                    vm.table_raw_set(property, key, text).unwrap();
                }
                vm.table_set_str(property, "pending", Value::Nil).unwrap();
            }
            [Value::Table(classes), Value::Table(properties)]
        };
        let (huge, few) = (tables(2000, "huge"), tables(10, "few"));
        let mut small = host(64);
        let refused = vm.call(&mut small, Value::NativeFn(change), &huge);
        assert!(matches!(refused, Err(ScriptError::ResourceLimit(_))), "{refused:?}");
        assert!(small.calls.is_empty());
        let mut roomy = host(1000);
        vm.call(&mut roomy, Value::NativeFn(change), &few).unwrap();
        assert_eq!(roomy.calls.len(), 100);
        assert!(roomy.calls.iter().all(|call| call.name == "SetClassProperty"));
    }

    #[test]
    fn world_code_is_the_folder_that_names_the_world() {
        assert_eq!(world_code("cor\\cor1.lvl").as_deref(), Some("cor"));
        assert_eq!(world_code("dc:ABC\\abc2.lvl").as_deref(), Some("abc"));
        assert_eq!(world_code("SIDE\\rep.lvl"), None);
        assert_eq!(world_code("ab\\ab1.lvl"), None);
        assert_eq!(world_code("sound\\cor.lvl;cor1cw"), None);
    }
}
