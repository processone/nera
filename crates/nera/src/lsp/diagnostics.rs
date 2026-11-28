use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{
    self, DiagnosticSeverity, DiagnosticTag, NumberOrString, Position, Range, Url,
};

use codespan_reporting::files::Files;

use nera_syntax::error::{Diagnostic as NeraDiagnostic, Severity as NeraSeverity};
use nera_syntax::MultiSourceMap;
use nera_syntax::source_map::source_fingerprint;

use super::types::FileDiagnostic;

pub(crate) type DiagnosticMap = HashMap<Url, Vec<lsp_types::Diagnostic>>;

#[derive(Debug, Default)]
pub(crate) struct SourceDiagnostics {
    pub(crate) reports: HashMap<Url, Vec<SourceDiagnostic>>,
    pub(crate) reads: HashMap<Url, Option<u64>>,
    pub(crate) full_only: HashMap<Url, Vec<SourceDiagnostic>>,
    revision: u64,
}

impl SourceDiagnostics {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record_includes(&mut self, map: &MultiSourceMap, root: &Path) {
        for id in 1..map.segment_count() {
            if let Some((uri, hash)) = map.segment_filename(id).and_then(|name| diagnostic_uri(name, root))
                .zip(map.segment_fingerprint(id))
            {
                self.reads.insert(uri, Some(hash));
            }
        }
    }

    pub(crate) fn record_missing(&mut self, paths: &[PathBuf], root: &Path) {
        for uri in paths.iter().filter_map(|path| diagnostic_uri(&path.to_string_lossy(), root)) {
            self.reads.insert(uri, None);
        }
    }
}
pub(crate) type ModuleDiagnostics = HashMap<Url, SourceDiagnostics>;

#[derive(Debug)]
pub(crate) struct SourceDiagnostic {
    pub(crate) diagnostic: lsp_types::Diagnostic,
    pub(crate) source_hash: Option<u64>,
}

impl FileDiagnostic {
    pub(crate) fn record(self, reports: &mut SourceDiagnostics) {
        self.record_into(&mut reports.reports);
    }

    pub(crate) fn record_into(self, reports: &mut HashMap<Url, Vec<SourceDiagnostic>>) {
        reports.entry(self.uri).or_default().push(SourceDiagnostic {
            diagnostic: self.diagnostic,
            source_hash: Some(self.source_hash),
        });
    }
}

#[derive(Default)]
struct Snapshot {
    general: SourceDiagnostics,
    syntax: ModuleDiagnostics,
}

impl Snapshot {
    fn uris(&self) -> impl Iterator<Item = &Url> {
        self.general.reports
            .keys()
            .chain(self.syntax.values().flat_map(|reports| reports.reports.keys().chain(reports.full_only.keys())))
    }
}

pub(crate) struct SavedHeaderCheck {
    pub(crate) full: Vec<PathBuf>,
    pub(crate) quick: Vec<Url>,
    pub(crate) updated: DiagnosticMap,
}

#[derive(Default)]
pub(crate) struct DiagnosticCache {
    by_input: HashMap<PathBuf, Snapshot>,
    quick: ModuleDiagnostics,
    open_sources: HashMap<Url, u64>,
    disk_reads: HashMap<Url, (u64, Option<u64>)>,
    revision: u64,
    edits: HashMap<Url, u64>,
    pub(crate) current: DiagnosticMap,
}

impl DiagnosticCache {
    pub(crate) fn set_buffer(&mut self, uri: Url, source: &str) -> DiagnosticMap {
        let hash = source_fingerprint(source);
        if self.open_sources.insert(uri.clone(), hash) == Some(hash) {
            return DiagnosticMap::new();
        }
        let previous = self.current.get(&uri).cloned().unwrap_or_default();
        let mut updated = self.refresh(HashSet::from([uri.clone()]));
        if updated[&uri] == previous {
            updated.clear();
        }
        updated
    }

