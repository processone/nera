#[path = "build_policy.rs"]
mod build_policy;

fn main() {
    // Tell cargo about our custom cfg so check-cfg doesn't warn.
    println!("cargo::rustc-check-cfg=cfg(mio_supported)");
    println!("cargo::rustc-check-cfg=cfg(reactor_supported)");

    let family = std::env::var("CARGO_CFG_TARGET_FAMILY").unwrap_or_default();
    match build_policy::backend(&family) {
        Ok(backend) => {
            if backend.mio_sockets {
                println!("cargo:rustc-cfg=mio_supported");
            }
            if backend.reactor {
                println!("cargo:rustc-cfg=reactor_supported");
            }
        }
        Err(message) => panic!("{message}"),
    }
}
