//! `bfeserver mods ...`: the server's mods in its `modsDir`, added from an archive, an
//! installer package or a folder, prepared, switched on and off and listed with the same code
//! as the desktop's mod manager (`bfe_desktop::mods::ModContext`; docs/MODS.md "For server
//! operators"). Nothing a mod ships is ever run.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bfe_content::mods::{ModPlay, ModRecord};
use bfe_desktop::mods::archive_io::CANCELLED_MSG;
use bfe_desktop::mods::{size_text, CancelToken, InstalledMod, ModContext, ModInstallPhase, ModInstallProgress};
use bfe_family::GameFamily;

use crate::config::ServerConfig;

pub const USAGE: &str = "\
Usage: bfeserver [--dir DIR] mods COMMAND

Commands:
  list                     the mods in modsDir: on or off, prepared, and the game's missions
                           each one plays as the game does (stock players join those)
  add FILE... [--game DIR] [--off]
                           install each archive (.zip, .7z, .rar), installer package or folder,
                           prepare it for this server's game data and turn it on (--off: leave
                           it off). A file the featured list names installs as that mod.
  prepare ID [--game DIR]  prepare an installed mod again (after the tools change)
  check ID                 measure again which of the game's missions it plays as the game does
  enable ID | disable ID   turn a mod on (last in the load order) or off
  remove ID                remove a mod and everything prepared for it

Options:
  --game DIR   the folder holding the game's GameData, which preparation reads
               (default: $BFE_GAME_DIR)

Ctrl+C stops an add or a preparation. What is prepared so far is kept: prepare ID goes on.
Changes take effect from the server's next battle.
";

/// A parsed `mods` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModsCommand {
    List,
    Add { paths: Vec<PathBuf>, enable: bool },
    Prepare(String),
    Check(String),
    Enable(String),
    Disable(String),
    Remove(String),
    Help,
}

impl ModsCommand {
    /// Whether it takes long and stops when asked to.
    pub fn can_stop(&self) -> bool {
        matches!(self, Self::Add { .. } | Self::Prepare(_))
    }
}

/// The `mods` arguments: the command and the game folder preparation reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModsArgs {
    pub command: ModsCommand,
    pub game: Option<PathBuf>,
}

/// Reads the arguments after `mods`.
pub fn parse(args: &[String]) -> Result<ModsArgs, String> {
    let mut game = None;
    let mut off = false;
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--game" => game = Some(PathBuf::from(it.next().filter(|v| !v.starts_with("--")).ok_or("missing value for --game")?)),
            "--off" => off = true,
            "-h" | "--help" => return Ok(ModsArgs { command: ModsCommand::Help, game }),
            other if other.starts_with("--game=") => {
                let value = &other["--game=".len()..];
                if value.is_empty() {
                    return Err("missing value for --game".to_string());
                }
                game = Some(PathBuf::from(value));
            }
            other if other.starts_with("--") => return Err(format!("unknown argument: {other}")),
            other => words.push(other.to_string()),
        }
    }
    let one = |words: &[String]| -> Result<String, String> {
        match words {
            [id] => Ok(id.clone()),
            _ => Err("name one mod by its id (bfeserver mods list shows them)".to_string()),
        }
    };
    let (verb, rest) = words.split_first().ok_or("missing mods command")?;
    let command = match verb.as_str() {
        "list" if rest.is_empty() => ModsCommand::List,
        "add" if !rest.is_empty() => ModsCommand::Add { paths: rest.iter().map(PathBuf::from).collect(), enable: !off },
        "add" => return Err("name the archive, installer package or folder to add".to_string()),
        "prepare" => ModsCommand::Prepare(one(rest)?),
        "check" => ModsCommand::Check(one(rest)?),
        "enable" => ModsCommand::Enable(one(rest)?),
        "disable" => ModsCommand::Disable(one(rest)?),
        "remove" => ModsCommand::Remove(one(rest)?),
        other => return Err(format!("unknown mods command: {other}")),
    };
    if off && !matches!(command, ModsCommand::Add { .. }) {
        return Err("--off goes with add".to_string());
    }
    Ok(ModsArgs { command, game })
}

