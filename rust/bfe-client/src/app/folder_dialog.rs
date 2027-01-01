//! Native modal dialogs run on their own UI thread; preparation and the window
//! keep drawing. Paths come from the chooser, never from environment substitutes.
use super::text_language::caption;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
};

pub const TITLE: &str = "Choose Star Wars Battlefront or prepared game data";
pub const INVALID: &str =
    "That folder holds neither Star Wars Battlefront (2004) nor prepared game data.";

type Reply = mpsc::Sender<Result<Option<PathBuf>, String>>;
/// What a chooser picks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// A game install or prepared content folder.
    Folder,
    /// The archive to import (`showOpenDialog` in `runContentTransfer`).
    ImportFile,
    /// Where to save the export (`showSaveDialog` in `runContentTransfer`).
    ExportFile,
    /// A mod's archive, installer or part for the mod manager.
    ModArchive,
    /// A mod's unpacked folder for the mod manager.
    ModFolder,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Kind::Folder => TITLE,
            Kind::ImportFile => "Import prepared game content",
            Kind::ExportFile => "Export prepared game content",
            Kind::ModArchive => MOD_ARCHIVE_TITLE,
            Kind::ModFolder => MOD_FOLDER_TITLE,
        }
    }

    /// The name of the kind of file offered.
    #[cfg(any(target_os = "linux", target_os = "windows"))]
    fn files(self) -> &'static str {
        match self {
            Kind::ExportFile => "Battlefront Eternal content",
            Kind::ModArchive => "Mod archives, installers and parts",
            _ => "Battlefront Eternal content export",
        }
    }
}

/// The archive name the client build proposes for an export.
pub const EXPORT_NAME: &str = "Battlefront-Eternal-content.bfepack";

enum Request {
    Choose(Kind, Reply),
    Warning(String, PathBuf, Reply),
}

fn request(make: impl FnOnce(Reply) -> Request) -> Receiver<Result<Option<PathBuf>, String>> {
    static SERVICE: std::sync::OnceLock<mpsc::Sender<Request>> = std::sync::OnceLock::new();
    let sender = SERVICE.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        // A single thread owns every GTK object across repeated dialogs.
        std::thread::spawn(move || {
            while let Ok(request) = rx.recv() {
                match request {
                    Request::Choose(kind, reply) => {
                        let _ = reply.send(choose_native(kind));
                    }
                    Request::Warning(message, path, reply) => {
                        let _ = reply.send(warning_native(&message, &path).map(|_| None));
                    }
                }
            }
        });
        tx
    });
    let (tx, rx) = mpsc::channel();
    let _ = sender.send(make(tx));
    rx
}
pub fn choose() -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Choose(Kind::Folder, reply))
}
/// The open dialog for an archive to import: filtered to `.bfepack` and `.zip`.
pub fn import_file() -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Choose(Kind::ImportFile, reply))
}
/// The save dialog for an export: proposes [`EXPORT_NAME`] in the downloads folder.
pub fn export_file() -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Choose(Kind::ExportFile, reply))
}
/// The open dialog for a mod's archive, starting in the downloads folder.
pub fn mod_archive() -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Choose(Kind::ModArchive, reply))
}
/// The folder dialog for a mod's unpacked folder, starting in the downloads folder.
pub fn mod_folder() -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Choose(Kind::ModFolder, reply))
}
/// Keep the native panels and the Downloads watcher in sync. Installers are opened
/// by the archive reader as data and never launched.
pub(super) const MOD_EXTENSIONS: [&str; 5] = ["zip", "7z", "rar", "exe", "bin"];
const MOD_ARCHIVE_TITLE: &str = "Add a mod: choose its archive, installer or part";
const MOD_FOLDER_TITLE: &str = "Add a mod: choose its folder";

