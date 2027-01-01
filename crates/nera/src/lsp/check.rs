use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tower_lsp::lsp_types::{self, DiagnosticSeverity, Range, Url};

use nera_syntax::ast::AtomId;
use nera_syntax::error::Diagnostic as NeraDiagnostic;
use nera_syntax::lexer::Lexer;
use nera_syntax::parser::Parser;
use nera_syntax::preproc::{FileSegment, Preprocessor};
use nera_syntax::semantic_tokens as sem;
use nera_syntax::MultiSourceMap;

use nera_ir::{lower::IrBuilder, validate::UnresolvedKind};

use string_interner::{DefaultStringInterner, Symbol};

use crate::{
    discover_files, discover_project_inputs, find_stdlib_dir, glob_erl_files, load_project_toml,
    BuildOpts, SourceInput, EMBEDDED_STDLIB,
};

use super::diagnostics::{
    convert_diagnostic, ModuleDiagnostics, SourceDiagnostic, SourceDiagnostics,
};
use super::source_map::span_to_lsp_range;
use super::types::{
    DefinitionLocation, FunKey, ParseCacheEntry, ParsedModuleCache, ProjectIndex, TypeKey,
};
use super::util::span_text;
use super::ProjectIncludes;

#[cfg(test)]
use super::diagnostics::DiagnosticMap;

/// Compute a fast hash of a source string for cache comparison.
fn hash_source(
    source: &str,
    segments: &[FileSegment],
    tokens: &nera_syntax::preproc::PreprocessedTokens,
) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    for seg in segments {
        (seg.start, seg.end, &seg.filename).hash(&mut hasher);
    }
    tokens.hash_expansions(&mut hasher);
    hasher.finish()
}

pub(crate) struct ProjectCheck {
    pub(crate) diagnostics: SourceDiagnostics,
    pub(crate) syntax_by_module: ModuleDiagnostics,
    pub(crate) index: ProjectIndex,
    pub(crate) modules: Vec<ParsedModuleCache>,
    pub(crate) includes: ProjectIncludes,
    #[cfg(test)]
    registry: crate::app_registry::AppRegistry,
}

fn project_options(root: &Path) -> Result<BuildOpts, Box<dyn std::error::Error>> {
    let config = root.join("nera.toml");
    if config.is_file() {
        // The CLI falls back to defaults on invalid settings. A failed editor
        // recheck must not replace results as though it checked a clean project.
        load_project_toml(&config)?;
    }
    BuildOpts::resolve(
        vec![],
        vec![],
        vec![],
        vec![],
        None,
        None,
        false,
        false,
        false,
        false,
        None,
        None,
        false,
        Some(root),
    )
}

pub(super) fn discover_project_includes(root: &Path) -> Option<ProjectIncludes> {
    let opts = project_options(root).ok()?;
    let (_, paths, registry) = discover_project_inputs(&opts, false).ok()?;
    Some(ProjectIncludes::new(paths, &registry))
}

#[cfg(test)]
type CheckResult = (
    DiagnosticMap,
    Vec<Url>,
    ProjectIndex,
    Vec<ParsedModuleCache>,
    Option<crate::app_registry::AppRegistry>,
);

#[cfg(test)]
pub(crate) fn check_for_lsp(
    root_path: &Path,
    parse_cache: &Mutex<HashMap<PathBuf, ParseCacheEntry>>,
    persistent_interner: &Mutex<DefaultStringInterner>,
) -> CheckResult {
    let Some(result) =
        check_project_sources(root_path, parse_cache, persistent_interner, &HashMap::new())
    else {
        return Default::default();
    };
    let mut diagnostics = result.diagnostics;
    let mut checked = Vec::new();
    for (module, reports) in result.syntax_by_module {
        checked.push(module);
        for (uri, items) in reports.reports.into_iter().chain(reports.full_only) {
            diagnostics.reports.entry(uri).or_default().extend(items);
        }
    }
    let mut combined = diagnostics.reports;
    for (uri, items) in diagnostics.full_only {
        combined.entry(uri).or_default().extend(items);
    }
    let diagnostics = combined
        .into_iter()
        .map(|(uri, reports)| {
            (
                uri,
                reports
                    .into_iter()
                    .map(|report| report.diagnostic)
                    .collect(),
            )
        })
        .collect();
    (
        diagnostics,
        checked,
        result.index,
        result.modules,
        Some(result.registry),
    )
}