/// The library root a server's `data` names: the folder whose `swbf2/.content` holds the 2005
/// game (and which is the 2004 game's root), or a standalone 2005 folder itself.
pub fn library_root(data: &str) -> PathBuf {
    use crate::config::{resolve_content_root, resolve_content_root_for};
    if let Ok(found) = resolve_content_root(data) {
        return found.root;
    }
    match resolve_content_root_for(data, GameFamily::Swbf2) {
        Ok(found) if found.root != Path::new(data) && found.root.ends_with(Path::new("swbf2").join(".content")) => {
            found.root.parent().and_then(Path::parent).map_or(found.root.clone(), Path::to_path_buf)
        }
        Ok(found) => found.root,
        Err(_) => PathBuf::from(data),
    }
}

/// Prefer `$BFE_TOOLS_ROOT`, then the desktop bundle or standalone server, then a checkout.
fn toolchain() -> Option<bfe_desktop::prepare::ToolchainOptions> {
    let override_dir = std::env::var_os("BFE_TOOLS_ROOT").map(PathBuf::from);
    let exe = std::env::current_exe().ok();
    find_toolchain(override_dir.as_deref(), exe.as_deref().and_then(Path::parent))
}

fn find_toolchain(override_dir: Option<&Path>, exe_dir: Option<&Path>) -> Option<bfe_desktop::prepare::ToolchainOptions> {
    let platform = if cfg!(target_os = "macos") { "darwin" } else if cfg!(windows) { "win32" } else { "linux" };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let options = |packaged: bool, dir: &Path| bfe_desktop::prepare::ToolchainOptions {
        packaged,
        resources_path: packaged.then(|| dir.to_path_buf()),
        project_root: dir.to_path_buf(),
        platform: platform.to_string(),
        arch: arch.to_string(),
    };
    // The desktop's resources folder (a link on macOS) is always next to the executable.
    let resources = exe_dir.map(|dir| dir.join("resources"));
    let roots = override_dir.into_iter().flat_map(|dir| dir.ancestors().take(6))
        .chain(resources.as_deref())
        .chain(exe_dir.into_iter().flat_map(|dir| dir.ancestors().take(6)));
    for dir in roots {
        if !dir.join("tools/prepare.py").is_file() {
            continue;
        }
        if dir.join("toolchain/python").is_dir() {
            return Some(options(true, dir));
        }
        let checkout = options(false, dir);
        if bfe_desktop::prepare::toolchain_paths(&checkout).toolchain.is_dir() {
            return Some(checkout);
        }
    }
    None
}

/// The mod manager of a server: its `modsDir`, its library and, for preparation, the tools,
/// the game folder and this program as the 2005 mission recorder.
pub fn context(config: &ServerConfig, game: Option<&Path>) -> ModContext {
    let library = library_root(&config.data);
    let mut ctx = ModContext::new(Path::new(&config.data), &library);
    ctx.standalone_swbf2 = bfe_content::layout::is_swbf2_marked_dir(&library);
    ctx.mods_dir = config.mods_path();
    ctx.timings_file = None;
    ctx.enhanced_sound = false;
    ctx.toolchain = toolchain();
    let game = game.map(Path::to_path_buf).or_else(|| std::env::var_os("BFE_GAME_DIR").map(PathBuf::from));
    if let Some(game) = game {
        for family in GameFamily::ALL {
            ctx.game_dirs.insert(family, game.clone());
        }
    }
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    if !env.get("BFE_SCRIPT_TOOL").is_some_and(|tool| !tool.trim().is_empty()) {
        if let Some(exe) = std::env::current_exe().ok().and_then(|p| p.to_str().map(String::from)) {
            env.insert("BFE_SCRIPT_TOOL".into(), exe);
            env.insert("BFE_SCRIPT_TOOL_ARG".into(), "--mission-recorder".into());
        }
    }
    ctx.tool_env = env;
    ctx.play_check = Some(bfe_content_native::mod_play::play_check);
    ctx
}

