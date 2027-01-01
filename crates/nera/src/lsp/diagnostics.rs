use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use tower_lsp::lsp_types::{
    self, DiagnosticSeverity, DiagnosticTag, NumberOrString, Position, Range, Url,
};

use codespan_reporting::files::Files;

use nera_syntax::error::{Diagnostic as NeraDiagnostic, Severity as NeraSeverity};
use nera_syntax::source_map::source_fingerprint;
use nera_syntax::MultiSourceMap;

use super::types::FileDiagnostic;

pub(crate) type DiagnosticMap = HashMap<Url, Vec<lsp_types::Diagnostic>>;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum ReadKey {
    Editor(Url),
    Location(PathBuf),
    Resolved(PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiskRead {
    fingerprint: Option<u64>,
    // A link can keep its name and location while its target changes.
    target: Option<PathBuf>,
}

#[derive(Debug)]
struct CrossModulePath {
    resolved: PathBuf,
    location: Option<PathBuf>,
}

#[derive(Debug, Default)]
pub(crate) struct SourceDiagnostics {
    pub(crate) reports: HashMap<Url, Vec<SourceDiagnostic>>,
    reads: HashMap<ReadKey, DiskRead>,
    cross_module_paths: HashMap<Url, CrossModulePath>,
    pub(crate) full_only: HashMap<Url, Vec<SourceDiagnostic>>,
    revision: u64,
}

impl SourceDiagnostics {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn record_cross_module_paths(&mut self) {
        self.cross_module_paths = self
            .reports
            .keys()
            .filter_map(|uri| {
                let path = uri.to_file_path().ok()?;
                let resolved = resolve_disk_path(&path).unwrap_or_else(|| path.clone());
                let location = link_location(&path);
                Some((uri.clone(), CrossModulePath { resolved, location }))
            })
            .collect();
    }

    pub(crate) fn record_read(&mut self, path: &Path, fingerprint: Option<u64>) {
        self.reads.extend(read_records(path, fingerprint));
    }

    pub(crate) fn record_includes(&mut self, map: &MultiSourceMap, root: &Path) {
        for id in 1..map.segment_count() {
            if let Some((filename, hash)) =
                map.segment_filename(id).zip(map.segment_fingerprint(id))
            {
                self.record_read(&root.join(filename), Some(hash));
            }
        }
    }

    pub(crate) fn record_missing(&mut self, paths: &[PathBuf], root: &Path) {
        for path in paths {
            self.record_read(&root.join(path), None);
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
        self.general.reports.keys().chain(
            self.syntax
                .values()
                .flat_map(|reports| reports.reports.keys().chain(reports.full_only.keys())),
        )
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
    disk_reads: HashMap<ReadKey, (u64, DiskRead)>,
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
        let path = uri.to_file_path().expect("save_header requires a file URL");
        let reads: Vec<_> = read_records(&path, Some(source_fingerprint(source))).collect();
        let affected = |reports: &SourceDiagnostics| {
            reads.iter().any(|(key, _)| reports.reads.contains_key(key))
        };
        let full = self
            .by_input
            .iter()
            .filter(|(_, snapshot)| {
                snapshot
                    .syntax
                    .iter()
                    .any(|(input, reports)| input != &uri && affected(reports))
            })
            .map(|(input, _)| input.clone())
            .collect();
        let quick = self
            .quick
            .iter()
            .filter(|(input, reports)| *input != &uri && affected(reports))
            .map(|(input, _)| input.clone())
            .collect();
        let revision = self.start_check();
        let mut refresh = HashSet::from([uri]);
        self.observe_reads(revision, reads, &mut refresh);
        SavedHeaderCheck {
            full,
            quick,
            updated: self.refresh(refresh),
        }
    }

    fn observe_reads(
        &mut self,
        revision: u64,
        reads: impl IntoIterator<Item = (ReadKey, DiskRead)>,
        refresh: &mut HashSet<Url>,
    ) {
        let mut changed = HashSet::new();
        for (key, read) in reads {
            if let Some((newer, previous)) = self.disk_reads.get(&key) {
                if *newer > revision {
                    continue;
                }
                if previous != &read {
                    changed.insert(key.clone());
                }
            }
            self.disk_reads.insert(key, (revision, read));
        }
        if !changed.is_empty() {
            // Changing an outer header can invalidate a report addressed to an inner header.
            let full = self
                .by_input
                .values()
                .flat_map(|snapshot| snapshot.syntax.values());
            for reports in full.chain(self.quick.values()) {
                if changed.iter().any(|key| reports.reads.contains_key(key)) {
                    refresh.extend(
                        reports
                            .reports
                            .keys()
                            .chain(reports.full_only.keys())
                            .cloned(),
                    );
                }
            }
            for snapshot in self.by_input.values() {
                refresh.extend(
                    snapshot
                        .general
                        .cross_module_paths
                        .iter()
                        .filter(|(uri, path)| {
                            changed.contains(&ReadKey::Editor((*uri).clone()))
                                || changed.contains(&ReadKey::Resolved(path.resolved.clone()))
                                || path.location.as_ref().is_some_and(|location| {
                                    changed.contains(&ReadKey::Location(location.clone()))
                                })
                        })
                        .map(|(uri, _)| uri.clone()),
                );
            }
        }
    }

    fn superseded(&self, reports: &SourceDiagnostics, revision: u64) -> bool {
        reports.reads.iter().any(|(key, read)| {
            self.disk_reads
                .get(key)
                .is_some_and(|(newer, latest)| *newer > revision && latest != read)
        })
    }

    fn reads_are_current(&self, reports: &SourceDiagnostics) -> bool {
        reports.reads.iter().all(|(key, read)| {
            self.disk_reads
                .get(key)
                .is_none_or(|(_, latest)| latest == read)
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
        if syntax
            .values()
            .any(|reports| self.superseded(reports, revision))
        {
            return None;
        }
        let snapshot = Snapshot { general, syntax };
        let mut refresh: HashSet<_> = snapshot.uris().cloned().collect();
        self.observe_reads(
            revision,
            snapshot.syntax.values().flat_map(|reports| {
                reports
                    .reads
                    .iter()
                    .map(|(key, read)| (key.clone(), read.clone()))
            }),
            &mut refresh,
        );
        // Only a module actually read by this snapshot supersedes its quick
        // diagnostics. Included headers were read from disk, not their buffers.
        for (uri, reports) in &snapshot.syntax {
            if self.reads_are_current(reports)
                && self
                    .edits
                    .get(uri)
                    .zip(generation)
                    .is_some_and(|(edit, generation)| *edit <= generation)
            {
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
        self.replace_project(
            input,
            SourceDiagnostics::new(),
            syntax,
            generation,
            revision,
        )
    }

    pub(crate) fn replace_quick(
        &mut self,
        input: Url,
        mut diagnostics: SourceDiagnostics,
        revision: u64,
    ) -> Option<DiagnosticMap> {
        if self
            .quick
            .get(&input)
            .is_some_and(|last| last.revision > revision)
        {
            return Some(DiagnosticMap::new());
        }
        if self.superseded(&diagnostics, revision) {
            return None;
        }
        let mut refresh: HashSet<_> = diagnostics.reports.keys().cloned().collect();
        self.observe_reads(
            revision,
            diagnostics
                .reads
                .iter()
                .map(|(key, read)| (key.clone(), read.clone())),
            &mut refresh,
        );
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
            std::iter::once((&snapshot.general, true)).chain(
                snapshot
                    .syntax
                    .iter()
                    .map(|(input, reports)| (reports, !self.quick.contains_key(input))),
            )
        });
        for (reports, show_syntax) in full.chain(self.quick.values().map(|reports| (reports, true)))
        {
            if (reports.reports.is_empty() && reports.full_only.is_empty())
                || !self.reads_are_current(reports)
            {
                continue;
            }
            let syntax = show_syntax
                .then_some(&reports.reports)
                .into_iter()
                .flatten();
            for (uri, diagnostics) in syntax.chain(&reports.full_only) {
                let Some(items) = updated.get_mut(uri) else {
                    continue;
                };
                let visible_hash = self.open_sources.get(uri).copied().map(Some).or_else(|| {
                    // Cross-module diagnostics retain their project scope, but not stale ranges.
                    let path = reports.cross_module_paths.get(uri)?;
                    let retargeted = |key: ReadKey| {
                        self.disk_reads
                            .get(&key)
                            .is_some_and(|(_, read)| read.target.as_ref() != Some(&path.resolved))
                    };
                    if retargeted(ReadKey::Editor(uri.clone()))
                        || path
                            .location
                            .as_ref()
                            .is_some_and(|location| retargeted(ReadKey::Location(location.clone())))
                    {
                        return Some(None);
                    }
                    self.disk_reads
                        .get(&ReadKey::Resolved(path.resolved.clone()))
                        .map(|(_, read)| read.fingerprint)
                });
                for report in diagnostics {
                    // A range mapped against another revision cannot underline the open text.
                    if visible_hash
                        .zip(report.source_hash)
                        .is_some_and(|(visible, reported)| visible != Some(reported))
                    {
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

// Resolve the existing prefix so a missing include can match a save that creates it.
fn resolve_disk_path(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            resolved.extend(suffix.into_iter().rev());
            return Some(resolved);
        }
        suffix.push(ancestor.file_name()?);
    }
    None
}

// Resolve workspace aliases without following the final link to its target.
fn link_location(path: &Path) -> Option<PathBuf> {
    Some(resolve_disk_path(path.parent()?)?.join(path.file_name()?))
}

fn editor_uri(path: &Path, resolved: Option<&Path>) -> Option<Url> {
    if let Some(physical) = resolved.filter(|_| has_parent_component(path)) {
        let mut editor_path = PathBuf::new();
        for part in path.components() {
            if part == std::path::Component::ParentDir {
                editor_path.pop();
            } else {
                editor_path.push(part);
            }
        }
        // Keep the workspace alias unless removing `..` would change the file read.
        let uri_path = if resolve_disk_path(&editor_path).as_deref() == Some(physical) {
            &editor_path
        } else {
            physical
        };
        return Url::from_file_path(uri_path).ok();
    }
    Url::from_file_path(path).ok()
}

fn read_records(
    path: &Path,
    fingerprint: Option<u64>,
) -> impl Iterator<Item = (ReadKey, DiskRead)> {
    let resolved = resolve_disk_path(path);
    let uri = editor_uri(path, resolved.as_deref());
    let target = resolved.unwrap_or_else(|| path.to_path_buf());
    let binding = DiskRead {
        fingerprint,
        target: Some(target.clone()),
    };
    [
        uri.map(|uri| (ReadKey::Editor(uri), binding.clone())),
        link_location(path).map(|location| (ReadKey::Location(location), binding)),
        Some((
            ReadKey::Resolved(target),
            DiskRead {
                fingerprint,
                target: None,
            },
        )),
    ]
    .into_iter()
    .flatten()
}

fn has_parent_component(path: &Path) -> bool {
    path.components()
        .any(|part| part == std::path::Component::ParentDir)
}

pub(crate) fn diagnostic_uri(filename: &str, project_root: &Path) -> Option<Url> {
    let path = project_root.join(filename);
    let resolved = has_parent_component(&path)
        .then(|| resolve_disk_path(&path))
        .flatten();
    editor_uri(&path, resolved.as_deref())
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
