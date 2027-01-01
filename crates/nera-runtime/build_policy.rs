//! The socket backend a target family gets. `build.rs` applies it, and the
//! crate's unit tests check it, so both read one rule.

/// How a target family waits on its sockets.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Backend {
    /// Unix sockets live in Mio's types and the reactor serves every stream
    /// wait: the `mio_supported` cfg. Windows keeps its stream waits on the
    /// readiness thread.
    pub(crate) mio_sockets: bool,
    /// The shared reactor is built and started with the scheduler: the
    /// `reactor_supported` cfg. Windows keeps Winsock sockets and lends them
    /// to it.
    pub(crate) reactor: bool,
}

/// Mio 1.1 covers every Unix target and Windows; any other family has no
/// socket backend, so the build stops.
pub(crate) fn backend(family: &str) -> Result<Backend, String> {
    match family {
        "unix" => Ok(Backend {
            mio_sockets: true,
            reactor: true,
        }),
        "windows" => Ok(Backend {
            mio_sockets: false,
            reactor: true,
        }),
        other => Err(format!(
            "nera-runtime has no socket backend for target family {other:?}: \
             it supports Unix targets and Windows only"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::{backend, Backend};

    // Intent: NERA-864's plan - Unix keeps Mio sockets and Windows runs the
    // shared reactor over its Winsock sockets; any other target stops the build.
    #[test]
    fn unix_and_windows_targets_run_the_reactor() {
        assert_eq!(
            backend("unix"),
            Ok(Backend {
                mio_sockets: true,
                reactor: true
            })
        );
        assert_eq!(
            backend("windows"),
            Ok(Backend {
                mio_sockets: false,
                reactor: true
            })
        );
    }

    #[test]
    fn other_target_families_stop_the_build_with_a_message_naming_them() {
        let message = backend("wasm").unwrap_err();
        assert!(message.contains("\"wasm\""), "{message}");
        assert!(
            message.contains("Unix targets and Windows only"),
            "{message}"
        );
    }
}
