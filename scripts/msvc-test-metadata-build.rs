use std::env;
use std::path::PathBuf;

pub fn main() {
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let source = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("../../crates/nera-runtime/tests/support/msvc_test_metadata.c");
    println!("cargo:rerun-if-changed={}", source.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let version_define = format!("\"{version}\"");
    cc::Build::new()
        .file(source)
        .define("NERA_TEST_VERSION", version_define.as_str())
        .cargo_metadata(false)
        .compile("nera_test_metadata");

    println!("cargo:rustc-link-arg-tests=/LIBPATH:{}", out.display());
    println!("cargo:rustc-link-arg-tests=/DEFAULTLIB:nera_test_metadata.lib");
    for symbol in [
        "__nera_compile_date",
        "__nera_compile_date_len",
        "__nera_compiler_version",
        "__nera_compiler_version_len",
    ] {
        println!("cargo:rustc-link-arg-tests=/INCLUDE:{symbol}");
    }
}
