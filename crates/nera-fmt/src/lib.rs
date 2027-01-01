pub mod comment;
pub mod config;
pub mod doc;
pub mod format;
pub(crate) mod spec_format;
mod syntax;

#[cfg(all(test, target_env = "msvc"))]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use config::FormatConfig;
use nera_syntax::error::ParseError;

/// The syntax errors that stop an Erlang source file from compiling.
///
/// [`format_source`] copies a form it cannot parse as written, so call this
/// first to refuse such a file. Forms that use a macro are not checked: read
/// before preprocessing, they may parse only once the macro is expanded.
pub fn syntax_errors(source: &str) -> Vec<ParseError> {
    syntax::module_errors(source)
}

/// The syntax errors in a term file (`.app` / `.app.src`).
pub fn term_syntax_errors(source: &str) -> Vec<ParseError> {
    syntax::term_file_errors(source)
}

/// Format Erlang source code.
///
/// Operates on raw source (before preprocessing), preserving macros and
/// preprocessor directives verbatim. Functions and expressions are
/// formatted through the AST using a Wadler-Lindig document algebra.
pub fn format_source(source: &str, config: &FormatConfig) -> Result<String, String> {
    format::format_source_forms(source, config)
}

/// Check if source is already formatted.
/// Returns `Ok(true)` if no changes needed, `Ok(false)` if formatting would change the file.
pub fn check_format(source: &str, config: &FormatConfig) -> Result<bool, String> {
    let formatted = format_source(source, config)?;
    Ok(formatted == source)
}

/// Format a standalone Erlang term file (`.app` / `.app.src`).
pub fn format_term_source(source: &str, config: &FormatConfig) -> Result<String, String> {
    format::format_term_file(source, config)
}

/// Check if a term file is already formatted.
pub fn check_term_format(source: &str, config: &FormatConfig) -> Result<bool, String> {
    let formatted = format_term_source(source, config)?;
    Ok(formatted == source)
}
