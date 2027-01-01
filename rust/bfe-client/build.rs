// Admission constructs the owning world before any devices are opened.
// Match the 8 MiB Linux main stack. Both MSVC's 1 MiB and MinGW's
// 2 MiB default can overflow during mission admission in debug builds.
fn main() {
    // Only the target settings and the Windows icon below affect this script.
    // Watching the entire package would relink the client after a test edit.
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        #[cfg(windows)]
        embed_windows_icon().expect("embed the Windows application icon");
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        // The game's two requests for a laptop's discrete GPU (src/main.rs): an executable
        // exports nothing unless the linker is told to.
        for name in ["NvOptimusEnablement", "AmdPowerXpressRequestHighPerformance"] {
            println!("cargo:rustc-link-arg-bin=bfe-client=/EXPORT:{name},DATA");
        }
    } else if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu")
    {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,8388608");
    }
}

// The Start Menu and desktop shortcuts and the Installed Apps entry all take
// their icon from bfe-client.exe, before the game has opened a window.
#[cfg(windows)]
fn embed_windows_icon() -> Result<(), Box<dyn std::error::Error>> {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    use image::imageops::FilterType;
    use image::ExtendedColorType::Rgba8;
    use std::{env, fs, path::PathBuf};

    const ICON: &str = "../../build/native/assets/icon-256.png";
    println!("cargo:rerun-if-changed={ICON}");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let source = image::open(ICON)?;
    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 96, 128, 256] {
        let pixels = source
            .resize_exact(size, size, FilterType::Lanczos3)
            .into_rgba8();
        frames.push(IcoFrame::as_png(&pixels, size, size, Rgba8)?);
    }
    IcoEncoder::new(fs::File::create(out.join("client.ico"))?).encode_images(&frames)?;

    fs::write(out.join("client.rc"), "1 ICON \"client.ico\"\n")?;
    let status = find_msvc_tools::find(&env::var("TARGET")?, "rc.exe")
        .expect("locate rc.exe in the Windows SDK")
        .current_dir(&out)
        .args(["/nologo", "client.rc"])
        .status()?;
    if !status.success() {
        return Err(format!("rc.exe failed with {status}").into());
    }
    println!(
        "cargo:rustc-link-arg-bin=bfe-client={}",
        out.join("client.res").display()
    );
    Ok(())
}
