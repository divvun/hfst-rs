//! Tells the crates built on hfst whether this build of it has the foma
//! backend, which their own cfg cannot see: any crate in a build may turn on
//! hfst's `foma` feature, and the variants and types it adds are then there for
//! every crate that matches on them. A dependent with `hfst` among its
//! dependencies reads it as `DEP_HFST_RS_FOMA`.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var_os("CARGO_FEATURE_FOMA").is_some() {
        println!("cargo::metadata=foma=1");
    }
}