pub(crate) fn check_project_sources(
    root_path: &Path,
    parse_cache: &Mutex<HashMap<PathBuf, ParseCacheEntry>>,
    persistent_interner: &Mutex<DefaultStringInterner>,
    open_sources: &HashMap<Url, String>,
) -> Option<ProjectCheck> {
    let mut diagnostics = SourceDiagnostics::new();
    let mut syntax_by_module = ModuleDiagnostics::new();
    let mut project_index = ProjectIndex::default();
    let mut parsed_module_caches = Vec::new();

    let discovery = project_options(root_path).and_then(|opts| {
        let (files, includes, registry) = discover_files(&opts)?;
        Ok((opts, files, includes, registry))
    });
    let (opts, erl_files, include_paths, app_registry) = match discovery {
        Ok(result) => result,
        Err(error) => {
            eprintln!("LSP: cannot check project: {error}");
            return None;
        }
    };
    eprintln!(
        "LSP: discovered {} source files, {} include paths, {} apps",
        erl_files.len(),
        include_paths.len(),
        app_registry.len()
    );

    let includes = ProjectIncludes::new(include_paths, &app_registry);

    // Convert to SourceInput
    let mut sources: Vec<SourceInput> = erl_files.into_iter().map(SourceInput::File).collect();

    let mut using_embedded_stdlib = false;

    // Auto-include stdlib
    if !opts.no_stdlib {
        let user_modules: std::collections::HashSet<String> =
            sources.iter().map(|s| s.module_name()).collect();

        if let Some(stdlib_dir) = find_stdlib_dir() {
            let stdlib_files = glob_erl_files(&stdlib_dir).unwrap_or_default();
            let mut to_prepend = Vec::new();
            for sf in stdlib_files {
                let mod_name = sf
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !user_modules.contains(&mod_name) {
                    to_prepend.push(SourceInput::File(sf));
                }
            }
            to_prepend.extend(sources);
            sources = to_prepend;
        } else {
            using_embedded_stdlib = true;
            let mut to_prepend = Vec::new();
            for &(name, source) in EMBEDDED_STDLIB {
                if !user_modules.contains(name) {
                    to_prepend.push(SourceInput::Embedded {
                        name: name.to_string(),
                        source,
                    });
                }
            }
            to_prepend.extend(sources);
            sources = to_prepend;
        }
    }

    // Phase 1: Parse all modules (with incremental cache)
    //
    // Use a persistent interner so that AtomId values in cached ASTs remain
    // valid across checks.  For each source file we read + preprocess to get
    // the combined source, hash it, and check the parse cache.  On a cache
    // hit we skip parsing entirely.
    //
    // The interner is cloned out of its Mutex here and written back after the
    // loop (at the end of Phase 1).  This is intentional: Parser::with_preprocessed
    // takes ownership of the interner, so we cannot hold the mutex during
    // parsing.  The cost of the clone is modest for typical projects (a few
    // hundred interned atoms) and avoids blocking atom-name reads during the
    // parse loop.
    let mut shared_interner = persistent_interner.lock().unwrap().clone();
    let mut parsed_modules: Vec<(String, bool, nera_syntax::ast::Module, MultiSourceMap)> =
        Vec::new();
    let mut module_macro_data: Vec<(
        Vec<nera_syntax::preproc::MacroLocation>,
        std::collections::HashSet<String>,
    )> = Vec::new();
    // Snapshot the parse cache so the mutex is not held during I/O + parsing.
    // We clone the cache, work on the local copy, then merge back.
    let mut local_cache: HashMap<PathBuf, ParseCacheEntry> = {
        let guard = parse_cache.lock().unwrap();
        guard.clone()
    };
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    // Track which file paths are still present so we can prune stale entries.
    let mut seen_paths: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    for input in &sources {
        let abs_path = input.as_path().map(|p| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                root_path.join(p)
            }
        });

        let uri = abs_path
            .as_ref()
            .and_then(|path| Url::from_file_path(path).ok());
        let open_source = uri.as_ref().and_then(|uri| open_sources.get(uri));
        let diagnostics = match &uri {
            Some(uri) => syntax_by_module.entry(uri.clone()).or_default(),
            None => &mut diagnostics,
        };
        let source = match open_source.cloned().map_or_else(|| input.read_source(), Ok) {
            Ok(s) => s,
            Err(e) => {
                // Report file read errors as diagnostics
                if let Some(ref abs) = abs_path {
                    if let Ok(uri) = Url::from_file_path(abs) {
                        diagnostics
                            .reports
                            .entry(uri)
                            .or_default()
                            .push(SourceDiagnostic {
                                source_hash: None,
                                diagnostic: lsp_types::Diagnostic {
                                    range: Range::default(),
                                    severity: Some(DiagnosticSeverity::ERROR),
                                    source: Some("nera".to_string()),
                                    message: e.to_string(),
                                    ..Default::default()
                                },
                            });
                    }
                }
                continue;
            }
        };

        if let Some(path) = abs_path.as_deref().filter(|_| open_source.is_none()) {
            diagnostics.record_read(
                path,
                Some(nera_syntax::source_map::source_fingerprint(&source)),
            );
        }

        // Lex
        let tokens = match Lexer::lex_all(&source) {
            Ok(tokens) => tokens,
            Err(errs) => {
                let single_sm = MultiSourceMap::new(
                    source.clone(),
                    vec![nera_syntax::FileSegment {
                        start: 0,
                        end: source.len(),
                        filename: input.display_path(),
                    }],
                );
                for err in &errs {
                    let diag = NeraDiagnostic::from_parse_error(err);
                    if let Some(fd) = convert_diagnostic(&diag, &single_sm, root_path) {
                        fd.record(diagnostics);
                    }
                }
                continue;
            }
        };

        // Preprocess
        let preproc_path = match input.as_path() {
            Some(p) => p.to_path_buf(),
            None => PathBuf::from(input.display_path()),
        };
        let mut preproc = Preprocessor::new(&source, &preproc_path);
        includes.configure(&mut preproc);
        let processed = preproc.process(tokens);
        diagnostics.record_missing(preproc.missing_includes(), root_path);
        let (combined_source, segments, macro_locs, used_macros) = preproc.take_all();
        let processed_tokens = match processed {
            Ok(tokens) => tokens,
            Err(errs) => {
                let sm = MultiSourceMap::new(combined_source, segments);
                diagnostics.record_includes(&sm, root_path);
                for err in &errs {
                    let diag = NeraDiagnostic::from_parse_error(err);
                    if let Some(fd) = convert_diagnostic(&diag, &sm, root_path) {
                        fd.record(diagnostics);
                    }
                }
                continue;
            }
        };
        let source_hash = hash_source(&combined_source, &segments, &processed_tokens);

        // Cache key: absolute path (or synthetic path for embedded modules)
        let cache_key = abs_path
            .clone()
            .unwrap_or_else(|| PathBuf::from(input.display_path()));
        seen_paths.insert(cache_key.clone());

        // Check parse cache
        if let Some(entry) = local_cache.get(&cache_key) {
            if entry.source_hash == source_hash {
                // Cache hit — reuse parsed AST and source map.
                cache_hits += 1;
                diagnostics.record_includes(&entry.multi_source_map, root_path);
                for fd in &entry.parse_errors {
                    fd.clone().record(diagnostics);
                }
                parsed_modules.push((
                    entry.display_path.clone(),
                    entry.is_embedded,
                    entry.module.clone(),
                    entry.multi_source_map.clone(),
                ));
                module_macro_data.push((entry.macro_locations.clone(), entry.used_macros.clone()));
                continue;
            }
        }

        // Cache miss — parse fresh.
        cache_misses += 1;
        let multi_source_map = MultiSourceMap::new(combined_source.clone(), segments);
        diagnostics.record_includes(&multi_source_map, root_path);

        let mut parser =
            Parser::with_preprocessed(&combined_source, processed_tokens, shared_interner);
        let mut parse_result = parser.parse_module();
        parser.apply_parse_transforms(
            &mut parse_result.module,
            &nera_ir::bif_table::is_auto_import,
        );

        // Convert and report parse errors as diagnostics
        let mut parse_error_diags = Vec::new();
        for err in &parse_result.errors {
            let diag = NeraDiagnostic::from_parse_error(err);
            if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, root_path) {
                fd.clone().record(diagnostics);
                parse_error_diags.push(fd);
            }
        }

        shared_interner = parser.into_interner();

        // Store in cache
        local_cache.insert(
            cache_key,
            ParseCacheEntry {
                source_hash,
                display_path: input.display_path(),
                is_embedded: input.is_embedded(),
                module: parse_result.module.clone(),
                multi_source_map: multi_source_map.clone(),
                parse_errors: parse_error_diags,
                macro_locations: macro_locs.clone(),
                used_macros: used_macros.clone(),
            },
        );

        parsed_modules.push((
            input.display_path(),
            input.is_embedded(),
            parse_result.module,
            multi_source_map,
        ));
        module_macro_data.push((macro_locs, used_macros));
    }

    // Prune stale entries from the local snapshot, then merge back.
    // Checks are serialized by check_lock in lsp/mod.rs, so no risk of lost
    // updates.  The snapshot-merge pattern minimises lock duration in case
    // serialization is relaxed in the future.
    local_cache.retain(|path, _| seen_paths.contains(path));
    {
        let mut cache_guard = parse_cache.lock().unwrap();
        *cache_guard = local_cache;
    }

    eprintln!(
        "LSP: parse cache: {} hits, {} misses",
        cache_hits, cache_misses
    );

    // Persist the interner for future checks.
    {
        let mut interner_guard = persistent_interner.lock().unwrap();
        *interner_guard = shared_interner.clone();
    }

    // Build atom table
    let mut atom_table: HashMap<u32, String> = HashMap::new();
    let mut true_atom_id = None;
    let mut false_atom_id = None;
    let mut self_atom_id = None;
    for (sym, s) in shared_interner.into_iter() {
        let id = sym.to_usize() as u32;
        if s == "true" {
            true_atom_id = Some(id);
        } else if s == "false" {
            false_atom_id = Some(id);
        } else if s == "self" {
            self_atom_id = Some(id);
        }
        atom_table.entry(id).or_insert_with(|| s.to_string());
    }

    let next_id = atom_table.keys().max().map(|m| m + 1).unwrap_or(0);
    let true_id = true_atom_id.unwrap_or_else(|| {
        atom_table.insert(next_id, "true".to_string());
        next_id
    });
    let false_id = false_atom_id.unwrap_or_else(|| {
        let id = if true_atom_id.is_none() {
            next_id + 1
        } else {
            next_id
        };
        atom_table.insert(id, "false".to_string());
        id
    });
    let self_id = self_atom_id.unwrap_or_else(|| {
        let id = atom_table.keys().max().map(|m| m + 1).unwrap_or(0);
        atom_table.insert(id, "self".to_string());
        id
    });

    // Ensure well-known module atoms
    {
        let mut next = atom_table.keys().max().map(|m| m + 1).unwrap_or(0);
        for required in &["erlang", "io", "maps", "gen_tcp", "lists"] {
            if !atom_table.values().any(|v| v == required) {
                atom_table.insert(next, required.to_string());
                next += 1;
            }
        }
    }

    let mut atom_names: HashMap<AtomId, String> = atom_table
        .iter()
        .map(|(id, name)| (AtomId(*id), name.clone()))
        .collect();

    let stdlib_dir_canonical = if !opts.no_stdlib && !using_embedded_stdlib {
        find_stdlib_dir().and_then(|d| d.canonicalize().ok())
    } else {
        None
    };

    // Phase 2: Lower to IR + collect warnings
    //
    // Cross-module unused_record detection: records defined in .hrl files may
    // appear unused in one module but used in another that includes the same
    // header.  We defer such warnings and only emit them if no module uses the
    // record.
    use crate::cross_module_warnings as cmw;

    let mut ir_modules = Vec::new();
    let globally_used_records = cmw::collect_global_record_usage(
        &parsed_modules,
        &atom_names,
        stdlib_dir_canonical.as_deref(),
    );
    let mut all_deferred: Vec<cmw::DeferredRecordWarning> = Vec::new();

    // Cross-module unused_macro detection: same pattern as records.
    let globally_used_macros = {
        let macro_usage_data: Vec<(std::collections::HashSet<String>, bool, &str)> = parsed_modules
            .iter()
            .zip(module_macro_data.iter())
            .map(|((dp, emb, _, _), (_, used))| (used.clone(), *emb, dp.as_str()))
            .collect();
        cmw::collect_global_macro_usage(&macro_usage_data, stdlib_dir_canonical.as_deref())
    };
    let mut all_deferred_macros: Vec<cmw::DeferredMacroWarning> = Vec::new();

    for (mod_idx, (display_path, is_embedded, module, multi_sm)) in
        parsed_modules.iter().enumerate()
    {
        let reports = super::diagnostics::diagnostic_uri(display_path, root_path)
            .and_then(|uri| syntax_by_module.get_mut(&uri))
            .unwrap_or(&mut diagnostics);
        let is_stdlib =
            cmw::is_stdlib_module(display_path, *is_embedded, stdlib_dir_canonical.as_deref());

        if !is_stdlib {
            let combined_source = multi_sm.combined_source();
            let result = cmw::analyze_module_warnings(
                module,
                &atom_names,
                display_path,
                multi_sm,
                mod_idx,
                Some(combined_source),
            );
            for w in &result.immediate {
                if let Some(fd) = convert_diagnostic(w, multi_sm, root_path) {
                    fd.record_into(&mut reports.full_only);
                }
            }
            all_deferred.extend(result.deferred);

            // Unused macro analysis.
            let (macro_locs, used_macros) = &module_macro_data[mod_idx];
            let (macro_immediate, macro_deferred) =
                cmw::analyze_module_macro_warnings(macro_locs, used_macros, multi_sm, mod_idx);
            for w in &macro_immediate {
                if let Some(fd) = convert_diagnostic(w, multi_sm, root_path) {
                    fd.record_into(&mut reports.full_only);
                }
            }
            all_deferred_macros.extend(macro_deferred);
        }

        // Lower to IR
        let combined_sm = multi_sm.to_source_map(display_path);
        match IrBuilder::lower_module(
            module,
            AtomId(true_id),
            AtomId(false_id),
            AtomId(self_id),
            atom_names.clone(),
            Some(combined_sm),
        ) {
            Ok((ir_module, updated_atoms)) => {
                for (id, name) in &updated_atoms {
                    atom_table.entry(id.0).or_insert_with(|| name.clone());
                    atom_names.entry(*id).or_insert_with(|| name.clone());
                }
                ir_modules.push(ir_module);
            }
            Err(e) => {
                let diag = match e.span() {
                    Some(span) => NeraDiagnostic::error_at(e.to_string(), span),
                    None => NeraDiagnostic::error(format!("{}: {}", display_path, e)),
                };
                if let Some(fd) = convert_diagnostic(&diag, multi_sm, root_path) {
                    fd.record_into(&mut reports.full_only);
                }
                continue;
            }
        }
    }

    // Emit deferred .hrl unused_record warnings only for records that are
    // not used in ANY module across the project.
    for deferred in cmw::resolve_deferred_warnings(&all_deferred, &globally_used_records) {
        let (_, _, _, multi_sm) = &parsed_modules[deferred.module_idx];
        if let Some(fd) = convert_diagnostic(&deferred.warning, multi_sm, root_path) {
            fd.record(&mut diagnostics);
        }
    }
    // Emit deferred .hrl unused_macro warnings for macros not used in any module.
    for deferred in
        cmw::resolve_deferred_macro_warnings(&all_deferred_macros, &globally_used_macros)
    {
        let (_, _, _, multi_sm) = &parsed_modules[deferred.module_idx];
        if let Some(fd) = convert_diagnostic(&deferred.warning, multi_sm, root_path) {
            fd.record(&mut diagnostics);
        }
    }

    // Phase 3: Validate — check for unresolved remote calls
    {
        let unresolved = nera_ir::validate::check_unresolved_calls(&ir_modules, &atom_names);
        let module_sources: HashMap<String, (&nera_syntax::ast::Module, &MultiSourceMap)> =
            parsed_modules
                .iter()
                .filter_map(|(_, _, module, sm)| {
                    atom_names
                        .get(&module.name)
                        .map(|name| (name.clone(), (module, sm)))
                })
                .collect();

        for u in &unresolved {
            if opts.defer_undefined && u.arity().is_none() && u.kind != UnresolvedKind::NotExported
            {
                continue;
            }
            if let Some((ast_mod, multi_sm)) = module_sources.get(&u.caller_module) {
                if let Some(span) = u.source_span(ast_mod, &atom_names) {
                    let mut diag = crate::unresolved_call_diagnostic(u);
                    diag.span = Some(span);
                    if let Some(fd) = convert_diagnostic(&diag, multi_sm, root_path) {
                        fd.record(&mut diagnostics);
                    }
                }
            }
        }
    }

    // Build project index from parsed modules
    for (display_path, _is_embedded, module, multi_sm) in &parsed_modules {
        let module_name = atom_names.get(&module.name).cloned().unwrap_or_default();

        // Resolve file path
        let file_path = if Path::new(display_path).is_absolute() {
            PathBuf::from(display_path)
        } else {
            root_path.join(display_path)
        };

        project_index
            .modules
            .insert(module_name.clone(), file_path.clone());

        // Build a SourceMap for span→range conversion
        let sm = multi_sm.to_source_map(display_path);

        // Index functions
        for func in &module.functions {
            let func_name = atom_names
                .get(&AtomId(func.name.0))
                .cloned()
                .unwrap_or_else(|| {
                    let combined = multi_sm.combined_source();
                    span_text(combined, func.name_span).to_string()
                });
            let key = FunKey {
                module: module_name.clone(),
                function: func_name,
                arity: func.arity,
            };
            let loc = DefinitionLocation {
                file_path: file_path.clone(),
                range: span_to_lsp_range(func.name_span, &sm),
            };
            project_index.functions.entry(key).or_insert(loc);
        }

        // Index records
        for rec in &module.records {
            let rec_name = atom_names
                .get(&AtomId(rec.name.0))
                .cloned()
                .unwrap_or_else(|| {
                    // Fallback: extract from source text at the span.
                    // rec.span starts at the record name (e.g. "demo_state, {fields})")
                    let combined = multi_sm.combined_source();
                    let text = span_text(combined, rec.span);
                    let end = text.find([',', ' ', '{', '(', ')']).unwrap_or(text.len());
                    text[..end].to_string()
                });
            if !rec_name.is_empty() {
                let loc = DefinitionLocation {
                    file_path: file_path.clone(),
                    range: span_to_lsp_range(rec.span, &sm),
                };
                project_index.records.entry(rec_name).or_default().push(loc);
            }
        }

        // Index type definitions
        for td in &module.type_defs {
            let type_name = atom_names
                .get(&AtomId(td.name.0))
                .cloned()
                .unwrap_or_else(|| {
                    let combined = multi_sm.combined_source();
                    span_text(combined, td.name_span).to_string()
                });
            let key = TypeKey {
                module: module_name.clone(),
                type_name,
                arity: td.arity,
            };
            let loc = DefinitionLocation {
                file_path: file_path.clone(),
                range: span_to_lsp_range(td.name_span, &sm),
            };
            project_index.types.entry(key).or_insert(loc);
        }

        // Check for undefined type references (skip stdlib modules)
        let is_stdlib_mod = *_is_embedded
            || stdlib_dir_canonical
                .as_ref()
                .map(|sd| {
                    PathBuf::from(display_path)
                        .canonicalize()
                        .ok()
                        .map(|cp| cp.starts_with(sd))
                        .unwrap_or(false)
                })
                .unwrap_or(false);
        if !is_stdlib_mod {
            let combined = multi_sm.combined_source();
            let type_refs = sem::collect_type_references(combined);
            for type_ref in &type_refs {
                let resolved = match &type_ref.module {
                    Some(mod_name) => {
                        // Remote: check project_index.types for any arity
                        (0..=20).any(|a| {
                            project_index.types.contains_key(&TypeKey {
                                module: mod_name.clone(),
                                type_name: type_ref.name.clone(),
                                arity: a,
                            })
                        })
                    }
                    None => {
                        // Local: check built-in types or module type_defs
                        super::util::BUILTIN_TYPES.contains(&&*type_ref.name)
                            || module.type_defs.iter().any(|td| {
                                let td_name = atom_names
                                    .get(&nera_syntax::ast::AtomId(td.name.0))
                                    .map(|s| s.as_str())
                                    .unwrap_or_else(|| span_text(combined, td.name_span));
                                td_name == type_ref.name
                            })
                    }
                };
                if !resolved {
                    let msg = match &type_ref.module {
                        Some(mod_name) => {
                            format!("undefined type `{}:{}`", mod_name, type_ref.name)
                        }
                        None => format!("undefined type `{}`", type_ref.name),
                    };
                    let diag =
                        NeraDiagnostic::warning_at(&msg, type_ref.span).with_code("undefined_type");
                    if let Some(fd) = convert_diagnostic(&diag, multi_sm, root_path) {
                        if type_ref.module.is_some() {
                            fd.record(&mut diagnostics);
                        } else {
                            let reports = Url::from_file_path(&file_path)
                                .ok()
                                .and_then(|uri| syntax_by_module.get_mut(&uri))
                                .unwrap_or(&mut diagnostics);
                            fd.record_into(&mut reports.full_only);
                        }
                    }
                }
            }
        }

        // Cache parsed module for cross-file operations
        parsed_module_caches.push(ParsedModuleCache {
            module_name: module_name.clone(),
            file_path: file_path.clone(),
            module: module.clone(),
            source: multi_sm.combined_source().to_string(),
            source_map: sm,
        });
    }

    diagnostics.record_cross_module_paths();
    Some(ProjectCheck {
        diagnostics,
        syntax_by_module,
        index: project_index,
        modules: parsed_module_caches,
        includes,
        #[cfg(test)]
        registry: app_registry,
    })
}

