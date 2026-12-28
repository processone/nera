//! The socket backend a target family gets. `build.rs` applies it, and the
//! crate's unit tests check it, so both read one rule.

/// Whether a target family drives its sockets with Mio, the `mio_supported` cfg.
/// Mio 1.1 covers every Unix target; Windows uses Winsock; any other family
/// has no socket backend, so the build stops.
pub(crate) fn uses_mio(family: &str) -> Result<bool, String> {
    match family {
        "unix" => Ok(true),
        "windows" => Ok(false),
        other => Err(format!(
            "nera-runtime has no socket backend for target family {other:?}: \
             it supports Unix targets (Mio) and Windows (Winsock) only"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::uses_mio;

    // Intent: the captain's pick on the architecture review (NERA-776) - select
    // Mio on every Unix target and stop the build with a clear message elsewhere.
    #[test]
    fn unix_and_windows_targets_have_a_socket_backend() {
        assert_eq!(uses_mio("unix"), Ok(true));
        assert_eq!(uses_mio("windows"), Ok(false));
    }

    #[test]
    fn other_target_families_stop_the_build_with_a_message_naming_them() {
        let message = uses_mio("wasm").unwrap_err();
        assert!(message.contains("\"wasm\""), "{message}");
        assert!(
            message.contains("Unix targets (Mio) and Windows (Winsock)"),
            "{message}"
        );
    }
}
