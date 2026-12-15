pub mod compiler;
pub mod func_translator;
pub mod term_layout;
pub mod builtins;
pub mod linker;

#[cfg(all(test, target_env = "msvc"))]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;