fn configure_check_includes(
    preproc: &mut Preprocessor<'_>,
    root: &Path,
    includes: Option<&ProjectIncludes>,
) {
    if let Some(includes) = includes {
        includes.configure(preproc);
    } else if let Ok(opts) = project_options(root) {
        preproc.set_include_paths(opts.include_paths);
    }
}

pub(crate) struct SingleFileCheck {
    pub(crate) diagnostics: SourceDiagnostics,
    pub(crate) checked: Vec<Url>,
    /// Settings discovered for the file's folder, which stands in for a project root.
    pub(crate) includes: Option<ProjectIncludes>,
}

/// Check a single file when no project is found.
pub(crate) fn check_single_file(file_path: &Path, open_source: Option<String>) -> SingleFileCheck {
    let abs_path = if file_path.is_absolute() {
        file_path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(file_path)
    };
    // The folder stands in for a project root, so the file sees the selected
    // OTP installation's release and library headers, as `nera build` does.
    let includes = abs_path.parent().and_then(discover_project_includes);
    let (diagnostics, checked) = check_file_alone(&abs_path, open_source, includes.as_ref());
    SingleFileCheck {
        diagnostics,
        checked,
        includes,
    }
}

fn check_file_alone(
    abs_path: &Path,
    open_source: Option<String>,
    includes: Option<&ProjectIncludes>,
) -> (SourceDiagnostics, Vec<Url>) {
    let mut diagnostics = SourceDiagnostics::new();
    let mut checked_uris: Vec<Url> = Vec::new();

    let uri = match Url::from_file_path(abs_path) {
        Ok(u) => u,
        Err(_) => return (diagnostics, checked_uris),
    };
    checked_uris.push(uri.clone());

    let using_disk = open_source.is_none();
    let source = match open_source.map_or_else(|| std::fs::read_to_string(abs_path), Ok) {
        Ok(s) => s,
        Err(e) => {
            diagnostics
                .reports
                .entry(uri)
                .or_default()
                .push(SourceDiagnostic {
                    source_hash: None,
                    diagnostic: lsp_types::Diagnostic {
                        range: Range::default(),
                        severity: Some(DiagnosticSeverity::ERROR),
                        source: Some("nera".to_string()),
                        message: format!("cannot read file: {e}"),
                        ..Default::default()
                    },
                });
            return (diagnostics, checked_uris);
        }
    };

    if using_disk {
        diagnostics.record_read(
            abs_path,
            Some(nera_syntax::source_map::source_fingerprint(&source)),
        );
    }
    let display_path = abs_path.to_string_lossy().to_string();
    let project_root = abs_path.parent().unwrap_or(Path::new("/"));

    let single_sm = || {
        MultiSourceMap::new(
            source.clone(),
            vec![nera_syntax::FileSegment {
                start: 0,
                end: source.len(),
                filename: display_path.clone(),
            }],
        )
    };

    // Lex
    let tokens = match Lexer::lex_all(&source) {
        Ok(tokens) => tokens,
        Err(errs) => {
            let sm = single_sm();
            for err in &errs {
                let diag = NeraDiagnostic::from_parse_error(err);
                if let Some(fd) = convert_diagnostic(&diag, &sm, project_root) {
                    fd.record(&mut diagnostics);
                }
            }
            return (diagnostics, checked_uris);
        }
    };

    // Preprocess
    let mut preproc = Preprocessor::new(&source, abs_path);
    configure_check_includes(&mut preproc, project_root, includes);
    let processed = preproc.process(tokens);
    diagnostics.record_missing(preproc.missing_includes(), project_root);
    let (combined_source, segments) = preproc.take_combined_source_and_segments();
    let multi_source_map = MultiSourceMap::new(combined_source.clone(), segments);
    diagnostics.record_includes(&multi_source_map, project_root);
    let processed_tokens = match processed {
        Ok(tokens) => tokens,
        Err(errs) => {
            for err in &errs {
                let diag = NeraDiagnostic::from_parse_error(err);
                if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, project_root) {
                    fd.record(&mut diagnostics);
                }
            }
            return (diagnostics, checked_uris);
        }
    };

    // Parse — always produces a (possibly partial) module
    let shared_interner = DefaultStringInterner::default();
    let mut parser = Parser::with_preprocessed(&combined_source, processed_tokens, shared_interner);
    let mut parse_result = parser.parse_module();
    parser.apply_parse_transforms(
        &mut parse_result.module,
        &nera_ir::bif_table::is_auto_import,
    );

    // Report parse errors as diagnostics
    for err in &parse_result.errors {
        let diag = NeraDiagnostic::from_parse_error(err);
        if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, project_root) {
            fd.record(&mut diagnostics);
        }
    }

    let module = parse_result.module;

    // Warnings
    let interner = parser.into_interner();
    let atom_names: HashMap<AtomId, String> = interner
        .into_iter()
        .map(|(sym, s)| (AtomId(sym.to_usize() as u32), s.to_string()))
        .collect();

    let warnings = nera_ir::warnings::analyze_module_with_source(
        &module,
        &atom_names,
        Some(&display_path),
        Some(multi_source_map.combined_source()),
    );
    for w in &warnings {
        // In single-file mode we have no cross-module context, so suppress
        // unused_record warnings for records from included files — they may
        // be used by other modules that include the same header.
        if w.code.as_deref() == Some("unused_record") {
            if let Some(ref span) = w.span {
                let file_id = multi_source_map.file_id_for_offset(span.start);
                if file_id != 0 {
                    continue;
                }
            }
        }
        if let Some(fd) = convert_diagnostic(w, &multi_source_map, project_root) {
            fd.record(&mut diagnostics);
        }
    }

    (diagnostics, checked_uris)
}

/// Fast syntax check from an in-memory source buffer (lex + preprocess + parse).
///
/// Used by `did_change` for real-time feedback. Skips warnings and IR lowering
/// to stay fast. Returns only syntax errors.
pub(crate) fn check_single_file_from_source(
    uri: &Url,
    source: &str,
    includes: impl FnOnce() -> Option<ProjectIncludes>,
) -> SourceDiagnostics {
    let mut diagnostics = SourceDiagnostics::new();

    let file_path = uri
        .to_file_path()
        .unwrap_or_else(|_| PathBuf::from(uri.path()));
    let display_path = file_path.to_string_lossy().to_string();

    let discovered_root = file_path.parent().and_then(find_project_root_from);
    let project_root = discovered_root
        .as_deref()
        .unwrap_or_else(|| file_path.parent().unwrap_or(Path::new("/")));

    let single_sm = || {
        MultiSourceMap::new(
            source.to_string(),
            vec![nera_syntax::FileSegment {
                start: 0,
                end: source.len(),
                filename: display_path.clone(),
            }],
        )
    };

    // Lex
    let tokens = match Lexer::lex_all(source) {
        Ok(tokens) => tokens,
        Err(errs) => {
            let sm = single_sm();
            for err in &errs {
                let diag = NeraDiagnostic::from_parse_error(err);
                if let Some(fd) = convert_diagnostic(&diag, &sm, project_root) {
                    fd.record(&mut diagnostics);
                }
            }
            return diagnostics;
        }
    };

    let mut preproc = Preprocessor::new(source, &file_path);
    if preproc.needs_project_inputs(&tokens) {
        configure_check_includes(&mut preproc, project_root, includes().as_ref());
    }
    let processed = preproc.process(tokens);
    diagnostics.record_missing(preproc.missing_includes(), project_root);
    let (combined_source, segments) = preproc.take_combined_source_and_segments();
    let multi_source_map = MultiSourceMap::new(combined_source.clone(), segments);
    diagnostics.record_includes(&multi_source_map, project_root);
    let processed_tokens = match processed {
        Ok(tokens) => tokens,
        Err(errs) => {
            for err in &errs {
                let diag = NeraDiagnostic::from_parse_error(err);
                if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, project_root) {
                    fd.record(&mut diagnostics);
                }
            }
            return diagnostics;
        }
    };

    // Term files (.app, .app.src) contain a single Erlang term, not a module.
    // Parse them with parse_term() to avoid false "expected attribute" errors.
    let is_term_file = {
        let path = uri.as_str();
        path.ends_with(".app") || path.ends_with(".app.src")
    };

    let shared_interner = DefaultStringInterner::default();
    let mut parser = Parser::with_preprocessed(&combined_source, processed_tokens, shared_interner);

    if is_term_file {
        if let Err(err) = parser.parse_term() {
            let diag = NeraDiagnostic::from_parse_error(&err);
            if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, project_root) {
                fd.record(&mut diagnostics);
            }
        }
    } else {
        let parse_result = parser.parse_module();
        for err in &parse_result.errors {
            let diag = NeraDiagnostic::from_parse_error(err);
            if let Some(fd) = convert_diagnostic(&diag, &multi_source_map, project_root) {
                fd.record(&mut diagnostics);
            }
        }
    }

    diagnostics
}

