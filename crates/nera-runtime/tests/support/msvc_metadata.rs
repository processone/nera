//! MSVC test executables that link the runtime have no generated metadata object.
//! Each supplies the crate version and an empty compile date instead.

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[export_name = "__nera_compiler_version"]
pub static VERSION_BYTES: [u8; VERSION.len()] = *VERSION.as_bytes().first_chunk().unwrap();
#[export_name = "__nera_compiler_version_len"]
pub static VERSION_LEN: u32 = VERSION.len() as u32;
#[export_name = "__nera_compile_date"]
pub static DATE_BYTES: [u8; 1] = [0];
#[export_name = "__nera_compile_date_len"]
pub static DATE_LEN: u32 = 0;