    pub(crate) fn start_check(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    pub(crate) fn save_header(&mut self, uri: Url, source: &str) -> SavedHeaderCheck {
        let fingerprint = source_fingerprint(source);
        let affected = |reports: &SourceDiagnostics| reports.reads.contains_key(&uri);
        let full = self.by_input.iter()
            .filter(|(_, snapshot)| snapshot.syntax.iter().any(|(input, reports)| input != &uri && affected(reports)))
            .map(|(input, _)| input.clone())
            .collect();
        let quick = self.quick.iter()
            .filter(|(input, reports)| *input != &uri && affected(reports))
            .map(|(input, _)| input.clone())
            .collect();
        let revision = self.start_check();
        let mut refresh = HashSet::from([uri.clone()]);
        self.observe_reads(revision, [(uri, Some(fingerprint))], &mut refresh);
        SavedHeaderCheck { full, quick, updated: self.refresh(refresh) }
    }

    fn observe_reads(
        &mut self,
        revision: u64,
        reads: impl IntoIterator<Item = (Url, Option<u64>)>,
        refresh: &mut HashSet<Url>,
    ) {
        let mut changed = HashSet::new();
        for (uri, fingerprint) in reads {
            if let Some(&(newer, previous)) = self.disk_reads.get(&uri) {
                if newer > revision {
                    continue;
                }
                if previous != fingerprint {
                    refresh.insert(uri.clone());
                    changed.insert(uri.clone());
                }
            }
            self.disk_reads.insert(uri, (revision, fingerprint));
        }
        if !changed.is_empty() {
            // Changing an outer header can invalidate a report addressed to an inner header.
            let full = self.by_input.values().flat_map(|snapshot| {
                std::iter::once(&snapshot.general).chain(snapshot.syntax.values())
            });
            for reports in full.chain(self.quick.values()) {
                if changed.iter().any(|uri| reports.reads.contains_key(uri)) {
                    refresh.extend(reports.reports.keys().chain(reports.full_only.keys()).cloned());
                }
            }
        }
    }

    fn superseded(&self, reports: &SourceDiagnostics, revision: u64) -> bool {
        reports.reads.iter().any(|(uri, fingerprint)| {
            self.disk_reads.get(uri).is_some_and(|(newer, latest)| *newer > revision && latest != fingerprint)
        })
    }

    fn reads_are_current(&self, reports: &SourceDiagnostics) -> bool {
        reports.reads.iter().all(|(uri, fingerprint)| {
            self.disk_reads.get(uri).is_none_or(|(_, latest)| latest == fingerprint)
        })
    }

    pub(crate) fn pending_edit(&self, uri: &Url) -> Option<u64> {
        self.edits.get(uri).copied()
    }

    pub(crate) fn begin_edit(&mut self, uri: Url, generation: u64) {
        self.edits.insert(uri, generation);
    }

    pub(crate) fn needs_quick_check(&self, uri: &Url, generation: u64) -> bool {
        self.edits.get(uri) == Some(&generation)
    }

    pub(crate) fn replace_project(
        &mut self,
        input: PathBuf,
        general: SourceDiagnostics,
        syntax: ModuleDiagnostics,
        generation: Option<u64>,
        revision: u64,
    ) -> Option<DiagnosticMap> {
        if syntax.values().any(|reports| self.superseded(reports, revision)) {
            return None;
        }
        let snapshot = Snapshot { general, syntax };
        let mut refresh: HashSet<_> = snapshot.uris().cloned().collect();
        self.observe_reads(revision, snapshot.syntax.values().flat_map(|reports| {
            reports.reads.iter().map(|(uri, hash)| (uri.clone(), *hash))
        }), &mut refresh);
        // Only a module actually read by this snapshot supersedes its quick
        // diagnostics. Included headers were read from disk, not their buffers.
        for (uri, reports) in &snapshot.syntax {
            if self.reads_are_current(reports) && self.edits.get(uri).zip(generation).is_some_and(|(edit, generation)| *edit <= generation) {
                self.edits.remove(uri);
                if let Some(previous) = self.quick.remove(uri) {
                    refresh.extend(previous.reports.into_keys());
                    refresh.insert(uri.clone());
                }
            }
        }
        if let Some(previous) = self.by_input.insert(input, snapshot) {
            refresh.extend(previous.uris().cloned());
        }
        Some(self.refresh(refresh))
    }

    pub(crate) fn replace_full(
        &mut self,
        input: PathBuf,
        diagnostics: SourceDiagnostics,
        checked: Vec<Url>,
        generation: Option<u64>,
        revision: u64,
    ) -> Option<DiagnosticMap> {
        let syntax = checked
            .into_iter()
            .next()
            .map(|uri| (uri, diagnostics))
            .into_iter()
            .collect();
        self.replace_project(input, SourceDiagnostics::new(), syntax, generation, revision)
    }

    pub(crate) fn replace_quick(
        &mut self,
        input: Url,
        mut diagnostics: SourceDiagnostics,
        revision: u64,
    ) -> Option<DiagnosticMap> {
        if self.quick.get(&input).is_some_and(|last| last.revision > revision) {
            return Some(DiagnosticMap::new());
        }
        if self.superseded(&diagnostics, revision) {
            return None;
        }
        let mut refresh: HashSet<_> = diagnostics.reports.keys().cloned().collect();
        self.observe_reads(revision, diagnostics.reads.iter().map(|(uri, hash)| (uri.clone(), *hash)), &mut refresh);
        diagnostics.revision = revision;
        refresh.insert(input.clone());
        for snapshot in self.by_input.values() {
            if let Some(previous) = snapshot.syntax.get(&input) {
                refresh.extend(previous.reports.keys().cloned());
            }
        }
        if let Some(previous) = self.quick.insert(input, diagnostics) {
            refresh.extend(previous.reports.into_keys());
        }
        Some(self.refresh(refresh))
    }

    pub(crate) fn close_buffer(&mut self, uri: Url) -> DiagnosticMap {
        self.edits.remove(&uri);
        self.open_sources.remove(&uri);
        let mut refresh = HashSet::from([uri.clone()]);
        if let Some(previous) = self.quick.remove(&uri) {
            refresh.extend(previous.reports.into_keys());
        }
        for snapshot in self.by_input.values() {
            if let Some(previous) = snapshot.syntax.get(&uri) {
                refresh.extend(previous.reports.keys().cloned());
            }
        }
        self.refresh(refresh)
    }

    fn refresh(&mut self, uris: HashSet<Url>) -> DiagnosticMap {
        let mut updated: DiagnosticMap = uris.into_iter().map(|uri| (uri, Vec::new())).collect();
        let full = self.by_input.values().flat_map(|snapshot| {
            std::iter::once((&snapshot.general, true, true)).chain(snapshot.syntax.iter().map(|(input, reports)| {
                (reports, !self.quick.contains_key(input), false)
            }))
        });
        for (reports, show_syntax, cross_module) in full.chain(self.quick.values().map(|reports| (reports, true, false))) {
            if (reports.reports.is_empty() && reports.full_only.is_empty()) || !self.reads_are_current(reports) {
                continue;
            }
            let syntax = show_syntax.then_some(&reports.reports).into_iter().flatten();
            for (uri, diagnostics) in syntax.chain(&reports.full_only) {
                let Some(items) = updated.get_mut(uri) else { continue };
                let visible_hash = self.open_sources.get(uri).copied().map(Some).or_else(|| {
                    // Cross-module diagnostics retain their project scope, but not stale ranges.
                    self.disk_reads.get(uri).filter(|_| cross_module).map(|(_, hash)| *hash)
                });
                for report in diagnostics {
                    // A range mapped against another revision cannot underline the open text.
                    if visible_hash.zip(report.source_hash).is_some_and(|(visible, reported)| visible != Some(reported)) {
                        continue;
                    }
                    if !items.contains(&report.diagnostic) {
                        items.push(report.diagnostic.clone());
                    }
                }
            }
        }
        for (uri, items) in &updated {
            if items.is_empty() {
                self.current.remove(uri);
            } else {
                self.current.insert(uri.clone(), items.clone());
            }
        }
        updated
    }
}

pub(crate) fn diagnostic_uri(filename: &str, project_root: &Path) -> Option<Url> {
    let path = project_root.join(filename);
    if path.components().any(|part| part == std::path::Component::ParentDir) {
        let resolve = |path: &Path| {
            path.canonicalize().ok().or_else(|| {
                Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
            })
        };
        if let Some(physical) = resolve(&path) {
            let mut editor_path = PathBuf::new();
            for part in path.components() {
                if part == std::path::Component::ParentDir {
                    editor_path.pop();
                } else {
                    editor_path.push(part);
                }
            }
            // Keep a workspace alias used in editor messages, unless removing `..`
            // would change which file the filesystem resolves through a symlink.
            let uri_path = if resolve(&editor_path).as_ref() == Some(&physical) { editor_path } else { physical };
            return Url::from_file_path(uri_path).ok();
        }
    }
    Url::from_file_path(path).ok()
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
        source_hash: multi_sm.segment_fingerprint(file_id)?,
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