#[cfg(any(target_os = "linux", test))]
fn mod_patterns() -> Vec<String> {
    let mut patterns = Vec::new();
    for ext in MOD_EXTENSIONS {
        let mut variants = vec!["*.".to_string()];
        for c in ext.chars() {
            if c.is_ascii_lowercase() {
                let upper = variants.iter().map(|s| format!("{s}{}", c.to_ascii_uppercase())).collect::<Vec<_>>();
                variants.iter_mut().for_each(|s| s.push(c));
                variants.extend(upper);
            } else {
                variants.iter_mut().for_each(|s| s.push(c));
            }
        }
        patterns.extend(variants);
    }
    patterns
}

#[test]
fn mod_chooser_accepts_installer_parts_and_mixed_case_archive_names() {
    let patterns = mod_patterns();
    for pattern in ["*.exe", "*.BIN", "*.7Z", "*.Zip", "*.RaR"] {
        assert!(patterns.iter().any(|p| p == pattern), "{pattern}");
    }
}

/// The user's downloads folder (`app.getPath("downloads")`): `XDG_DOWNLOAD_DIR`, the
/// `user-dirs.dirs` entry, or `~/Downloads`.
pub(super) fn downloads_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_DOWNLOAD_DIR") {
        return Some(PathBuf::from(dir));
    }
    let home = PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if let Ok(text) = std::fs::read_to_string(config.join("user-dirs.dirs")) {
        for line in text.lines() {
            if let Some(value) = line.trim().strip_prefix("XDG_DOWNLOAD_DIR=") {
                let value = value
                    .trim()
                    .trim_matches('"')
                    .replace("$HOME", &home.to_string_lossy());
                return Some(PathBuf::from(value));
            }
        }
    }
    Some(home.join("Downloads"))
}
pub fn warning(message: String, path: PathBuf) -> Receiver<Result<Option<PathBuf>, String>> {
    request(|reply| Request::Warning(message, path, reply))
}

