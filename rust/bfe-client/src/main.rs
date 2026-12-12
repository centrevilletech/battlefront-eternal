//! Standalone native game binary (`bfe-client`).
// On Windows a windowed program: a player who starts it from the Start Menu gets the game's
// window only, not a console beside it full of log lines.
#![cfg_attr(windows, windows_subsystem = "windows")]

// A Windows laptop with two graphics chips runs a program on the built-in one unless the program
// asks for the other. The NVIDIA (Optimus) and AMD (switchable graphics) drivers look these two
// values up in the executable's export table as it starts and then give it the discrete GPU;
// build.rs has the linker export them. The Electron builds asked the same with Chromium's
// --force_high_performance_gpu.
#[cfg(windows)]
#[allow(non_upper_case_globals)]
#[no_mangle]
#[used]
pub static NvOptimusEnablement: u32 = 1;
#[cfg(windows)]
#[allow(non_upper_case_globals)]
#[no_mangle]
#[used]
pub static AmdPowerXpressRequestHighPerformance: u32 = 1;

fn main() {
    // Started from a terminal (`bfe-client --version`, a scripted run), print there as before.
    #[cfg(windows)]
    attach_parent_console();
    // The preparation tools run the client as the 2005 mission recorder (`BFE_SCRIPT_TOOL`).
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "--account") {
        if let Err(err) = bfe_online::account::command(&args[1..]) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return;
    }
    if args.first().map(String::as_str) == Some(bfe_client::MISSION_RECORDER_ARG) {
        if let Err(err) = bfe_script::tool::run(&args[1..]) {
            eprintln!("error: {err}");
            std::process::exit(1);
        }
        return;
    }
    // Controllers are found by watching /dev/input, so no libudev is needed (rust/libudev-none).
    // Set before the client starts any thread.
    #[cfg(target_os = "linux")]
    std::env::set_var("GILRS_DISABLE_UDEV", "1");
    bfe_client::app::run(true);
}

#[cfg(windows)]
fn attach_parent_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    // SAFETY: AttachConsole takes a process id and only fails when there is no parent console.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
