#[path = "build_policy.rs"]
mod build_policy;

fn main() {
    // Tell cargo about our custom cfg so check-cfg doesn't warn.
    println!("cargo::rustc-check-cfg=cfg(mio_supported)");

    let family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    match build_policy::uses_mio(&family) {
        Ok(true) => println!("cargo:rustc-cfg=mio_supported"),
        Ok(false) => {}
        Err(message) => panic!("{message}"),
    }
}