#[cfg(target_os = "linux")]
fn gtk_library() -> Result<&'static libloading::Library, String> {
    static GTK: std::sync::OnceLock<Result<libloading::Library, String>> =
        std::sync::OnceLock::new();
    // SAFETY: symbols are requested with GTK's C signatures below, and the
    // library stays loaded while GTK's registered types retain callbacks.
    GTK.get_or_init(|| unsafe {
        libloading::Library::new("libgtk-3.so.0").map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(Clone::clone)
}

#[cfg(target_os = "linux")]
fn flush_dialog_changes(gtk: &libloading::Library) -> Result<(), String> {
    // The service sleeps between requests instead of running gtk_main. Flush
    // destruction now so the closed dialog cannot remain painted over the game.
    unsafe {
        let display: libloading::Symbol<unsafe extern "C" fn() -> *mut std::ffi::c_void> = gtk
            .get(b"gdk_display_get_default\0")
            .map_err(|e| e.to_string())?;
        let flush: libloading::Symbol<unsafe extern "C" fn(*mut std::ffi::c_void)> =
            gtk.get(b"gdk_display_flush\0").map_err(|e| e.to_string())?;
        flush(display());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn choose_native(kind: Kind) -> Result<Option<PathBuf>, String> {
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the GTK service thread owns the nested event loop and every C
    // string until it returns. The library and its registered callbacks stay loaded.
    unsafe {
        let gtk = gtk_library()?;
        let init: libloading::Symbol<unsafe extern "C" fn(*mut i32, *mut *mut *mut c_char) -> i32> =
            gtk.get(b"gtk_init_check\0").map_err(|e| e.to_string())?;
        if init(std::ptr::null_mut(), std::ptr::null_mut()) == 0 {
            return Err("Cannot open the folder chooser on this display.".into());
        }
        let new: libloading::Symbol<
            unsafe extern "C" fn(
                *const c_char,
                *mut c_void,
                i32,
                *const c_char,
                *const c_char,
            ) -> *mut c_void,
        > = gtk
            .get(b"gtk_file_chooser_native_new\0")
            .map_err(|e| e.to_string())?;
        let run: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> i32> = gtk
            .get(b"gtk_native_dialog_run\0")
            .map_err(|e| e.to_string())?;
        let filename: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> *mut c_char> = gtk
            .get(b"gtk_file_chooser_get_filename\0")
            .map_err(|e| e.to_string())?;
        let folder: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char) -> i32> =
            gtk.get(b"gtk_file_chooser_set_current_folder\0")
                .map_err(|e| e.to_string())?;
        let modal: libloading::Symbol<unsafe extern "C" fn(*mut c_void, i32)> = gtk
            .get(b"gtk_native_dialog_set_modal\0")
            .map_err(|e| e.to_string())?;
        let destroy: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> = gtk
            .get(b"gtk_native_dialog_destroy\0")
            .map_err(|e| e.to_string())?;
        let free: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> =
            gtk.get(b"g_free\0").map_err(|e| e.to_string())?;
        let unref: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> =
            gtk.get(b"g_object_unref\0").map_err(|e| e.to_string())?;
        let title = CString::new(caption(kind.title())).unwrap();
        let accept = CString::new(format!("_{}", caption(if kind == Kind::ExportFile { "Save" } else { "Open" }))).unwrap();
        let cancel = CString::new(format!("_{}", caption("Cancel"))).unwrap();
        // GTK_FILE_CHOOSER_ACTION_OPEN = 0, SAVE = 1, SELECT_FOLDER = 2.
        let dialog = new(
            title.as_ptr(),
            std::ptr::null_mut(),
            match kind {
                Kind::ImportFile | Kind::ModArchive => 0,
                Kind::ExportFile => 1,
                Kind::Folder | Kind::ModFolder => 2,
            },
            accept.as_ptr(),
            cancel.as_ptr(),
        );
        if dialog.is_null() {
            return Err("Cannot create the folder chooser.".into());
        }
        modal(dialog, 1);
        // The filters: `.bfepack` for an export, `.bfepack` and `.zip` for an import.
        if !matches!(kind, Kind::Folder | Kind::ModFolder) {
            let new_filter: libloading::Symbol<unsafe extern "C" fn() -> *mut c_void> = gtk
                .get(b"gtk_file_filter_new\0")
                .map_err(|e| e.to_string())?;
            let set_name: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char)> =
                gtk.get(b"gtk_file_filter_set_name\0")
                    .map_err(|e| e.to_string())?;
            let add_pattern: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char)> =
                gtk.get(b"gtk_file_filter_add_pattern\0")
                    .map_err(|e| e.to_string())?;
            let add_filter: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void)> =
                gtk.get(b"gtk_file_chooser_add_filter\0")
                    .map_err(|e| e.to_string())?;
            let filter = new_filter();
            let files = CString::new(caption(kind.files())).unwrap();
            set_name(filter, files.as_ptr());
            if kind == Kind::ExportFile {
                add_pattern(filter, c"*.bfepack".as_ptr());
            } else if kind == Kind::ModArchive {
                // GTK patterns are case sensitive, including on mixed-case downloads.
                for pattern in mod_patterns() {
                    add_pattern(filter, CString::new(pattern).unwrap().as_ptr());
                }
            } else {
                add_pattern(filter, c"*.bfepack".as_ptr());
                add_pattern(filter, c"*.zip".as_ptr());
            }
            add_filter(dialog, filter);
        }
        let start = if matches!(kind, Kind::ExportFile | Kind::ModArchive | Kind::ModFolder) {
            downloads_dir().filter(|dir| dir.is_dir()).map(PathBuf::into_os_string).or_else(|| std::env::var_os("HOME"))
        } else {
            std::env::var_os("HOME")
        };
        if let Some(start) = start {
            if let Ok(start) = CString::new(start.as_bytes()) {
                folder(dialog, start.as_ptr());
            }
        }
        if kind == Kind::ExportFile {
            let set_name: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char)> =
                gtk.get(b"gtk_file_chooser_set_current_name\0")
                    .map_err(|e| e.to_string())?;
            let overwrite: libloading::Symbol<unsafe extern "C" fn(*mut c_void, i32)> = gtk
                .get(b"gtk_file_chooser_set_do_overwrite_confirmation\0")
                .map_err(|e| e.to_string())?;
            set_name(dialog, CString::new(EXPORT_NAME).unwrap().as_ptr());
            overwrite(dialog, 1);
        }
        let result = if run(dialog) == -3 {
            let path = filename(dialog);
            if path.is_null() {
                None
            } else {
                let selected =
                    PathBuf::from(std::ffi::OsStr::from_bytes(CStr::from_ptr(path).to_bytes()));
                free(path.cast());
                Some(selected)
            }
        } else {
            None
        };
        destroy(dialog);
        unref(dialog);
        flush_dialog_changes(gtk)?;
        Ok(result)
    }
}