/// Prints a progress line when the step changes, at most every two seconds otherwise.
struct Progress<'a> {
    out: &'a mut dyn Write,
    label: String,
    shown: Option<Instant>,
}

impl Progress<'_> {
    fn report(&mut self, progress: &ModInstallProgress) {
        let changed = progress.phase_label != self.label;
        let finished = progress.phase == ModInstallPhase::Finishing && progress.fraction == 1.0;
        if !changed && !finished && self.shown.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
            return;
        }
        self.label.clone_from(&progress.phase_label);
        self.shown = Some(Instant::now());
        if progress.phase == ModInstallPhase::Finishing && progress.detail.is_empty() && progress.fraction == 0.0 {
            let _ = writeln!(self.out, "  {}", progress.phase_label);
            return;
        }
        let percent = (progress.fraction.clamp(0.0, 1.0) * 100.0).round();
        let left = progress.eta_seconds.filter(|s| s.is_finite() && *s >= 1.0).map(|s| format!(", about {} left", minutes(s))).unwrap_or_default();
        let detail = if progress.detail.is_empty() || matches!(progress.phase, ModInstallPhase::Extracting) { String::new() } else { format!(": {}", progress.detail) };
        let _ = writeln!(self.out, "  {} {percent:.0}%{left}{detail}", progress.phase_label);
    }
}

fn minutes(seconds: f64) -> String {
    if seconds < 90.0 { format!("{seconds:.0} s") } else { format!("{:.0} min", seconds / 60.0) }
}

