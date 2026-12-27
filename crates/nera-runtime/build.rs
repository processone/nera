/// Set to `1` to build the blocking fallback instead of the Mio reactor on a
/// target that would otherwise use Mio. CI compiles the fallback this way so it
/// cannot stop building unnoticed; release builds never set it.
const TCP_FALLBACK_SELECTOR: &str = "NERA_RUNTIME_TCP_FALLBACK";

fn main() {
    // Tell cargo about our custom cfg so check-cfg doesn't warn.
    println!("cargo::rustc-check-cfg=cfg(mio_supported)");
    println!("cargo::rerun-if-env-changed={TCP_FALLBACK_SELECTOR}");

    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let force_fallback = match std::env::var(TCP_FALLBACK_SELECTOR) {
        Err(std::env::VarError::NotPresent) => false,
        Ok(value) if value.is_empty() => false,
        Ok(value) if value == "1" => true,
        _ => panic!("{TCP_FALLBACK_SELECTOR} must be unset, empty or 1"),
    };
    // Windows has no blocking fallback; it always uses Winsock.
    if force_fallback && target == "windows" {
        panic!("{TCP_FALLBACK_SELECTOR}=1 selects the non-Windows fallback; Windows uses Winsock");
    }
    if !force_fallback
        && matches!(
            target.as_str(),
            "linux"
                | "macos"
                | "freebsd"
                | "netbsd"
                | "openbsd"
                | "dragonfly"
                | "ios"
        )
    {
        println!("cargo:rustc-cfg=mio_supported");
    }
}