#[cfg(target_os = "windows")]
fn choose_native(kind: Kind) -> Result<Option<PathBuf>, String> {
    let prelude = "Add-Type -AssemblyName System.Windows.Forms; [Console]::OutputEncoding=[System.Text.UTF8Encoding]::new(); ";
    let (title, files) = (powershell_text(caption(kind.title())), powershell_text(caption(kind.files())));
    let script = match kind {
        Kind::Folder => format!("{prelude}$d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='{title}'; $d.ShowNewFolderButton=$false; if($d.ShowDialog() -eq 'OK'){{[Console]::Write($d.SelectedPath)}}"),
        Kind::ImportFile => format!("{prelude}$d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='{title}'; $d.Filter='{files}|*.bfepack;*.zip'; if($d.ShowDialog() -eq 'OK'){{[Console]::Write($d.FileName)}}"),
        Kind::ExportFile => {
            let start = downloads_dir().map(|d| d.to_string_lossy().replace('\'', "''")).unwrap_or_default();
            format!("{prelude}$d=New-Object System.Windows.Forms.SaveFileDialog; $d.Title='{title}'; $d.Filter='{files}|*.bfepack'; $d.FileName='{EXPORT_NAME}'; $d.InitialDirectory='{start}'; $d.OverwritePrompt=$true; if($d.ShowDialog() -eq 'OK'){{[Console]::Write($d.FileName)}}")
        }
        Kind::ModArchive => {
            let start = downloads_dir().map(|d| d.to_string_lossy().replace('\'', "''")).unwrap_or_default();
            let patterns = MOD_EXTENSIONS.map(|ext| format!("*.{ext}")).join(";");
            format!("{prelude}$d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='{title}'; $d.Filter='{files}|{patterns}'; $d.InitialDirectory='{start}'; if($d.ShowDialog() -eq 'OK'){{[Console]::Write($d.FileName)}}")
        }
        Kind::ModFolder => format!("{prelude}$d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='{title}'; $d.ShowNewFolderButton=$false; if($d.ShowDialog() -eq 'OK'){{[Console]::Write($d.SelectedPath)}}"),
    };
    let output = hidden_powershell()
        .args(["-NoProfile", "-STA", "-Command", &script])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("Cannot open the folder chooser.".into());
    }
    let path = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

/// A text inside single quotes. PowerShell ends such a string at a typographic quote too.
#[cfg(target_os = "windows")]
fn powershell_text(text: &str) -> String {
    text.chars().flat_map(|c| std::iter::repeat_n(c, if "'\u{2018}\u{2019}\u{201a}\u{201b}".contains(c) { 2 } else { 1 })).collect()
}