/// Walk up from `start_dir` looking for a project root.
///
/// 1. First pass: look for `nera.toml` (explicit project configuration).
/// 2. Second pass: if the file sits inside a `src/` directory, treat its
///    parent as the project root (standard Erlang/OTP layout convention).
pub(crate) fn find_project_root_from(start_dir: &Path) -> Option<PathBuf> {
    // Pass 1: walk up looking for nera.toml
    let mut dir = start_dir.to_path_buf();
    loop {
        if dir.join("nera.toml").is_file() {
            return Some(dir);
        }
        if !dir.pop() {
            break;
        }
    }

    // Pass 2: convention — if file is inside a "src/" or "include/"
    // directory, treat its parent as the project root (standard Erlang
    // layout: project/src/*.erl, project/include/*.hrl)
    let mut dir = start_dir.to_path_buf();
    loop {
        if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
            if name == "src" || name == "include" {
                if let Some(parent) = dir.parent() {
                    return Some(parent.to_path_buf());
                }
            }
        }
        if !dir.pop() {
            break;
        }
    }

    // Pass 3: if start_dir itself contains a src/ subdirectory, treat it
    // as the project root.  This handles the workspace root case where the
    // IDE opens the project directory directly.
    if start_dir.join("src").is_dir() {
        return Some(start_dir.to_path_buf());
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_single_file(path: &Path, source: Option<String>) -> (SourceDiagnostics, Vec<Url>) {
        let result = super::check_single_file(path, source);
        (result.diagnostics, result.checked)
    }

    fn check_single_file_from_source(
        uri: &Url,
        source: &str,
        includes: Option<&ProjectIncludes>,
    ) -> SourceDiagnostics {
        super::check_single_file_from_source(uri, source, || {
            includes.cloned().or_else(|| {
                let path = uri.to_file_path().ok()?;
                discover_project_includes(&find_project_root_from(path.parent()?)?)
            })
        })
    }

    #[test]
    fn app_file_produces_no_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let uri = Url::from_file_path(tmp.path().join("myapp.app")).unwrap();
        let source = r#"{application, myapp, [{vsn, "1.0"}, {modules, []}]}."#;
        let diags = check_single_file_from_source(&uri, source, None);
        assert!(
            diags.reports.is_empty(),
            "expected no diagnostics for valid .app file, got: {:?}",
            diags
        );
    }

    #[test]
    fn app_src_file_produces_no_diagnostics() {
        let tmp = tempfile::tempdir().unwrap();
        let uri = Url::from_file_path(tmp.path().join("myapp.app.src")).unwrap();
        let source = "{application, myapp, [{description, \"test\"}, {vsn, \"0.1.0\"}]}.";
        let diags = check_single_file_from_source(&uri, source, None);
        assert!(
            diags.reports.is_empty(),
            "expected no diagnostics for valid .app.src file, got: {:?}",
            diags
        );
    }

    #[test]
    fn app_file_with_syntax_error_produces_diagnostic() {
        let tmp = tempfile::tempdir().unwrap();
        let uri = Url::from_file_path(tmp.path().join("broken.app")).unwrap();
        let source = "{application, myapp, [}";
        let diags = check_single_file_from_source(&uri, source, None);
        assert!(
            !diags.reports.is_empty(),
            "expected diagnostic for broken .app file"
        );
    }

    #[test]
    fn erl_file_still_uses_module_parsing() {
        let tmp = tempfile::tempdir().unwrap();
        let uri = Url::from_file_path(tmp.path().join("test.erl")).unwrap();
        // A bare term is not a valid .erl file — should produce diagnostics
        let source = "{application, myapp, []}.";
        let diags = check_single_file_from_source(&uri, source, None);
        assert!(
            !diags.reports.is_empty(),
            "expected diagnostics when parsing a term as .erl"
        );
    }

    /// A missing function should identify the target without treating its module as absent.
    #[test]
    fn project_check_reports_undefined_function_in_available_module() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        let module = root.join("src/path_filter.erl");
        std::fs::write(
            &module,
            "-module(path_filter).\n-export([matches/2, by_suffix/2]).\n\
             matches(Suffix, Path) -> lists:suffix(Suffix, Path).\n\
             by_suffix(Suffix, Paths) -> lists:has_suffix(Suffix, Paths).\n",
        )
        .unwrap();
        let (diagnostics, ..) = check_for_lsp(root, &Mutex::default(), &Mutex::default());
        let uri = Url::from_file_path(module).unwrap();
        let items = &diagnostics[&uri];
        assert_eq!(items.len(), 1, "{items:?}");
        assert_eq!(items[0].severity, Some(DiagnosticSeverity::ERROR));
        assert_eq!(items[0].range.start.line, 3);
        assert_eq!(
            items[0].message,
            "function `lists:has_suffix/2` is not defined"
        );
    }

    fn diagnostics_for_dispatch(
        source: &str,
        defer: bool,
        header: Option<&str>,
    ) -> Vec<lsp_types::Diagnostic> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("nera.toml"),
            format!("[project]\nname = \"dispatch\"\nsrc = [\"src\"]\ndefer_undefined = {defer}\n"),
        )
        .unwrap();
        let module = root.join("src/dispatch.erl");
        std::fs::write(&module, source).unwrap();
        if let Some(header) = header {
            std::fs::write(root.join("src/startup.hrl"), header).unwrap();
        }
        std::fs::write(
            root.join("src/job_queue.erl"),
            r#"-module(job_queue).
-export([deliver/1]).
deliver(Job) -> prepare(Job).
prepare(Job) -> io:format("Delivering ~p~n", [Job]).
"#,
        )
        .unwrap();
        let (mut diagnostics, ..) = check_for_lsp(root, &Mutex::default(), &Mutex::default());
        diagnostics
            .remove(&Url::from_file_path(module).unwrap())
            .unwrap_or_default()
    }

    fn diagnostic_sites(diagnostics: &[lsp_types::Diagnostic]) -> Vec<(Range, &str)> {
        let mut sites: Vec<_> = diagnostics
            .iter()
            .map(|d| (d.range, d.message.as_str()))
            .collect();
        sites.sort_unstable_by_key(|(range, _)| range.start);
        sites
    }

    fn range_of(source: &str, text: &str) -> Range {
        let (line, start) = source
            .lines()
            .enumerate()
            .find_map(|(line, content)| content.find(text).map(|start| (line as u32, start as u32)))
            .unwrap();
        Range::new(
            lsp_types::Position::new(line, start),
            lsp_types::Position::new(line, start + text.len() as u32),
        )
    }

    /// Regression: the diagnostic must use the emitted spawn's range, not a matching AST call.
    #[test]
    fn project_check_underlines_each_unresolved_spawn_at_its_own_site() {
        let source = r#"-module(dispatch).
-export([worker/0, direct/1, retry/1, enqueue/1, indirect/1, callback/1, callback_arity/1, valid/1, dynamic/2]).
-record(worker, {pid = spawn(job_queue, boot, [])}).
-define(START, spawn).
-define(RETRY(Args), ?START(job_queue, send_job, Args)).
worker() -> #worker{}.
direct(Job) -> job_queue:send_job(Job).
retry(Args) -> ?RETRY(Args).
enqueue(Args) -> {started, spawn(job_queue, send_job, Args)}.
indirect(Args) -> (begin spawn(job_queue, subscribe, Args), fun() -> ok end end)().
callback(Args) -> fun job_queue:(begin spawn(job_queue, register_driver, Args), deliver end)/1.
callback_arity(Args) -> fun job_queue:deliver/(begin spawn(job_queue, trace, Args), 1 end).
valid(Args) -> spawn(job_queue, deliver, Args).
dynamic(Function, Args) -> spawn(job_queue, Function, Args).
"#;
        let diagnostics = diagnostics_for_dispatch(source, false, None);
        let expected = [
            (
                "spawn(job_queue, boot, [])",
                "function `job_queue:boot` is not defined",
            ),
            (
                "job_queue:send_job(Job)",
                "function `job_queue:send_job/1` is not defined",
            ),
            (
                "spawn(job_queue, send_job, Args)",
                "function `job_queue:send_job` is not defined",
            ),
            (
                "spawn(job_queue, subscribe, Args)",
                "function `job_queue:subscribe` is not defined",
            ),
            (
                "spawn(job_queue, register_driver, Args)",
                "function `job_queue:register_driver` is not defined",
            ),
            (
                "spawn(job_queue, trace, Args)",
                "function `job_queue:trace` is not defined",
            ),
        ];
        assert_eq!(
            diagnostic_sites(&diagnostics),
            expected.map(|(call, message)| (range_of(source, call), message)),
        );
    }

    /// Regression: an explicit deferral applies to unresolved spawn targets, not private targets.
    #[test]
    fn project_check_defers_missing_spawn_targets_but_rejects_private_targets() {
        let source = r#"-module(dispatch).
-export([enqueue/1, forward/1, private/1, direct/1]).
enqueue(Args) -> spawn(job_queue, send_job, Args).
forward(Args) -> spawn(job_router, dispatch, Args).
private(Args) -> spawn(job_queue, prepare, Args).
direct(Job) -> job_queue:send_job(Job).
"#;
        let diagnostics = diagnostics_for_dispatch(source, true, None);
        assert_eq!(
            diagnostic_sites(&diagnostics),
            [
                (
                    range_of(source, "spawn(job_queue, prepare, Args)"),
                    "function `job_queue:prepare` is not exported\nexport `prepare` at the intended arity in module `job_queue` using `name/arity`",
                ),
                (
                    range_of(source, "job_queue:send_job(Job)"),
                    "function `job_queue:send_job/1` is not defined",
                ),
            ]
        );
    }

    /// Name-only macros must point to the invocation, not the local or included definition.
    #[test]
    fn project_check_underlines_local_and_included_spawn_alias_invocations() {
        let source = r#"-module(dispatch).
-include("startup.hrl").
-define(LOCAL, spawn).
-define(ROUTE(Expr), Expr).
-define(RELAY(Expr), ?ROUTE(Expr)).
-define(BOOT(Args), ?LOCAL(job_queue, boot, Args)).
-export([enqueue/1, retry/1, forward/1, route/1, relay/1, boot/1, valid/1]).
enqueue(Args) -> ?LOCAL(job_queue, enqueue, Args).
retry(Args) -> ?LOCAL(job_queue, retry, Args).
forward(Args) -> ?SHARED(job_queue, forward, Args).
route(Args) -> ?ROUTE(?LOCAL(job_queue, route, Args)).
relay(Args) -> ?RELAY(?SHARED(job_queue, relay, Args)).
boot(Args) -> ?BOOT(Args).
valid(Args) -> ?SHARED(job_queue, deliver, Args).
"#;
        let diagnostics =
            diagnostics_for_dispatch(source, false, Some("-define(SHARED, 'spawn').\n"));
        let expected = [
            (
                "?LOCAL(job_queue, enqueue, Args)",
                "function `job_queue:enqueue` is not defined",
            ),
            (
                "?LOCAL(job_queue, retry, Args)",
                "function `job_queue:retry` is not defined",
            ),
            (
                "?SHARED(job_queue, forward, Args)",
                "function `job_queue:forward` is not defined",
            ),
            (
                "?LOCAL(job_queue, route, Args)",
                "function `job_queue:route` is not defined",
            ),
            (
                "?SHARED(job_queue, relay, Args)",
                "function `job_queue:relay` is not defined",
            ),
        ];
        assert_eq!(
            diagnostic_sites(&diagnostics),
            expected.map(|(call, message)| (range_of(source, call), message)),
        );
    }

    #[test]
    fn project_check_reports_and_clears_header_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::create_dir(root.join("include")).unwrap();
        std::fs::write(
            root.join("nera.toml"),
            "[project]\nname = \"service\"\nsrc = [\"src\"]\ninclude = [\"include\"]\n",
        )
        .unwrap();
        let module = root.join("src/service.erl");
        let header = root.join("include/limits.hrl");
        std::fs::write(
            &module,
            "-module(service).\n-include(\"limits.hrl\").\n-export([timeout/0]).\ntimeout() -> ?MAX.\n",
        )
        .unwrap();
        std::fs::write(
            &header,
            "%% Timeout in seconds.\n\n-define(MAX, {\"é🌐\", 1.0e309}).\n",
        )
        .unwrap();

        let cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let (diagnostics, _, _, _, _) = check_for_lsp(root, &cache, &interner);
        let header_uri = Url::from_file_path(&header).unwrap();
        let header_diags = diagnostics
            .get(&header_uri)
            .expect("missing header diagnostic");
        assert_eq!(header_diags.len(), 1);
        assert!(header_diags[0].message.starts_with("illegal float"));
        assert_eq!(
            header_diags[0].range,
            Range::new(
                lsp_types::Position::new(2, 21),
                lsp_types::Position::new(2, 28),
            )
        );
        let module_uri = Url::from_file_path(module).unwrap();
        assert!(!diagnostics
            .get(&module_uri)
            .into_iter()
            .flatten()
            .any(|diag| diag.message.starts_with("illegal float")));

        std::fs::write(header, "%% Timeout in seconds.\n\n-define(MAX, 30.0).\n").unwrap();
        let (diagnostics, checked, _, _, _) = check_for_lsp(root, &cache, &interner);
        assert!(!diagnostics.contains_key(&header_uri));
        assert!(checked.contains(&module_uri));
    }

    #[test]
    fn live_module_check_routes_header_error_to_its_file() {
        let tmp = tempfile::tempdir().unwrap();
        let module_uri = Url::from_file_path(tmp.path().join("service.erl")).unwrap();
        std::fs::write(
            tmp.path().join("retries.hrl"),
            "%% Shared retry limits.\n\n-define(MAX, 16#XYZ).\n",
        )
        .unwrap();
        let source = "-module(service).\n-include(\"retries.hrl\").\n-export([retries/0]).\nretries() -> 3.\n";
        let diagnostics = check_single_file_from_source(&module_uri, source, None);
        let header = Url::from_file_path(tmp.path().join("retries.hrl")).unwrap();
        assert!(diagnostics.reports[&header][0]
            .diagnostic
            .message
            .starts_with("lexer error"));
        assert!(!diagnostics.reports.contains_key(&module_uri));
    }

    #[test]
    fn project_check_replays_cached_header_parser_error_on_its_uri() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("nera.toml"),
            "[project]\nname = \"service\"\nsrc = [\"src\"]\n",
        )
        .unwrap();
        let module = root.join("src/service.erl");
        let header = root.join("src/record.hrl");
        std::fs::write(module, "-module(service).\n-include(\"record.hrl\").\n").unwrap();
        std::fs::write(&header, "-record(service, {timeout = end}).\n").unwrap();
        let cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let (first, _, _, _, _) = check_for_lsp(root, &cache, &interner);
        let (second, _, _, _, _) = check_for_lsp(root, &cache, &interner);
        let uri = Url::from_file_path(header).unwrap();
        assert!(first[&uri]
            .iter()
            .any(|diag| diag.message.contains("unexpected token")));
        assert_eq!(second.get(&uri), first.get(&uri));
    }

    #[test]
    fn shared_header_diagnostics_follow_the_inputs_that_report_them() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let a = root.join("a.erl");
        let b = root.join("b.erl");
        let header = root.join("limits.hrl");
        std::fs::write(&header, "-define(MAX, 1.0e309).\n").unwrap();
        let header = Url::from_file_path(header).unwrap();
        let a_uri = Url::from_file_path(&a).unwrap();
        let b_uri = Url::from_file_path(&b).unwrap();
        let a_bad = "-module(a).\n-include(\"limits.hrl\").\n";
        let b_bad = "-module(b).\n-include(\"limits.hrl\").\n";
        std::fs::write(&a, a_bad).unwrap();
        std::fs::write(&b, b_bad).unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        for path in [&a, &b] {
            let (diagnostics, checked) = check_single_file(path, None);
            cache
                .replace_full(path.clone(), diagnostics, checked, None, 0)
                .unwrap();
        }
        assert_eq!(cache.current[&header].len(), 1);
        let a_clean = "-module(a).\n";
        cache
            .replace_quick(
                a_uri.clone(),
                check_single_file_from_source(&a_uri, a_clean, None),
                0,
            )
            .unwrap();
        assert_eq!(cache.current[&header].len(), 1);
        let b_clean = "-module(b).\n";
        let updated = cache
            .replace_quick(
                b_uri.clone(),
                check_single_file_from_source(&b_uri, b_clean, None),
                0,
            )
            .unwrap();
        assert!(updated[&header].is_empty());
        assert!(!cache.current.contains_key(&header));
        let updated = cache
            .replace_quick(
                a_uri.clone(),
                check_single_file_from_source(&a_uri, a_bad, None),
                0,
            )
            .unwrap();
        assert!(updated[&header][0].message.starts_with("illegal float"));
        std::fs::write(&a, a_clean).unwrap();
        let (diagnostics, checked) = check_single_file(&a, Some(a_clean.into()));
        cache.begin_edit(a_uri, 1);
        let updated = cache
            .replace_full(a, diagnostics, checked, Some(1), 0)
            .unwrap();
        assert!(updated[&header].is_empty());
        assert!(!cache.current.contains_key(&header));
    }

    #[test]
    fn project_quick_check_withdraws_only_its_module_and_preserves_header_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("src/nested")).unwrap();
        std::fs::write(
            root.join("nera.toml"),
            "[project]\nname = \"service\"\nsrc = [\"src\"]\n",
        )
        .unwrap();
        let header = root.join("src/limits.hrl");
        std::fs::write(&header, "-define(MAX, 1.0e309).\n").unwrap();
        let header_uri = Url::from_file_path(header).unwrap();
        let a = root.join("src/nested/a.erl");
        let b = root.join("src/nested/b.erl");
        let a_uri = Url::from_file_path(&a).unwrap();
        let b_uri = Url::from_file_path(&b).unwrap();
        let a_includes = "-module(a).\n-include(\"limits.hrl\").\n";
        std::fs::write(&a, a_includes).unwrap();
        std::fs::write(&b, "-module(b).\n-include(\"limits.hrl\").\n").unwrap();
        let parse_cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let sources = HashMap::new();
        let result = check_project_sources(root, &parse_cache, &interner, &sources).unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        cache
            .replace_project(
                root.into(),
                result.diagnostics,
                result.syntax_by_module,
                Some(1),
                0,
            )
            .unwrap();
        let quick = |uri, text| check_single_file_from_source(uri, text, None);
        assert!(quick(&a_uri, a_includes).reports[&header_uri][0]
            .diagnostic
            .message
            .starts_with("illegal float"));
        cache.begin_edit(a_uri.clone(), 2);
        cache
            .replace_quick(a_uri.clone(), quick(&a_uri, "-module(a).\n"), 0)
            .unwrap();
        assert!(cache.current[&header_uri][0]
            .message
            .starts_with("illegal float"));
        cache
            .replace_quick(b_uri.clone(), quick(&b_uri, "-module(b).\n"), 0)
            .unwrap();
        assert!(!cache.current.contains_key(&header_uri));

        cache.begin_edit(header_uri.clone(), 3);
        cache
            .replace_quick(
                header_uri.clone(),
                quick(&header_uri, "-define(MAX, 16#ZZ).\n"),
                0,
            )
            .unwrap();
        let snapshot = check_project_sources(root, &parse_cache, &interner, &sources).unwrap();
        cache
            .replace_project(
                root.into(),
                snapshot.diagnostics,
                snapshot.syntax_by_module,
                Some(1),
                0,
            )
            .unwrap();
        assert!(cache.needs_quick_check(&a_uri, 2));
        assert!(!cache.current[&header_uri]
            .iter()
            .any(|diag| diag.message.starts_with("illegal float")));
        assert!(cache.current[&header_uri]
            .iter()
            .any(|diag| diag.message.starts_with("lexer error")));
        cache.close_buffer(header_uri.clone());
        assert!(!cache.current.contains_key(&header_uri));
    }

    #[test]
    fn open_header_ranges_follow_the_visible_text_until_close() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("service.erl");
        let header = root.join("limits.hrl");
        let uri = Url::from_file_path(&header).unwrap();
        std::fs::write(&module, "-module(service).\n-include(\"limits.hrl\").\n").unwrap();
        std::fs::write(
            &header,
            "%% Timeout in seconds.\n\n-define(MAX, 1.0e309).\n",
        )
        .unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let (disk_reports, checked) = check_single_file(&module, None);
        cache
            .replace_full(module.clone(), disk_reports, checked, None, 0)
            .unwrap();

        let unsaved = "-define(MAX, 16#ZZ).\n";
        assert!(cache.set_buffer(uri.clone(), unsaved)[&uri].is_empty());
        let live = cache
            .replace_quick(
                uri.clone(),
                check_single_file_from_source(&uri, unsaved, None),
                0,
            )
            .unwrap();
        assert_eq!(live[&uri].len(), 1);
        assert!(live[&uri][0].message.starts_with("lexer error"));
        assert_eq!(live[&uri][0].range.start, lsp_types::Position::new(0, 13));
        let (disk_reports, checked) = check_single_file(&module, None);
        assert_eq!(
            cache
                .replace_full(module, disk_reports, checked, None, 0)
                .unwrap()[&uri],
            live[&uri]
        );
        let closed = cache.close_buffer(uri.clone());
        assert_eq!(closed[&uri].len(), 1);
        assert!(closed[&uri][0].message.starts_with("illegal float"));
        assert_eq!(closed[&uri][0].range.start, lsp_types::Position::new(2, 13));
    }

    #[test]
    fn standalone_disk_check_does_not_retire_an_unread_edit() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("service.erl");
        let header = root.join("limits.hrl");
        let module_uri = Url::from_file_path(&module).unwrap();
        let header_uri = Url::from_file_path(&header).unwrap();
        std::fs::write(&module, "-module(service).\n").unwrap();
        std::fs::write(&header, "-define(MAX, 1.0e309).\n").unwrap();
        let unsaved = "-module(service).\n-include(\"limits.hrl\").\n";
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        cache.begin_edit(module_uri.clone(), 1);
        cache
            .replace_quick(
                module_uri.clone(),
                check_single_file_from_source(&module_uri, unsaved, None),
                0,
            )
            .unwrap();
        let (reports, checked) = check_single_file(&module, None);
        cache
            .replace_full(module, reports, checked, None, 0)
            .unwrap();
        assert!(cache.needs_quick_check(&module_uri, 1));
        assert!(cache.current[&header_uri][0]
            .message
            .starts_with("illegal float"));
    }

    #[test]
    fn saved_nested_dependency_rechecks_its_owner_after_external_writes() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("service.erl");
        let outer = root.join("limits.hrl");
        let inner = root.join("timeouts.hrl");
        let outer_uri = Url::from_file_path(&outer).unwrap();
        let inner_uri = Url::from_file_path(&inner).unwrap();
        std::fs::write(&module, "-module(service).\n-include(\"limits.hrl\").\n").unwrap();
        std::fs::write(&outer, "-include(\"timeouts.hrl\").\n").unwrap();
        std::fs::write(&inner, "-define(MAX, 1.0e309).\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let recheck = |cache: &mut super::super::diagnostics::DiagnosticCache| {
            let revision = cache.start_check();
            let (reports, checked) = check_single_file(&module, None);
            cache
                .replace_full(module.clone(), reports, checked, None, revision)
                .unwrap()
        };
        let live = recheck(&mut cache);
        assert!(live[&inner_uri][0].message.starts_with("illegal float"));
        let clean = "-define(MAX, 30.0).\n";
        std::fs::write(&outer, clean).unwrap();
        let saved = cache.save_header(outer_uri.clone(), clean);
        assert_eq!(saved.full.as_slice(), std::slice::from_ref(&module));
        assert!(saved.updated[&inner_uri].is_empty());
        recheck(&mut cache);
        assert!(!cache.current.contains_key(&inner_uri));

        let restored = "-include(\"timeouts.hrl\").\n";
        std::fs::write(&outer, restored).unwrap();
        let saved = cache.save_header(outer_uri, restored);
        assert_eq!(saved.full.as_slice(), std::slice::from_ref(&module));
        assert!(recheck(&mut cache)[&inner_uri][0]
            .message
            .starts_with("illegal float"));
        cache.save_header(inner_uri.clone(), "-define(MAX, 1.0e309).\n");
        std::fs::write(&inner, "%% Generated timeout.\n-define(MAX, 16#ZZ).\n").unwrap();
        let updated = recheck(&mut cache);
        assert!(updated[&inner_uri][0].message.starts_with("lexer error"));
        assert_eq!(
            updated[&inner_uri][0].range.start,
            lsp_types::Position::new(1, 13)
        );
    }

    #[test]
    fn an_older_quick_check_cannot_replace_a_newer_check_of_the_same_edit() {
        let project = tempfile::tempdir().unwrap();
        let module = Url::from_file_path(project.path().join("service.erl")).unwrap();
        let header = project.path().join("limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        let source = "-module(service).\n-include(\"limits.hrl\").\n";
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        cache.begin_edit(module.clone(), 1);
        let slow = cache.start_check();
        let previous = check_single_file_from_source(&module, source, None);
        let latest = "%% Generated timeout.\n-define(MAX, 16#ZZ).\n";
        std::fs::write(&header, latest).unwrap();
        cache.save_header(header_uri.clone(), latest);
        let fast = cache.start_check();
        let current = check_single_file_from_source(&module, source, None);
        cache.replace_quick(module.clone(), current, fast).unwrap();
        assert!(cache
            .replace_quick(module, previous, slow)
            .unwrap()
            .is_empty());
        assert!(cache.current[&header_uri][0]
            .message
            .starts_with("lexer error"));
        assert_eq!(
            cache.current[&header_uri][0].range.start,
            lsp_types::Position::new(1, 13)
        );
    }

    #[test]
    fn first_full_check_rejects_a_dependency_saved_after_it_started() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let source = root.join("service.erl");
        let header = root.join("limits.hrl");
        let uri = Url::from_file_path(&header).unwrap();
        std::fs::write(
            &source,
            "-module(service).\n-define(PORT, end).\n-include(\"limits.hrl\").\n",
        )
        .unwrap();
        std::fs::write(&header, "-define(MAX, 30).\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let revision = cache.start_check();
        let (reports, checked) = check_single_file(&source, None);
        let broken = "-if(?PORT).\n-endif.\n";
        std::fs::write(header, broken).unwrap();
        assert!(cache.save_header(uri.clone(), broken).full.is_empty());
        assert!(cache
            .replace_full(source.clone(), reports, checked, None, revision)
            .is_none());
        let revision = cache.start_check();
        let (reports, checked) = check_single_file(&source, None);
        let updated = cache
            .replace_full(source, reports, checked, None, revision)
            .unwrap();
        assert!(updated[&uri][0].message.contains("unexpected token"));
    }

    #[test]
    fn observing_a_header_rewrite_preserves_an_unrelated_module_warning() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        let a = root.join("src/service.erl");
        let b = root.join("src/health.erl");
        let header = root.join("src/limits.hrl");
        let uri = Url::from_file_path(b.clone()).unwrap();
        let source = "-module(service).\n-include(\"limits.hrl\").\n";
        std::fs::write(&a, source).unwrap();
        std::fs::write(
            &b,
            "-module(health).\n-export([ping/0]).\nping() -> ok.\ninternal() -> ok.\n",
        )
        .unwrap();
        std::fs::write(&header, "-define(MAX, 30).\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let result = check_project_sources(
            root,
            &Mutex::new(HashMap::new()),
            &Mutex::new(DefaultStringInterner::default()),
            &HashMap::new(),
        )
        .unwrap();
        let revision = cache.start_check();
        cache
            .replace_project(
                root.into(),
                result.diagnostics,
                result.syntax_by_module,
                None,
                revision,
            )
            .unwrap();
        assert!(cache.current[&uri]
            .iter()
            .any(|report| report.message.contains("internal")));
        std::fs::write(&header, "-define(MAX, 1.0e309).\n").unwrap();
        let revision = cache.start_check();
        let reports =
            check_single_file_from_source(&Url::from_file_path(&a).unwrap(), source, None);
        let updated = cache
            .replace_quick(Url::from_file_path(a).unwrap(), reports, revision)
            .unwrap();
        assert!(!updated.contains_key(&uri));
        assert!(cache.current[&uri]
            .iter()
            .any(|report| report.message.contains("internal")));
    }

    #[test]
    fn standalone_full_check_keeps_the_header_report_from_typing() {
        let project = tempfile::tempdir().unwrap();
        let module = project.path().join("service.erl");
        let module_uri = Url::from_file_path(&module).unwrap();
        let header = project.path().join("include/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        let source = "-module(service).\n-include(\"limits.hrl\").\n";
        std::fs::create_dir(header.parent().unwrap()).unwrap();
        std::fs::write(&header, "%% Timeout in seconds.\n-define(MAX, 1.0e309).\n").unwrap();
        let quick = check_single_file_from_source(&module_uri, source, None);
        std::fs::write(&module, source).unwrap();
        let (full, _) = check_single_file(&module, None);
        let quick = &quick.reports[&header_uri][0].diagnostic;
        assert_eq!(quick.range.start, lsp_types::Position::new(1, 13));
        assert!(quick.message.starts_with("illegal float"));
        assert_eq!(full.reports.len(), 1);
        assert_eq!(&full.reports[&header_uri][0].diagnostic, quick);
    }

    #[test]
    fn project_recheck_replaces_a_closed_modules_saved_fingerprint() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        let module = src.join("service.erl");
        let uri = Url::from_file_path(&module).unwrap();
        let first = "-module(service).\n-export([timeout/0]).\ntimeout() -> unknown:duration().\n";
        let external = "-module(service).\n-export([timeout/0]).\n%% Timeout in milliseconds.\ntimeout() -> platform:default_timeout().\n";
        let parse_cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let recheck = |cache: &mut super::super::diagnostics::DiagnosticCache, open_sources: &_| {
            let revision = cache.start_check();
            let result =
                check_project_sources(root, &parse_cache, &interner, open_sources).unwrap();
            cache
                .replace_project(
                    root.into(),
                    result.diagnostics,
                    result.syntax_by_module,
                    None,
                    revision,
                )
                .unwrap();
        };
        std::fs::write(&module, first).unwrap();
        cache.set_buffer(uri.clone(), first);
        cache.save_header(uri.clone(), first);
        recheck(&mut cache, &HashMap::from([(uri.clone(), first.into())]));
        assert!(cache.current[&uri][0]
            .message
            .contains("unknown:duration/0"));
        cache.close_buffer(uri.clone());
        std::fs::write(&module, external).unwrap();
        recheck(&mut cache, &HashMap::new());
        let report = &cache.current[&uri][0];
        assert!(report.message.contains("platform:default_timeout/0"));
        assert_eq!(report.range.start, lsp_types::Position::new(3, 13));
    }

    #[test]
    fn saving_a_previously_missing_nested_header_rechecks_its_standalone_owner() {
        let project = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        for use_alias in [true, false] {
            // An editor can open the workspace through an alias but save a header by its real path.
            let dir = tempfile::tempdir_in(project.path()).unwrap();
            let source = dir.path().join("source");
            let workspace = dir.path().join("workspace");
            std::fs::create_dir(&source).unwrap();
            std::os::unix::fs::symlink(&source, &workspace).unwrap();
            let save_root = if use_alias { &workspace } else { &source };
            assert_nested_header_save(&workspace, save_root);
        }
        #[cfg(not(unix))]
        assert_nested_header_save(project.path(), project.path());
    }

    fn assert_nested_header_save(root: &Path, save_root: &Path) {
        let module = root.join("service.erl");
        let module_uri = Url::from_file_path(&module).unwrap();
        let outer = root.join("config/rules.hrl");
        let header = root.join("include/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        let save_uri = Url::from_file_path(save_root.join("include/limits.hrl")).unwrap();
        let module_text =
            "-module(service).\n-define(USE_LIMITS, true).\n-include(\"config/rules.hrl\").\n";
        std::fs::create_dir(outer.parent().unwrap()).unwrap();
        std::fs::create_dir(header.parent().unwrap()).unwrap();
        std::fs::write(&module, module_text).unwrap();
        std::fs::write(&outer, "-include(\"../include/limits.hrl\").\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let revision = cache.start_check();
        let (reports, checked) = check_single_file(&module, None);
        cache
            .replace_full(module.clone(), reports, checked, None, revision)
            .unwrap();
        let outer_uri = Url::from_file_path(&outer).unwrap();
        assert!(cache.current[&outer_uri][0]
            .message
            .contains("cannot read include file"));

        let text = "-if(?USE_LIMITS).\n-define(MAX, 1.0e309).\n-endif.\n";
        std::fs::write(&header, text).unwrap();
        let saved = cache.save_header(save_uri.clone(), text);
        assert_eq!(saved.full, std::slice::from_ref(&module));
        assert!(saved.updated[&outer_uri].is_empty());
        let (reports, checked) = check_single_file(&saved.full[0], None);
        let revision = cache.start_check();
        cache
            .replace_full(module.clone(), reports, checked, None, revision)
            .unwrap();
        assert!(!cache.current.contains_key(&module_uri));
        assert!(!cache.current.contains_key(&outer_uri));
        let report = &cache.current[&header_uri][0];
        assert!(report.message.starts_with("illegal float"));
        assert_eq!(report.range.start, lsp_types::Position::new(1, 13));

        cache.begin_edit(module_uri.clone(), 1);
        let revision = cache.start_check();
        let quick = || check_single_file_from_source(&module_uri, module_text, None);
        cache
            .replace_quick(module_uri.clone(), quick(), revision)
            .unwrap();
        let stale_quick = quick();
        let (stale_full, checked) = check_single_file(&module, None);
        let clean = "-define(MAX, 30.0).\n";
        std::fs::write(&header, clean).unwrap();
        let saved = cache.save_header(save_uri, clean);
        assert_eq!(saved.full, std::slice::from_ref(&module));
        assert_eq!(saved.quick, std::slice::from_ref(&module_uri));
        assert!(saved.updated[&header_uri].is_empty());
        assert!(!cache.current.contains_key(&header_uri));
        assert!(cache
            .replace_quick(module_uri, stale_quick, revision)
            .is_none());
        assert!(cache
            .replace_full(module, stale_full, checked, None, revision)
            .is_none());
    }

    #[cfg(unix)]
    #[test]
    fn saving_through_a_header_link_rechecks_the_module_when_its_target_appears() {
        for use_alias in [true, false] {
            let project = tempfile::tempdir().unwrap();
            let physical = project.path().join("source");
            let workspace = project.path().join("workspace");
            std::fs::create_dir(&physical).unwrap();
            std::os::unix::fs::symlink(&physical, &workspace).unwrap();
            let save_root = if use_alias { &workspace } else { &physical };
            assert_header_link_save(&workspace, save_root);
        }
    }

    #[cfg(unix)]
    fn assert_header_link_save(root: &Path, save_root: &Path) {
        let module = root.join("service.erl");
        let uri = Url::from_file_path(&module).unwrap();
        let outer = root.join("config/rules.hrl");
        let outer_uri = Url::from_file_path(&outer).unwrap();
        let header = root.join("headers/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        let save_uri = Url::from_file_path(save_root.join("headers/limits.hrl")).unwrap();
        let generated = root.join("generated/limits.hrl");
        std::fs::create_dir(outer.parent().unwrap()).unwrap();
        std::fs::create_dir(header.parent().unwrap()).unwrap();
        std::fs::create_dir(generated.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink("../generated/limits.hrl", &header).unwrap();
        let source =
            "-module(service).\n-define(USE_LIMITS, true).\n-include(\"config/rules.hrl\").\n";
        std::fs::write(&module, source).unwrap();
        std::fs::write(&outer, "-include(\"../headers/limits.hrl\").\n").unwrap();
        let quick = || check_single_file_from_source(&uri, source, None);
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let old = cache.start_check();
        let (reports, checked) = check_single_file(&module, None);
        cache
            .replace_full(module.clone(), reports, checked, None, old)
            .unwrap();
        cache.replace_quick(uri.clone(), quick(), old).unwrap();
        assert!(cache.current[&outer_uri][0]
            .message
            .starts_with("cannot read include file"));
        let stale_quick = quick();
        let (stale_full, checked) = check_single_file(&module, None);

        let text = "-if(?USE_LIMITS).\n-define(MAX, 1.0e309).\n-endif.\n";
        std::fs::write(&generated, text).unwrap();
        let saved = cache.save_header(save_uri, text);
        assert_eq!(saved.full, std::slice::from_ref(&module));
        assert_eq!(saved.quick, std::slice::from_ref(&uri));
        assert!(saved.updated[&outer_uri].is_empty());
        assert!(cache.replace_quick(uri.clone(), stale_quick, old).is_none());
        assert!(cache
            .replace_full(module, stale_full, checked, None, old)
            .is_none());
        let revision = cache.start_check();
        let updated = cache.replace_quick(uri.clone(), quick(), revision).unwrap();
        let report = &updated[&header_uri][0];
        assert!(report.message.starts_with("illegal float"));
        assert_eq!(report.range.start, lsp_types::Position::new(1, 13));
        assert!(!cache.current.contains_key(&outer_uri));
    }

    #[test]
    fn first_save_in_a_new_conventional_include_directory_rechecks_the_module() {
        let project = tempfile::tempdir().unwrap();
        let module = project.path().join("service.erl");
        let module_uri = Url::from_file_path(&module).unwrap();
        let header = project.path().join("include/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        std::fs::write(&module, "-module(service).\n-include(\"limits.hrl\").\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let revision = cache.start_check();
        let (reports, checked) = check_single_file(&module, None);
        cache
            .replace_full(module.clone(), reports, checked, None, revision)
            .unwrap();
        assert!(cache.current[&module_uri][0]
            .message
            .starts_with("cannot read include file"));
        std::fs::create_dir(header.parent().unwrap()).unwrap();
        let text = "%% Timeout in seconds.\n-define(MAX, 1.0e309).\n";
        std::fs::write(header, text).unwrap();
        let saved = cache.save_header(header_uri.clone(), text);
        assert_eq!(saved.full, std::slice::from_ref(&module));
        assert!(saved.updated[&module_uri].is_empty());
        let revision = cache.start_check();
        let (reports, checked) = check_single_file(&saved.full[0], None);
        cache
            .replace_full(module, reports, checked, None, revision)
            .unwrap();
        assert_eq!(
            cache.current[&header_uri][0].range.start,
            lsp_types::Position::new(1, 13)
        );
    }

    #[test]
    fn saving_an_earlier_include_moves_the_error_from_the_fallback() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("service.erl");
        let module_uri = Url::from_file_path(&module).unwrap();
        let fallback = root.join("include/limits.hrl");
        let fallback_uri = Url::from_file_path(&fallback).unwrap();
        let preferred = root.join("limits.hrl");
        let preferred_uri = Url::from_file_path(&preferred).unwrap();
        let source = "-module(service).\n-include(\"limits.hrl\").\n";
        std::fs::create_dir(fallback.parent().unwrap()).unwrap();
        std::fs::write(fallback, "-define(MAX, 1.0e309).\n").unwrap();
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        cache.begin_edit(module_uri.clone(), 1);
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&module_uri, source, None);
        cache
            .replace_quick(module_uri.clone(), reports, revision)
            .unwrap();
        assert!(cache.current[&fallback_uri][0]
            .message
            .starts_with("illegal float"));
        let text = "%% Timeout in milliseconds.\n-define(MAX, 16#XYZ).\n";
        std::fs::write(preferred, text).unwrap();
        let saved = cache.save_header(preferred_uri.clone(), text);
        assert_eq!(saved.quick, std::slice::from_ref(&module_uri));
        assert!(saved.updated[&fallback_uri].is_empty());
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&saved.quick[0], source, None);
        cache.replace_quick(module_uri, reports, revision).unwrap();
        let diagnostic = &cache.current[&preferred_uri][0];
        assert!(diagnostic.message.starts_with("lexer error"));
        assert_eq!(diagnostic.range.start, lsp_types::Position::new(1, 13));
    }

    #[test]
    fn saving_a_registered_library_header_moves_the_error_from_the_fallback() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::write(root.join("nera.toml"), "[project]\nname = \"service\"\n").unwrap();
        let uri = Url::from_file_path(root.join("src/service.erl")).unwrap();
        let preferred = root.join(".nera/deps/sample_app/include/limits.hrl");
        let fallback = root.join("include/sample_app/include/limits.hrl");
        let preferred_uri = Url::from_file_path(&preferred).unwrap();
        let fallback_uri = Url::from_file_path(&fallback).unwrap();
        std::fs::create_dir_all(preferred.parent().unwrap()).unwrap();
        std::fs::create_dir_all(fallback.parent().unwrap()).unwrap();
        std::fs::write(fallback, "-define(MAX, 1.0e309).\n").unwrap();
        let source = "-module(service).\n-include_lib(\"sample_app/include/limits.hrl\").\n";
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        let includes = discover_project_includes(root).unwrap();
        cache.begin_edit(uri.clone(), 1);
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&uri, source, Some(&includes));
        cache.replace_quick(uri.clone(), reports, revision).unwrap();
        assert!(cache.current[&fallback_uri][0]
            .message
            .starts_with("illegal float"));
        let text = "%% Timeout in milliseconds.\n-define(MAX, 16#XYZ).\n";
        std::fs::write(preferred, text).unwrap();
        let saved = cache.save_header(preferred_uri.clone(), text);
        assert_eq!(saved.quick, std::slice::from_ref(&uri));
        assert!(saved.updated[&fallback_uri].is_empty());
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&saved.quick[0], source, Some(&includes));
        cache.replace_quick(uri, reports, revision).unwrap();
        let diagnostic = &cache.current[&preferred_uri][0];
        assert!(diagnostic.message.starts_with("lexer error"));
        assert_eq!(diagnostic.range.start, lsp_types::Position::new(1, 13));
    }

    #[test]
    fn another_edit_discovers_headers_after_correcting_settings_without_a_saved_module() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("src/service.erl");
        let uri = Url::from_file_path(&module).unwrap();
        let header = root.join(".nera/deps/sample_app/include/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        let config = root.join("nera.toml");
        let source = "-module(service).\n-include_lib(\"sample_app/include/limits.hrl\").\n";
        std::fs::create_dir(module.parent().unwrap()).unwrap();
        std::fs::create_dir_all(header.parent().unwrap()).unwrap();
        std::fs::write(
            header,
            "%% Timeout in milliseconds.\n-define(MAX, 16#XYZ).\n",
        )
        .unwrap();
        std::fs::write(
            &config,
            "[project]\nname = \"service\"\nname = \"duplicate\"\n",
        )
        .unwrap();
        let cache = super::super::ProjectIncludeCache::default();
        let first = super::check_single_file_from_source(&uri, source, || cache.discover(root));
        assert!(first.reports[&uri][0]
            .diagnostic
            .message
            .starts_with("cannot read include file"));

        std::fs::write(config, "[project]\nname = \"service\"\n").unwrap();
        let edited = format!("{source}\n");
        let updated = super::check_single_file_from_source(&uri, &edited, || cache.discover(root));
        assert_eq!(updated.reports.len(), 1);
        let report = &updated.reports[&header_uri][0].diagnostic;
        assert!(report.message.starts_with("lexer error"));
        assert_eq!(report.range.start, lsp_types::Position::new(1, 13));
    }

    #[test]
    fn plain_parser_error_does_not_need_project_discovery() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        std::fs::write(root.join("nera.toml"), "[project]\nname = \"service\"\n").unwrap();
        let uri = Url::from_file_path(root.join("src/health.erl")).unwrap();
        let source =
            "-module(health).\n%% No -include required for the liveness check.\nready() -> end.\n";
        let result = super::check_single_file_from_source(&uri, source, || {
            panic!("plain syntax requested project discovery")
        });
        assert_eq!(result.reports.len(), 1);
        let report = &result.reports[&uri][0].diagnostic;
        assert!(report
            .message
            .starts_with("unexpected token: expected expression, found 'end'"));
        assert_eq!(report.range.start, lsp_types::Position::new(2, 11));
    }

    #[test]
    fn live_checks_reuse_discovery_until_full_discovery_refreshes_the_project() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("src/service.erl");
        let uri = Url::from_file_path(&module).unwrap();
        // Neither folder is the application's own `include`, which would win
        // over any configured path.
        let first = root.join("first/limits.hrl");
        let next = root.join("generated/limits.hrl");
        let config = root.join("nera.toml");
        let source = "-module(service).\n-include(\"limits.hrl\").\n";
        std::fs::create_dir(module.parent().unwrap()).unwrap();
        std::fs::write(module, source).unwrap();
        for header in [&first, &next] {
            std::fs::create_dir(header.parent().unwrap()).unwrap();
            std::fs::write(header, "-define(MAX, 1.0e309).\n").unwrap();
        }
        std::fs::write(
            &config,
            "[project]\nname = \"service\"\ninclude = [\"first\"]\n",
        )
        .unwrap();
        let cache = super::super::ProjectIncludeCache::default();
        let quick = |path: &Path| {
            let result =
                super::check_single_file_from_source(&uri, source, || cache.discover(root));
            let target = Url::from_file_path(path).unwrap();
            assert_eq!(result.reports.len(), 1);
            assert!(result.reports[&target][0]
                .diagnostic
                .message
                .starts_with("illegal float"));
        };
        quick(&first);
        std::fs::write(
            config,
            "[project]\nname = \"service\"\ninclude = [\"generated\"]\n",
        )
        .unwrap();
        quick(&first);
        let refreshed = check_project_sources(
            root,
            &Mutex::new(HashMap::new()),
            &Mutex::new(DefaultStringInterner::default()),
            &HashMap::new(),
        )
        .unwrap();
        cache.refresh(root.to_path_buf(), refreshed.includes);
        quick(&next);
    }

    #[test]
    fn cold_project_check_resolves_library_headers_and_tracks_missing_targets() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let module = root.join("src/service.erl");
        let uri = Url::from_file_path(&module).unwrap();
        let header = root.join(".nera/deps/sample_app/include/limits.hrl");
        let header_uri = Url::from_file_path(&header).unwrap();
        std::fs::create_dir(module.parent().unwrap()).unwrap();
        std::fs::create_dir_all(header.parent().unwrap()).unwrap();
        std::fs::write(root.join("nera.toml"), "[project]\nname = \"service\"\n").unwrap();
        let live = "-module(service).\n-include_lib(\"sample_app/include/limits.hrl\").\n";
        let mut cache = super::super::diagnostics::DiagnosticCache::default();
        cache.begin_edit(uri.clone(), 1);
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&uri, live, None);
        cache.replace_quick(uri.clone(), reports, revision).unwrap();
        assert!(cache.current[&uri][0]
            .message
            .starts_with("cannot read include file"));
        let text = "%% Timeout limit.\n-define(MAX, 16#XYZ).\n";
        std::fs::write(&header, text).unwrap();
        assert_eq!(
            cache.save_header(header_uri.clone(), text).quick,
            std::slice::from_ref(&uri)
        );
        let revision = cache.start_check();
        let reports = check_single_file_from_source(&uri, live, None);
        cache.replace_quick(uri.clone(), reports, revision).unwrap();
        assert!(!cache.current.contains_key(&uri));
        let report = &cache.current[&header_uri][0];
        assert!(report.message.starts_with("lexer error"));
        assert_eq!(report.range.start, lsp_types::Position::new(1, 13));
    }

    #[test]
    fn malformed_project_settings_do_not_produce_a_clean_check() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("tests")).unwrap();
        std::fs::write(root.join("tests/service.erl"), "-module(service).\n").unwrap();
        let config = root.join("nera.toml");
        std::fs::write(&config, "[project]\nname = \"service\"\n").unwrap();
        let parse_cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let sources = HashMap::new();
        assert!(check_project_sources(root, &parse_cache, &interner, &sources).is_some());
        std::fs::write(
            &config,
            "[project]\nname = \"service\"\nname = \"service_test\"\n",
        )
        .unwrap();
        assert!(check_project_sources(root, &parse_cache, &interner, &sources).is_none());
    }

    /// Cross-module: a record in a .hrl used by one .erl but not another
    /// should NOT produce an unused_record warning.
    #[test]
    fn hrl_record_used_in_another_module_no_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        // Add nera.toml so paths resolve absolutely via project root
        std::fs::write(
            root.join("nera.toml"),
            r#"
[project]
name = "test_cross_module"
src = ["src"]
"#,
        )
        .unwrap();

        // Header defines a record
        std::fs::write(
            src_dir.join("defs.hrl"),
            r#"
-record(my_rec, {field1, field2}).
"#,
        )
        .unwrap();

        // Module A includes the header but does NOT use the record
        std::fs::write(
            src_dir.join("mod_a.erl"),
            r#"
-module(mod_a).
-include("defs.hrl").
-export([hello/0]).
hello() -> ok.
"#,
        )
        .unwrap();

        // Module B includes the header and USES the record
        std::fs::write(
            src_dir.join("mod_b.erl"),
            r#"
-module(mod_b).
-include("defs.hrl").
-export([make/0]).
make() -> #my_rec{field1 = a, field2 = b}.
"#,
        )
        .unwrap();

        let cache = std::sync::Mutex::new(HashMap::new());
        let interner = std::sync::Mutex::new(string_interner::DefaultStringInterner::default());
        let (diagnostics, _checked, _index, _modules, _) = check_for_lsp(&root, &cache, &interner);

        // There should be no unused_record warnings anywhere
        for (uri, diags) in &diagnostics {
            for d in diags {
                assert!(
                    !d.message.contains("record") || !d.message.contains("unused"),
                    "unexpected unused_record warning in {}: {}",
                    uri,
                    d.message
                );
            }
        }
    }

    /// Cross-module: a record in a .hrl NOT used by ANY module should still
    /// produce a warning.
    #[test]
    fn hrl_record_unused_in_all_modules_warns() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        let src_dir = root.join("src");
        std::fs::create_dir_all(&src_dir).unwrap();

        // Add nera.toml so paths resolve absolutely via project root
        std::fs::write(
            root.join("nera.toml"),
            r#"
[project]
name = "test_dead_rec"
src = ["src"]
"#,
        )
        .unwrap();

        // Header defines a record
        std::fs::write(
            src_dir.join("defs.hrl"),
            r#"
-record(dead_rec, {x}).
"#,
        )
        .unwrap();

        // Module A includes the header but does NOT use the record
        std::fs::write(
            src_dir.join("mod_a.erl"),
            r#"
-module(mod_a).
-include("defs.hrl").
-export([hello/0]).
hello() -> ok.
"#,
        )
        .unwrap();

        let cache = std::sync::Mutex::new(HashMap::new());
        let interner = std::sync::Mutex::new(string_interner::DefaultStringInterner::default());
        let (diagnostics, _checked, _index, _modules, _) = check_for_lsp(&root, &cache, &interner);

        // There should be an unused_record warning for dead_rec
        let has_unused_rec_warning = diagnostics.values().any(|diags| {
            diags
                .iter()
                .any(|d| d.message.contains("'dead_rec'") && d.message.contains("unused"))
        });
        assert!(
            has_unused_rec_warning,
            "expected unused_record warning for 'dead_rec' not used in any module, diagnostics: {:?}",
            diagnostics.values().flat_map(|d| d.iter().map(|d| &d.message)).collect::<Vec<_>>()
        );
    }

    /// Cowlib's cow_hpack and cow_qpack include cow_hpack_common.hrl, which
    /// defines functions, before their own functions. The project check
    /// panicked on such modules, so the editor received no diagnostics.
    #[test]
    fn module_after_a_header_that_defines_functions_gets_its_warnings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/common.hrl"), "huffman(Bin) -> Bin.\n").unwrap();
        let module = root.join("src/codec.erl");
        std::fs::write(
            &module,
            "-module(codec).\n-export([decode/1]).\n-include(\"common.hrl\").\ndecode(Unused) -> huffman(<<>>).\n",
        )
        .unwrap();

        let cache = Mutex::new(HashMap::new());
        let interner = Mutex::new(DefaultStringInterner::default());
        let (diagnostics, ..) = check_for_lsp(root, &cache, &interner);
        let module_diags = diagnostics
            .get(&Url::from_file_path(&module).unwrap())
            .expect("no diagnostics for the module");
        assert!(
            module_diags
                .iter()
                .any(|d| d.message == "variable 'Unused' is unused" && d.range.start.line == 3),
            "missing the unused variable warning: {module_diags:?}",
        );
    }

    /// Cowlib's cow_hpack_dec_huffman_lookup.hrl defines a 4,096-clause
    /// function. Checking it overflowed the stack of the thread the server
    /// checks on, which aborted the whole server.
    #[test]
    fn module_with_a_4096_clause_function_is_checked_on_a_server_thread() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir(root.join("src")).unwrap();
        let mut source = String::from("-module(lookup).\n-export([lookup/1, run/1]).\n");
        for state in 0..4096 {
            let end = if state == 4095 { '.' } else { ';' };
            source.push_str(&format!("lookup({state}) -> {{ok, {}}}{end}\n", state + 1));
        }
        source.push_str("run(Unused) -> lookup(0).\n");
        let module = root.join("src/lookup.erl");
        std::fs::write(&module, source).unwrap();

        // Tokio's blocking threads, which run the server's checks, get
        // Rust's default 2 MiB stack.
        let diagnostics = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let cache = Mutex::new(HashMap::new());
                let interner = Mutex::new(DefaultStringInterner::default());
                check_for_lsp(&root, &cache, &interner).0
            })
            .unwrap()
            .join()
            .unwrap();
        let module_diags = diagnostics
            .get(&Url::from_file_path(&module).unwrap())
            .expect("no diagnostics for the module");
        assert!(
            module_diags
                .iter()
                .any(|d| d.message == "variable 'Unused' is unused" && d.range.start.line == 4098),
            "missing the unused variable warning: {module_diags:?}",
        );
    }

    /// A generated catalogue of about 280 `{Function, Arity}` entries in one
    /// list literal overflowed a debug build's check thread: a list nests
    /// one cell per element, and lowering, the warning passes and the copy
    /// into the parse cache each recursed once per cell.
    #[test]
    fn module_with_a_long_list_literal_is_checked_on_a_server_thread() {
        let entries = 4096;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir(root.join("src")).unwrap();
        let catalogue = (0..entries)
            .map(|index| format!("{{function_{index}, {}}}", index % 4))
            .collect::<Vec<_>>()
            .join(",\n    ");
        let source = format!(
            "-module(catalogue).\n-export([functions/0, run/1]).\n\
             functions() -> [\n    {catalogue}].\n\
             run(Unused) -> functions().\n",
        );
        let module = root.join("src/catalogue.erl");
        std::fs::write(&module, source).unwrap();

        // Tokio's blocking threads, which run the server's checks, get
        // Rust's default 2 MiB stack.
        let diagnostics = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let cache = Mutex::new(HashMap::new());
                let interner = Mutex::new(DefaultStringInterner::default());
                check_for_lsp(&root, &cache, &interner).0
            })
            .unwrap()
            .join()
            .unwrap();
        let module_diags = diagnostics
            .get(&Url::from_file_path(&module).unwrap())
            .expect("no diagnostics for the module");
        let run_line = 3 + entries as u32;
        assert!(
            module_diags
                .iter()
                .any(|d| d.message == "variable 'Unused' is unused"
                    && d.range.start.line == run_line),
            "missing the unused variable warning: {module_diags:?}",
        );
    }
}
