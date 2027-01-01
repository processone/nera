pub mod ast;
pub mod error;
pub use nera_lexer::escape;
pub mod lexer;
mod parse_transform;
pub mod parser;
pub mod preproc;
pub mod semantic_tokens;
pub mod source_map;
pub mod span;
pub use nera_lexer::token;
mod type_forms;

#[cfg(all(test, target_env = "msvc"))]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

// Re-export key types for convenience.
pub use preproc::FileSegment;
pub use source_map::MultiSourceMap;