/// A string as an AppleScript literal.
#[cfg(target_os = "macos")]
fn applescript_text(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}
/// Runs one AppleScript expression through `osascript`, which shows the system's own panel or alert in a
/// process of its own (the game keeps drawing). `None` when the player cancels.
#[cfg(target_os = "macos")]
fn applescript(expression: &str) -> Result<Option<String>, String> {
    let output = std::process::Command::new("/usr/bin/osascript")
        // The panel belongs to osascript, which starts in the background: bring it to the front.
        .args(["-e", "tell me to activate", "-e", expression])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        let text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
        return Ok(Some(text.trim_end_matches('\n').to_owned()));
    }
    // Cancel is error -128 ("User canceled.").
    if String::from_utf8_lossy(&output.stderr).contains("-128") {
        return Ok(None);
    }
    Err("Cannot open the folder chooser.".into())
}
#[cfg(target_os = "macos")]
fn choose_native(kind: Kind) -> Result<Option<PathBuf>, String> {
    let title = applescript_text(caption(kind.title()));
    let expression = match kind {
        Kind::Folder => format!("POSIX path of (choose folder with prompt {title})"),
        Kind::ImportFile => format!("POSIX path of (choose file with prompt {title} of type {{\"bfepack\", \"zip\"}})"),
        Kind::ExportFile => {
            let place = downloads_dir().filter(|dir| dir.is_dir())
                .map(|dir| format!(" default location (POSIX file {})", applescript_text(&dir.to_string_lossy())))
                .unwrap_or_default();
            format!("POSIX path of (choose file name with prompt {title} default name {}{place})", applescript_text(EXPORT_NAME))
        }
        Kind::ModArchive => {
            let types = MOD_EXTENSIONS.map(applescript_text).join(", ");
            format!("POSIX path of (choose file with prompt {title} of type {{{types}}})")
        }
        Kind::ModFolder => format!("POSIX path of (choose folder with prompt {title})"),
    };
    Ok(applescript(&expression)?.filter(|path| !path.is_empty()).map(PathBuf::from))
}
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn choose_native(_: Kind) -> Result<Option<PathBuf>, String> {
    Err("Folder selection is unavailable on this platform.".into())
}

#[cfg(target_os = "linux")]
fn warning_native(text: &str, path: &std::path::Path) -> Result<(), String> {
    use std::ffi::{c_char, c_void, CString};
    // SAFETY: GTK owns the dialog for this nested event loop; both strings
    // remain alive until it returns and the widget is destroyed on this thread.
    unsafe {
        let gtk = gtk_library()?;
        let new: libloading::Symbol<
            unsafe extern "C" fn(*mut c_void, i32, i32, i32, *const c_char, ...) -> *mut c_void,
        > = gtk
            .get(b"gtk_message_dialog_new\0")
            .map_err(|e| e.to_string())?;
        let detail: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char, ...)> = gtk
            .get(b"gtk_message_dialog_format_secondary_text\0")
            .map_err(|e| e.to_string())?;
        let run: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> i32> =
            gtk.get(b"gtk_dialog_run\0").map_err(|e| e.to_string())?;
        let destroy: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> = gtk
            .get(b"gtk_widget_destroy\0")
            .map_err(|e| e.to_string())?;
        let message = CString::new(text.replace('\0', " "))
            .unwrap_or_else(|_| CString::new(INVALID).unwrap());
        let folder = CString::new(path.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        let dialog = new(
            std::ptr::null_mut(),
            1,
            1,
            1,
            c"%s".as_ptr(),
            message.as_ptr(),
        );
        if dialog.is_null() {
            return Err("Cannot create the folder warning.".into());
        }
        detail(dialog, c"%s".as_ptr(), folder.as_ptr());
        run(dialog);
        destroy(dialog);
        flush_dialog_changes(gtk)?;
        Ok(())
    }
}
#[cfg(target_os = "windows")]
fn warning_native(text: &str, path: &std::path::Path) -> Result<(), String> {
    let summary = text.replace('\'', "''");
    let detail = path.to_string_lossy().replace('\'', "''");
    let script = format!("Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show('{}' + [Environment]::NewLine + '{}','Battlefront Eternal','OK','Warning')|Out-Null", summary, detail);
    hidden_powershell()
        .args(["-NoProfile", "-STA", "-Command", &script])
        .status()
        .map_err(|e| e.to_string())?;
    Ok(())
}
#[cfg(target_os = "macos")]
fn warning_native(text: &str, path: &std::path::Path) -> Result<(), String> {
    applescript(&format!("display alert {} message {} as warning buttons {{\"OK\"}} default button 1",
        applescript_text(text), applescript_text(&path.to_string_lossy()))).map(|_| ())
}
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn warning_native(text: &str, _: &std::path::Path) -> Result<(), String> {
    Err(text.to_string())
}

