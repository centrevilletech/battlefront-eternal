// Admission constructs the owning world before any devices are opened.
// Match the 8 MiB Linux main stack on MSVC rather than its 1 MiB default.
fn main() {
    // Only the target matters here. Editing a test need not relink the server.
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
    }
}
