pub mod builtins;
pub mod compiler;
pub mod func_translator;
pub mod linker;
pub mod term_layout;

#[cfg(all(test, target_env = "msvc"))]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;