/// A modal error box for a failure that ends the game before or while its window
/// opens (no usable graphics context, a shader the driver rejects), so a player who
/// started it from a desktop icon sees why instead of nothing.
#[cfg(target_os = "linux")]
pub fn fatal_message(detail: &str) {
    use std::ffi::{c_char, c_void, CString};
    // SAFETY: GTK's C signatures; the dialog lives only inside this call.
    let _ = (|| -> Result<(), String> { unsafe {
        let gtk = gtk_library()?;
        let init: libloading::Symbol<unsafe extern "C" fn(*mut i32, *mut c_void) -> i32> =
            gtk.get(b"gtk_init_check\0").map_err(|e| e.to_string())?;
        if init(std::ptr::null_mut(), std::ptr::null_mut()) == 0 { return Err("no display".into()); }
        let new: libloading::Symbol<unsafe extern "C" fn(*mut c_void, i32, i32, i32, *const c_char, ...) -> *mut c_void> =
            gtk.get(b"gtk_message_dialog_new\0").map_err(|e| e.to_string())?;
        let secondary: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const c_char, ...)> =
            gtk.get(b"gtk_message_dialog_format_secondary_text\0").map_err(|e| e.to_string())?;
        let run: libloading::Symbol<unsafe extern "C" fn(*mut c_void) -> i32> = gtk.get(b"gtk_dialog_run\0").map_err(|e| e.to_string())?;
        let destroy: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> = gtk.get(b"gtk_widget_destroy\0").map_err(|e| e.to_string())?;
        let title = CString::new(caption(FATAL_TITLE)).unwrap();
        let detail = CString::new(detail.replace('\0', " ")).unwrap();
        // GTK_DIALOG_MODAL, GTK_MESSAGE_ERROR, GTK_BUTTONS_OK
        let dialog = new(std::ptr::null_mut(), 1, 3, 1, c"%s".as_ptr(), title.as_ptr());
        if dialog.is_null() { return Err("no dialog".into()); }
        secondary(dialog, c"%s".as_ptr(), detail.as_ptr());
        run(dialog);
        destroy(dialog);
        flush_dialog_changes(gtk)
    } })();
}
/// PowerShell for a dialog, without a console window of its own (the dialog still shows).
#[cfg(target_os = "windows")]
fn hidden_powershell() -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std::process::Command::new("powershell.exe");
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}
#[cfg(target_os = "windows")]
pub fn fatal_message(detail: &str) {
    let detail = powershell_text(detail);
    let script = format!("Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.MessageBox]::Show('{}','{}','OK','Error')|Out-Null", detail, powershell_text(caption(FATAL_TITLE)));
    let _ = hidden_powershell().args(["-NoProfile", "-STA", "-Command", &script]).status();
}
#[cfg(target_os = "macos")]
pub fn fatal_message(detail: &str) {
    let _ = applescript(&format!("display alert {} message {} as critical buttons {{\"OK\"}} default button 1",
        applescript_text(caption(FATAL_TITLE)), applescript_text(&detail.replace('\0', " "))));
}
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn fatal_message(_: &str) {}
pub const FATAL_TITLE: &str = "Battlefront Eternal could not start";