/// Runs a `mods` command for the server whose state folder is `state_dir`.
/// `cancel` stops an add or a preparation; its finished work is kept.
pub fn run(state_dir: &Path, args: ModsArgs, cancel: &CancelToken, out: &mut dyn Write) -> Result<(), String> {
    if args.command == ModsCommand::Help {
        let _ = write!(out, "{USAGE}");
        return Ok(());
    }
    let config = ServerConfig::load_for_data(state_dir, std::env::var("BFE_DATA_DIR").ok())?;
    let ctx = context(&config, args.game.as_deref());
    let w = |out: &mut dyn Write, text: String| {
        let _ = writeln!(out, "{text}");
    };
    // A removal that was stopped, or found a file in use, is finished by the next command.
    if let Err(error) = ctx.interrupted_removals().and_then(|old| old.map_or(Ok(()), |old| old.finish())) {
        w(out, error);
    }
    match args.command {
        ModsCommand::Help => {}
        ModsCommand::List => {
            let installed = ctx.list_installed()?;
            if installed.is_empty() {
                w(out, format!("No mods in {}.", ctx.mods_dir.display()));
            }
            for item in &installed {
                w(out, describe(&ctx, item));
            }
        }
        ModsCommand::Add { paths, enable } => {
            // The featured list's mods added so far: a sibling part of one is added with it.
            let mut listed: Vec<String> = Vec::new();
            // The mods added that are not prepared yet (a package with parts still to add).
            let mut waiting: Vec<(String, String)> = Vec::new();
            for path in &paths {
                w(out, format!("Adding {}", path.display()));
                let Some(item) = add(&ctx, path, &mut listed, cancel, out)? else {
                    w(out, "  added already, with the other parts of its mod".to_string());
                    continue;
                };
                // The install stands; a mod that could not be prepared is not played.
                if let Some(problem) = item.record.problems.iter().find(|p| p.starts_with("Preparation: ")) {
                    w(out, describe(&ctx, &item));
                    return Err(format!(
                        "{} is installed but not prepared ({problem}), so it is not turned on. Once that is fixed: bfeserver mods prepare {}",
                        item.record.name, item.record.id
                    ));
                }
                // Only a prepared mod is turned on: a server never plays one that is not.
                let ready = (item.prepared_ready || !item.needs_prepare()) && !item.record.prepared_stale;
                if enable && ready && !item.enabled {
                    ctx.set_enabled(&item.record.id, true)?;
                }
                waiting.retain(|(id, _)| *id != item.record.id);
                if !ready {
                    waiting.push((item.record.id.clone(), item.record.name.clone()));
                }
                w(out, describe(&ctx, &find(&ctx, &item.record.id)?));
            }
            if let Some((id, name)) = waiting.first() {
                if let Some(problem) = find(&ctx, id)?.release_conflict() {
                    return Err(format!("{name} needs matching parts. {problem}"));
                }
                return Err(format!(
                    "{name} is installed but not prepared yet, so it is not turned on: add the rest of its parts, or bfeserver mods prepare {id}"
                ));
            }
        }
        ModsCommand::Prepare(id) => {
            let item = find(&ctx, &id)?;
            if let Some(needs) = ctx.prepare_needs(&item.record) {
                w(out, format!("  Preparing needs: {}", needs.text()));
            }
            let mut progress = Progress { out: &mut *out, label: String::new(), shown: None };
            let item = ctx.prepare_mod(&id, cancel, |p| progress.report(p)).map_err(|err| stopped(err, &id))?;
            w(out, describe(&ctx, &item));
        }
        ModsCommand::Check(id) => {
            let item = find(&ctx, &id)?;
            if let Some(problem) = item.release_conflict() {
                return Err(problem.to_owned());
            }
            if item.record.prepared_stale {
                return Err(format!("{} was updated and is not prepared yet: bfeserver mods prepare {id}", item.record.name));
            }
            let mut progress = Progress { out: &mut *out, label: String::new(), shown: None };
            let play = bfe_content_native::mod_play::measure_mod(&ctx.mods_dir, &ctx.content_root, &item.record, &mut |done, total| {
                progress.report(&ModInstallProgress::online_check(&id, done, total));
            })?
                .ok_or_else(|| format!("{} replaces none of the game's Battlefront II files: its own maps need it.", item.record.name))?;
            for (mission, measured) in &play.missions {
                if measured.same() {
                    w(out, format!("  {mission}  plays as the game does"));
                } else {
                    let files: Vec<&str> = measured.differs.iter().map(String::as_str).take(6).collect();
                    let more = measured.differs.len().saturating_sub(files.len());
                    let more = if more > 0 { format!(" and {more} more") } else { String::new() };
                    w(out, format!("  {mission}  plays differently: {}{more}", files.join(", ")));
                }
            }
            w(out, describe(&ctx, &find(&ctx, &id)?));
        }
        ModsCommand::Enable(id) => {
            let item = find(&ctx, &id)?;
            if let Some(problem) = item.release_conflict() {
                return Err(problem.to_owned());
            }
            if !item.prepared_ready && item.needs_prepare() {
                return Err(format!("{} is not prepared: bfeserver mods prepare {id}", item.record.name));
            }
            ctx.set_enabled(&id, true)?;
            w(out, describe(&ctx, &find(&ctx, &id)?));
        }
        ModsCommand::Disable(id) => {
            find(&ctx, &id)?;
            ctx.set_enabled(&id, false)?;
            w(out, describe(&ctx, &find(&ctx, &id)?));
        }
        ModsCommand::Remove(id) => {
            let item = find(&ctx, &id)?;
            ctx.remove_mod(&id)?;
            w(out, format!("Removed {} ({id}).", item.record.name));
        }
    }
    Ok(())
}

fn find(ctx: &ModContext, id: &str) -> Result<InstalledMod, String> {
    ctx.list_installed()?
        .into_iter()
        .find(|item| item.record.id == id)
        .ok_or_else(|| format!("No mod {id} in {} (bfeserver mods list shows them).", ctx.mods_dir.display()))
}

