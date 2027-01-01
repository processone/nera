#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};

/// EEP 58 map comprehensions keep their written form: the formatter reads the
/// parsed module before any expansion into `maps:from_list/1`.
#[test]
fn map_comprehension_and_generators_format_as_written() {
    let config = FormatConfig::default();
    let source = "-module(t).\nf(M) -> #{K=>V||K:=V<-M,V>0}.\ng(M) -> [K || K:=1<:-M].\n";
    let formatted = format_source(source, &config).unwrap();
    assert_eq!(
        formatted,
        "-module(t).\nf(M) -> #{K => V || K := V <- M, V > 0}.\ng(M) -> [K || K := 1 <:- M].\n"
    );
    assert_eq!(format_source(&formatted, &config).unwrap(), formatted);
}
