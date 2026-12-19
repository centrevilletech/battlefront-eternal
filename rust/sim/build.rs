// The store's generated code (`gen`), from rust/sim/schema, into OUT_DIR.
fn main() {
    // Cargo runs build scripts in the current package directory. A cached
    // executable may have been compiled in a different checkout.
    let schema = std::path::Path::new("schema");
    println!("cargo:rerun-if-changed=schema");
    let source = sim_gen::store_source(schema).unwrap_or_else(|e| panic!("store schemas: {e}"));
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("gen.rs");
    std::fs::write(out, source).unwrap();
}
