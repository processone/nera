pub mod bif_table;
pub mod display;
pub mod ir;
pub mod lower;
pub mod passes;
pub mod pattern;
pub mod validate;
pub mod verify;
pub mod warnings;

pub mod otp_auto_imports;
pub mod resolution;

#[cfg(all(test, target_env = "msvc"))]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;
