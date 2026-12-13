fn main() {
    // Compile the large generated page bindings separately from the native
    // device hosts. Renderer changes then rebuild only the client.
    #[cfg(feature = "game")]
    {
        let config = slint_build::CompilerConfiguration::new()
            .with_include_paths(vec![std::path::PathBuf::from("ui")]);
        slint_build::compile_with_config("../bfe-client/ui/overlay.slint", config)
            .expect("compile the native UI layer");
    }
    #[cfg(not(feature = "game"))]
    slint_build::compile("ui/gallery.slint").expect("compile native page components");
}