/// Installs one source: as the featured list's mod when the list names its file, else as
/// the mod its files say it is; preparation follows when the tools and the game are there.
/// None for a file of a featured mod already added in this run (`listed`): adding one part of
/// a mod published as several adds the parts beside it too.
fn add(
    ctx: &ModContext, path: &Path, listed: &mut Vec<String>, cancel: &CancelToken, out: &mut dyn Write,
) -> Result<Option<InstalledMod>, String> {
    if !path.exists() {
        return Err(format!("{} does not exist.", path.display()));
    }
    let named = ctx.match_download(path).filter(|m| m.by_name);
    let entry = named.and_then(|m| ctx.load_cached_catalogue().mods.into_iter().find(|e| e.id == m.entry_id));
    if entry.as_ref().is_some_and(|entry| listed.contains(&entry.id)) {
        return Ok(None);
    }
    let mut progress = Progress { out, label: String::new(), shown: None };
    if let Some(entry) = &entry {
        let _ = writeln!(progress.out, "  {} by {} (from the featured list)", entry.name, entry.authors.join(", "));
        listed.push(entry.id.clone());
    }
    let looked = ctx.inspect_for_install(entry.as_ref(), path, cancel);
    if let Some(needs) = looked.ok().and_then(|seen| ctx.install_needs(&seen)) {
        let _ = writeln!(progress.out, "  Needs: {}", needs.text());
    }
    let mut preparing: Option<String> = None;
    let report = |p: &ModInstallProgress| {
        if p.phase == ModInstallPhase::Preparing {
            preparing.clone_from(&p.mod_id);
        }
        progress.report(p);
    };
    let result = match &entry {
        Some(entry) => ctx.install_catalogue_file(entry, path, cancel, report),
        None => ctx.install_from_path(path, None, cancel, report),
    };
    result.map(Some).map_err(|err| match preparing {
        Some(id) if err == CANCELLED_MSG => {
            let message = stopped(err, &id);
            if find(ctx, &id).is_ok_and(|m| !m.enabled) {
                format!("{message}. To turn it on: bfeserver mods enable {id}")
            } else {
                message
            }
        }
        _ => err,
    })
}

/// Says how to go on with a preparation the player stopped.
fn stopped(err: String, id: &str) -> String {
    if err != CANCELLED_MSG {
        return err;
    }
    format!("Stopped. What is prepared so far is kept. To continue: bfeserver mods prepare {id}")
}

/// One mod as `list` shows it.
pub fn describe(ctx: &ModContext, item: &InstalledMod) -> String {
    let record = &item.record;
    let state = match (item.enabled, item.order) {
        (true, Some(n)) => format!("on ({})", n + 1),
        (true, None) => "on".to_string(),
        _ => "off".to_string(),
    };
    let prepared = if item.release_conflict().is_some() {
        "needs matching parts"
    } else if record.prepared_stale {
        "updated, needs preparing"
    } else if item.prepared_ready && record.soldiers_outdated(&ctx.mods_dir) {
        "prepared, prepare it again for fixes to its soldiers"
    } else if item.prepared_ready {
        "prepared"
    } else if item.needs_prepare() {
        "needs preparing"
    } else {
        "nothing to prepare"
    };
    let mut lines = vec![format!("{}  {}  [{state}, {prepared}]", record.id, record.credit())];
    let size = if record.archive_bytes > 0.0 { size_text(record.archive_bytes) } else { "folder".to_string() };
    let hash = record.declared_hash().map_or("none yet".to_string(), |h| h.chars().take(16).collect());
    lines.push(format!("    {}, {size}, declared hash {hash}", record.game.title()));
    if !record.missions.is_empty() {
        lines.push(format!("    adds {} missions", record.missions.len()));
    }
    if !record.replaces.is_empty() && item.release_conflict().is_none() {
        lines.push(format!("    replaces {} of the game's files; {}", record.replaces.len(), online_line(ctx, record)));
    }
    for problem in installation_notes(&record.problems) {
        lines.push(format!("    note: {problem}"));
    }
    lines.join("\n")
}

