use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{
    self, DiagnosticSeverity, DiagnosticTag, NumberOrString, Position, Range, Url,
};

use codespan_reporting::files::Files;

use nera_syntax::error::{Diagnostic as NeraDiagnostic, Severity as NeraSeverity};
use nera_syntax::MultiSourceMap;

use super::types::FileDiagnostic;

pub(crate) type DiagnosticMap = HashMap<Url, Vec<lsp_types::Diagnostic>>;

#[derive(Default)]
pub(crate) struct DiagnosticCache {
    by_input: HashMap<PathBuf, DiagnosticMap>,
    quick: HashMap<Url, DiagnosticMap>,
    pub(crate) current: DiagnosticMap,
}

impl DiagnosticCache {
    pub(crate) fn replace_full(
        &mut self,
        input: PathBuf,
        diagnostics: DiagnosticMap,
        checked: Vec<Url>,
    ) -> DiagnosticMap {
        let mut refresh: HashSet<_> = diagnostics.keys().cloned().collect();
        if let Some(previous) = self.by_input.insert(input, diagnostics) {
            refresh.extend(previous.into_keys());
        }
        // A recheck replaces only its own results. Another module may still
        // report an error for a shared header that this module no longer uses.
        for uri in checked {
            if let Some(previous) = self.quick.remove(&uri) {
                refresh.extend(previous.into_keys());
                refresh.insert(uri);
            }
        }
        self.refresh(refresh)
    }

    pub(crate) fn replace_quick(
        &mut self,
        input: Url,
        diagnostics: DiagnosticMap,
    ) -> DiagnosticMap {
        let mut refresh: HashSet<_> = diagnostics.keys().cloned().collect();
        refresh.insert(input.clone());
        if let Ok(path) = input.to_file_path() {
            if let Some(previous) = self.by_input.get(&path) {
                refresh.extend(previous.keys().cloned());
            }
        }
        if let Some(previous) = self.quick.insert(input, diagnostics) {
            refresh.extend(previous.into_keys());
        }
        self.refresh(refresh)
    }

    fn refresh(&mut self, uris: HashSet<Url>) -> DiagnosticMap {
        uris.into_iter()
            .map(|uri| {
                let diags = self.refresh_uri(&uri);
                (uri, diags)
            })
            .collect()
    }

    fn refresh_uri(&mut self, uri: &Url) -> Vec<lsp_types::Diagnostic> {
        let mut diags = Vec::new();
        let full = self.by_input.iter().filter_map(|(input, result)| {
            let uri = Url::from_file_path(input).ok()?;
            (!self.quick.contains_key(&uri)).then_some(result)
        });
        for result in full.chain(self.quick.values()) {
            for diag in result.get(uri).into_iter().flatten() {
                if !diags.contains(diag) {
                    diags.push(diag.clone());
                }
            }
        }
        if diags.is_empty() {
            self.current.remove(uri);
        } else {
            self.current.insert(uri.clone(), diags.clone());
        }
        diags
    }
}

pub(crate) fn diagnostic_uri(filename: &str, project_root: &Path) -> Option<Url> {
    Url::from_file_path(project_root.join(filename)).ok()
}

/// Convert a nera Diagnostic + MultiSourceMap into an LSP diagnostic.
pub(crate) fn convert_diagnostic(
    diag: &NeraDiagnostic,
    multi_sm: &MultiSourceMap,
    project_root: &Path,
) -> Option<FileDiagnostic> {
    let span = diag.span?;

    let file_id = multi_sm.file_id_for_offset(span.start);
    let seg_start = multi_sm.segment_start(file_id);
    let filename = multi_sm.segment_filename(file_id)?;

    // Compute segment-relative offset
    let rel_start = span.start - seg_start;
    let rel_end = span.end - seg_start;

    let source = multi_sm.source(file_id).ok()?;
    let position = |offset: usize, end: bool| -> Option<Position> {
        let offset = offset.min(source.len());
        let offset = if end {
            source.ceil_char_boundary(offset)
        } else {
            source.floor_char_boundary(offset)
        };
        let line = multi_sm.line_index(file_id, offset).ok()?;
        let line_range = multi_sm.line_range(file_id, line).ok()?;
        // The language server advertises the protocol's default UTF-16 encoding.
        let character = source[line_range.start..offset].encode_utf16().count();
        Some(Position::new(line as u32, character as u32))
    };
    let range = Range::new(position(rel_start, false)?, position(rel_end, true)?);

    let severity = match diag.severity {
        NeraSeverity::Error => Some(DiagnosticSeverity::ERROR),
        NeraSeverity::Warning => Some(DiagnosticSeverity::WARNING),
    };

    let mut message = match &diag.label {
        Some(label) if !label.is_empty() => format!("{}\n{}", diag.message, label),
        _ => diag.message.clone(),
    };
    if let Some(hint) = &diag.hint {
        message.push_str(&format!("\nhint: {}", hint));
    }

    let uri = diagnostic_uri(filename, project_root)?;

    // Tag diagnostics so editors can dim unnecessary/unreachable code.
    let tags = match diag.code.as_deref() {
        Some("unused_variable")
        | Some("unused_function")
        | Some("unreachable_clause")
        | Some("unused_macro") => Some(vec![DiagnosticTag::UNNECESSARY]),
        Some("deprecated_function") => Some(vec![DiagnosticTag::DEPRECATED]),
        _ => None,
    };

    Some(FileDiagnostic {
        uri,
        diagnostic: lsp_types::Diagnostic {
            range,
            severity,
            source: Some("nera".to_string()),
            message,
            code: diag
                .code
                .as_ref()
                .map(|c| NumberOrString::String(c.clone())),
            tags,
            ..Default::default()
        },
    })
}