fn installation_notes(problems: &[String]) -> impl Iterator<Item = &String> {
    use bfe_desktop::mods::MAP_LEFT_OUT;
    let maps = problems.iter().filter(|p| p.starts_with(MAP_LEFT_OUT));
    maps.chain(problems.iter().filter(|p| !p.starts_with(MAP_LEFT_OUT)).take(4))
}

fn online_line(ctx: &ModContext, record: &ModRecord) -> String {
    if record.prepared_stale {
        return format!("online: not hosted until prepared again (bfeserver mods prepare {})", record.id);
    }
    match record.read_play(&ctx.mods_dir) {
        Some(ModPlay { missions, .. }) if !missions.is_empty() => {
            let same = missions.values().filter(|m| m.same()).count();
            format!("online: plays {same} of the game's {} missions as the game does (stock players join those)", missions.len())
        }
        _ if record.game == GameFamily::Swbf2 && item_prepared(ctx, record) => "online: not measured (bfeserver mods check)".to_string(),
        _ => "online: needed by every player".to_string(),
    }
}

fn item_prepared(ctx: &ModContext, record: &ModRecord) -> bool {
    record.active_prepared_dir(&ctx.mods_dir).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<ModsArgs, String> {
        parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn every_lost_map_precedes_optional_installation_notes() {
        let mut problems = vec![String::from("missing sound"); 6];
        problems.extend((1..=5).map(|id| format!("Map left out: map{id}")));
        let notes = installation_notes(&problems).collect::<Vec<_>>();
        assert_eq!(notes.len(), 9);
        assert_eq!(notes[0], "Map left out: map1");
        assert_eq!(notes[4], "Map left out: map5");
        assert_eq!(notes[5], "missing sound");
    }

    #[test]
    fn a_fast_final_check_still_reports_the_last_mission() {
        let mut output = Vec::new();
        let mut progress = Progress { out: &mut output, label: String::new(), shown: None };
        progress.report(&ModInstallProgress::online_check("example", 0, 2));
        progress.report(&ModInstallProgress::online_check("example", 2, 2));
        let text = String::from_utf8(output).unwrap();
        assert!(text.contains("0%: 0 of 2 missions"), "{text}");
        assert!(text.contains("100%: 2 of 2 missions"), "{text}");
    }

    fn stage_tools(dir: &Path) -> PathBuf {
        let python = dir.join(if cfg!(windows) { "toolchain/python/python.exe" } else { "toolchain/python/bin/python3" });
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"").unwrap();
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        std::fs::write(dir.join("tools/prepare.py"), b"").unwrap();
        python
    }

    #[test]
    fn mods_find_desktop_and_standalone_tools_and_respect_an_override() {
        let root = std::env::temp_dir().join(format!("bfe-mods-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let desktop = root.join("Battlefront Eternal");
        let resources = desktop.join("resources");
        let standalone = root.join("server");
        let desktop_python = stage_tools(&resources);
        let standalone_python = stage_tools(&standalone);
        for (explicit, exe_dir, expected, python) in [
            (None, &desktop, &resources, &desktop_python),
            (None, &standalone, &standalone, &standalone_python),
            (Some(standalone.as_path()), &desktop, &standalone, &standalone_python),
        ] {
            let options = find_toolchain(explicit, Some(exe_dir)).unwrap();
            assert!(options.packaged);
            let paths = bfe_desktop::prepare::toolchain_paths(&options);
            assert_eq!(paths.script, expected.join("tools/prepare.py"));
            assert_eq!(&paths.python, python);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn mods_find_checkout_tools_without_searching_parent_resources() {
        let root = std::env::temp_dir().join(format!("bfe-mods-checkout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join("rust/target");
        stage_tools(&target.join("resources"));
        std::fs::create_dir_all(root.join("tools")).unwrap();
        std::fs::write(root.join("tools/prepare.py"), b"").unwrap();
        let os = if cfg!(windows) { "win" } else if cfg!(target_os = "macos") { "mac" } else { "linux" };
        let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
        std::fs::create_dir_all(root.join("toolchain").join(format!("{os}-{arch}"))).unwrap();
        let options = find_toolchain(None, Some(&target.join("release"))).unwrap();
        assert!(!options.packaged);
        assert_eq!(options.project_root, root);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_mods_command_reads_its_words_and_options() {
        assert_eq!(p(&["list"]).unwrap().command, ModsCommand::List);
        let add = p(&["add", "a.zip", "b", "--game", "/games/two", "--off"]).unwrap();
        assert_eq!(add.command, ModsCommand::Add { paths: vec!["a.zip".into(), "b".into()], enable: false });
        assert_eq!(add.game.as_deref(), Some(Path::new("/games/two")));
        assert_eq!(p(&["add", "--game=/g", "a.zip"]).unwrap().command, ModsCommand::Add { paths: vec!["a.zip".into()], enable: true });
        assert_eq!(p(&["enable", "finer-looks"]).unwrap().command, ModsCommand::Enable("finer-looks".into()));
        assert_eq!(p(&["check", "finer-looks"]).unwrap().command, ModsCommand::Check("finer-looks".into()));
        assert_eq!(p(&["--help"]).unwrap().command, ModsCommand::Help);
        for bad in [&[][..], &["add"], &["enable"], &["enable", "a", "b"], &["list", "x"], &["launch"], &["list", "--off"],
            &["add", "a.zip", "--game"], &["add", "a.zip", "--game="], &["add", "a.zip", "--fast"]] {
            assert!(p(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn standalone_server_data_is_the_mods_base_without_nesting_again() {
        let dir = std::env::temp_dir().join(format!("bfe-standalone-mods-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("maps/tat2")).unwrap();
        std::fs::write(dir.join("maps/tat2/map.json"), b"{}").unwrap();
        std::fs::write(dir.join(".prepare-swbf2.json"), b"{}").unwrap();
        let mut config = ServerConfig { data: dir.to_string_lossy().into_owned(), ..Default::default() };
        let standalone = context(&config, None);
        assert_eq!(standalone.content_root, dir);
        assert!(standalone.standalone_swbf2);
        assert_eq!(standalone.prepared_games(), [false, false], "a marker alone is not complete");
        let nested = dir.with_extension("nested");
        let _ = std::fs::remove_dir_all(&nested);
        std::fs::create_dir_all(nested.join("swbf2")).unwrap();
        std::fs::rename(dir, nested.join("swbf2/.content")).unwrap();
        config.data = nested.to_string_lossy().into_owned();
        let normal = context(&config, None);
        assert!(!normal.standalone_swbf2);
        assert_eq!(normal.content_root, nested);
        // A server may be given the marked .content folder directly. Its
        // default mods folder is inside .content in that configuration.
        let direct = nested.join("swbf2/.content");
        config.data = direct.to_string_lossy().into_owned();
        let standalone = context(&config, None);
        assert!(standalone.standalone_swbf2);
        assert_eq!(standalone.content_root, direct);
        assert_eq!(standalone.mods_dir, direct.join("mods"));
        let _ = std::fs::remove_dir_all(nested);
    }

    #[test]
    fn a_server_without_mods_lists_none_and_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("bfe-mods-cli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), format!(r#"{{"data":{:?}}}"#, dir.join("data").to_string_lossy())).unwrap();
        let mut out = Vec::new();
        run(&dir, p(&["list"]).unwrap(), &CancelToken::new(), &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().starts_with("No mods in "));
        assert!(!dir.join("data").exists() && !dir.join("data/mods").exists(), "listing creates nothing");
        let mut out = Vec::new();
        assert!(run(&dir, p(&["enable", "missing-one"]).unwrap(), &CancelToken::new(), &mut out).unwrap_err().contains("No mod missing-one"));
        // A removal that was stopped is finished by the next command.
        let old = dir.join("data/mods/.removing-ridge-0123456789abcdef");
        std::fs::create_dir_all(old.join("source")).unwrap();
        run(&dir, p(&["list"]).unwrap(), &CancelToken::new(), &mut Vec::new()).unwrap();
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
