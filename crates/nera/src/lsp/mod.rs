//! LSP server for real-time nera diagnostics.
//!
//! Provides structured diagnostics via the Language Server Protocol,
//! replacing the regex-based problem matcher workflow. Runs a full
//! project check on save and publishes diagnostics per file.

mod check;
mod cursor;
mod diagnostics;
mod handlers;
mod references;
mod semantic_tokens;
mod source_map;
mod type_infer;
mod types;
mod util;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LspService, Server};

use nera_syntax::lexer::Lexer;
use nera_syntax::parser::Parser;
use nera_syntax::preproc::Preprocessor;
use nera_syntax::source_map::SourceMap;

use string_interner::DefaultStringInterner;

use crate::load_project_toml;

use check::find_project_root_from;
use diagnostics::{DiagnosticCache, DiagnosticMap};
use source_map::build_offset_map;
use types::*;

// ── Token type constants ────────────────────────────────────────────

/// The semantic token legend.  Must match the order declared in `initialize()`.
const TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::FUNCTION,
    SemanticTokenType::VARIABLE,
    SemanticTokenType::NAMESPACE,
    SemanticTokenType::TYPE,
    SemanticTokenType::PROPERTY,
    SemanticTokenType::MACRO,
];

const TOKEN_MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,
    SemanticTokenModifier::DEFINITION,
    SemanticTokenModifier::new("unused"),
    SemanticTokenModifier::new("exported"),
    SemanticTokenModifier::DEPRECATED,
    SemanticTokenModifier::DEFAULT_LIBRARY,
];

// ── LSP Backend ──────────────────────────────────────────────────────

#[derive(Clone)]
struct ProjectIncludes {
    paths: Vec<PathBuf>,
    resolver: Arc<Box<crate::app_registry::IncludeLibResolver>>,
    otp_release: Option<u32>,
}

impl ProjectIncludes {
    fn new(paths: Vec<PathBuf>, registry: &crate::app_registry::AppRegistry) -> Self {
        Self {
            paths,
            resolver: Arc::new(registry.make_resolver()),
            otp_release: registry.otp_release(),
        }
    }

    fn configure(&self, preproc: &mut Preprocessor<'_>) {
        preproc.set_include_paths(self.paths.clone());
        let resolver = self.resolver.clone();
        preproc.set_include_lib_resolver(Box::new(move |path| resolver(path)));
        preproc.set_bundled_includes(crate::EMBEDDED_INCLUDES);
        if let Some(release) = self.otp_release {
            preproc.set_otp_release(release);
        }
    }
}

type IncludeDiscovery = Arc<OnceLock<Option<ProjectIncludes>>>;

#[derive(Default)]
struct ProjectIncludeCache(Mutex<HashMap<PathBuf, IncludeDiscovery>>);

impl ProjectIncludeCache {
    fn get(&self, root: &Path) -> Option<ProjectIncludes> {
        self.0.lock().unwrap().get(root)?.get()?.clone()
    }

    fn discover(&self, root: &Path) -> Option<ProjectIncludes> {
        let pending = self
            .0
            .lock()
            .unwrap()
            .entry(root.to_path_buf())
            .or_default()
            .clone();
        let includes = pending.get_or_init(|| check::discover_project_includes(root));
        let mut projects = self.0.lock().unwrap();
        // Retry a failure on the next edit, without removing a newer full discovery.
        if includes.is_none()
            && projects
                .get(root)
                .is_some_and(|current| Arc::ptr_eq(current, &pending))
        {
            projects.remove(root);
        }
        projects
            .get(root)
            .and_then(|current| current.get())
            .unwrap_or(includes)
            .clone()
    }

    fn refresh(&self, root: PathBuf, includes: ProjectIncludes) {
        self.0
            .lock()
            .unwrap()
            .insert(root, Arc::new(OnceLock::from(Some(includes))));
    }
}

#[derive(Clone)]
struct NeraBackend {
    client: Client,
    root_path: Arc<Mutex<Option<PathBuf>>>,
    /// Per-file cache of parsed modules for semantic tokens.
    doc_cache: Arc<Mutex<HashMap<Url, DocumentCache>>>,
    diag_cache: Arc<Mutex<DiagnosticCache>>,
    /// Generation counter for debouncing did_change fast checks.
    change_gen: Arc<AtomicU64>,
    /// Cross-file symbol index for go-to-definition.
    symbol_index: Arc<Mutex<ProjectIndex>>,
    /// Cached parsed modules for cross-file operations (find references, completion).
    project_modules: Arc<Mutex<Vec<ParsedModuleCache>>>,
    /// Latest raw source text per file, updated on every did_change even when
    /// parsing fails.  Used by completion to read the current line text without
    /// depending on a successful parse.
    raw_text: Arc<Mutex<HashMap<Url, String>>>,
    /// Per-module parse cache for incremental checking.
    /// Keyed by absolute file path, stores the last parsed AST and source hash
    /// so unchanged modules can skip re-parsing.
    parse_cache: Arc<Mutex<HashMap<std::path::PathBuf, ParseCacheEntry>>>,
    /// Persistent string interner that survives across checks.
    /// Atom IDs assigned by this interner are stable, so cached ASTs remain
    /// valid without remapping.
    persistent_interner: Arc<Mutex<DefaultStringInterner>>,
    /// Serializes analysis that updates the persistent interner and parse cache.
    check_lock: Arc<tokio::sync::Mutex<()>>,
    /// Keep each diagnostic update and its notifications in the same order.
    publish_lock: Arc<tokio::sync::Mutex<()>>,
    includes: Arc<ProjectIncludeCache>,
}

impl NeraBackend {
    fn new(client: Client) -> Self {
        Self {
            client,
            root_path: Arc::new(Mutex::new(None)),
            doc_cache: Arc::new(Mutex::new(HashMap::new())),
            diag_cache: Arc::new(Mutex::new(DiagnosticCache::default())),
            change_gen: Arc::new(AtomicU64::new(0)),
            symbol_index: Arc::new(Mutex::new(ProjectIndex::default())),
            project_modules: Arc::new(Mutex::new(Vec::new())),
            raw_text: Arc::new(Mutex::new(HashMap::new())),
            parse_cache: Arc::new(Mutex::new(HashMap::new())),
            persistent_interner: Arc::new(Mutex::new(DefaultStringInterner::default())),
            check_lock: Arc::new(tokio::sync::Mutex::new(())),
            publish_lock: Arc::new(tokio::sync::Mutex::new(())),
            includes: Arc::default(),
        }
    }

    fn project_root_for(&self, file: Option<&Path>) -> Option<PathBuf> {
        file.and_then(Path::parent)
            .and_then(find_project_root_from)
            .or_else(|| {
                let workspace = self.root_path.lock().unwrap();
                workspace
                    .as_ref()
                    .filter(|root| file.is_none_or(|file| file.starts_with(root)))
                    .and_then(|root| find_project_root_from(root))
            })
    }

    fn resolve_include_paths(file_path: &Path, project_root: Option<&Path>) -> Vec<PathBuf> {
        let mut paths = Vec::new();

        if let Some(root) = project_root {
            // Try to read include dirs from nera.toml
            let toml_path = root.join("nera.toml");
            let mut found_toml_includes = false;
            if toml_path.is_file() {
                if let Ok(toml) = load_project_toml(&toml_path) {
                    if let Some(ref include_dirs) = toml.project.include {
                        for dir in include_dirs {
                            let abs = root.join(dir);
                            if abs.is_dir() {
                                paths.push(abs);
                                found_toml_includes = true;
                            }
                        }
                    }
                }
            }

            // Fallback: check for conventional directories
            if !found_toml_includes {
                let inc = root.join("include");
                if inc.is_dir() {
                    paths.push(inc);
                }
            }

            // Also add src/ for -include from same project
            let src = root.join("src");
            if src.is_dir() {
                paths.push(src);
            }

            // Also add tests/ so test files can resolve includes
            let tests = root.join("tests");
            if tests.is_dir() {
                paths.push(tests);
            }

            // Add the project root itself
            paths.push(root.to_path_buf());
        }

        // Always add the file's own directory
        if let Some(parent) = file_path.parent() {
            paths.push(parent.to_path_buf());
        }

        paths
    }

    /// Parse a single file and cache the result for semantic tokens and go-to-definition.
    ///
    /// Tries preprocessing first (resolves includes/macros). If that fails,
    /// falls back to parsing the raw source so go-to-definition still works
    /// for the parts of the file that don't depend on macros.
    fn cache_document(&self, uri: &Url, source: &str) {
        // Term files (.app, .app.src) contain a single Erlang term, not a
        // module.  They have no functions/exports/records to cache.
        let path = uri.as_str();
        if path.ends_with(".app") || path.ends_with(".app.src") {
            return;
        }

        let tokens = match Lexer::lex_all(source) {
            Ok(t) => t,
            Err(_) => return,
        };

        let file_path = uri
            .to_file_path()
            .unwrap_or_else(|_| std::path::PathBuf::from(uri.path()));

        let project_root = self.project_root_for(Some(&file_path));
        // A file outside any project shares its folder's settings with its checks.
        let includes = project_root
            .as_deref()
            .or_else(|| file_path.parent())
            .and_then(|root| self.includes.get(root));
        let mut preproc = Preprocessor::new(source, &file_path);
        if let Some(includes) = includes {
            includes.configure(&mut preproc);
        } else {
            preproc.set_include_paths(Self::resolve_include_paths(
                &file_path,
                project_root.as_deref(),
            ));
        }

        let preprocess_ok = match preproc.process(tokens) {
            Ok(processed) => {
                let original_sm = SourceMap::new(source);
                let (combined, segments, macro_locs, _used_macros) = preproc.take_all();
                let sm = SourceMap::new(&combined);
                let display_path = file_path.to_string_lossy().to_string();
                let offset_map = build_offset_map(source, &combined, &segments, &display_path);
                let mut parser = Parser::with_preprocessed(
                    &combined,
                    processed,
                    DefaultStringInterner::default(),
                );
                {
                    let result = parser.parse_module();
                    let no_errors = !result.has_errors();
                    // Always cache the (possibly partial) module so IDE
                    // features work on the valid portions of the file.
                    let mut cache = self.doc_cache.lock().unwrap();
                    cache.insert(
                        uri.clone(),
                        DocumentCache {
                            module: result.module,
                            source: combined,
                            original_source: source.to_string(),
                            source_map: sm,
                            original_source_map: original_sm,
                            offset_map,
                            file_segments: segments,
                            project_root: project_root.clone(),
                            macro_locations: macro_locs,
                            has_parse_errors: !no_errors,
                        },
                    );
                    no_errors
                }
            }
            Err(_) => false,
        };
        if preprocess_ok {
            return;
        }

        // Fallback: parse the raw source directly (without preprocessing).
        // This won't resolve macros or includes, but gives us an AST for
        // local navigation (variables, local calls).
        let fallback_tokens = match Lexer::lex_all(source) {
            Ok(t) => t,
            Err(_) => return,
        };
        let mut parser =
            Parser::with_tokens(source, fallback_tokens, DefaultStringInterner::default());
        let result = parser.parse_module();
        let has_errors = result.has_errors();

        let sm = SourceMap::new(source);
        let mut cache = self.doc_cache.lock().unwrap();
        cache.insert(
            uri.clone(),
            DocumentCache {
                module: result.module,
                source: source.to_string(),
                original_source: source.to_string(),
                source_map: sm.clone(),
                original_source_map: sm,
                offset_map: vec![(0, source.len(), 0)],
                file_segments: vec![],
                project_root,
                macro_locations: vec![],
                has_parse_errors: has_errors,
            },
        );
    }

    /// Run check and publish diagnostics.
    ///
    /// If `file_uri` is provided, resolve the project root from the file's
    /// location (walking up to find `nera.toml`). If no project is found,
    /// fall back to a single-file check.
    async fn run_check(&self, file_uri: Option<Url>) {
        let file_path = file_uri.as_ref().and_then(|uri| uri.to_file_path().ok());
        let project_root = self.project_root_for(file_path.as_deref());

        match project_root {
            Some(root) => self.run_project_check(root, None).await,
            None => {
                // No project found — single-file fallback
                if let Some(fp) = file_path {
                    self.client
                        .log_message(
                            MessageType::INFO,
                            format!(
                                "run_check: no project root found, single-file check for {}",
                                fp.display()
                            ),
                        )
                        .await;

                    let _guard = self.check_lock.lock().await;
                    loop {
                        let input = fp.clone();
                        let (open_source, generation) = {
                            let raw = self.raw_text.lock().unwrap();
                            let open_source = file_uri
                                .as_ref()
                                .filter(|uri| uri.path().ends_with(".erl"))
                                .and_then(|uri| raw.get(uri))
                                .cloned();
                            let generation = open_source
                                .as_ref()
                                .map(|_| self.change_gen.load(Ordering::SeqCst));
                            (open_source, generation)
                        };
                        let revision = self.diag_cache.lock().unwrap().start_check();
                        let file = input.clone();
                        let Ok(result) = tokio::task::spawn_blocking(move || {
                            check::check_single_file(&file, open_source)
                        })
                        .await
                        else {
                            return;
                        };
                        let _publish = self.publish_lock.lock().await;
                        let folder = input.parent().map(Path::to_path_buf);
                        let updated = self.diag_cache.lock().unwrap().replace_full(
                            input,
                            result.diagnostics,
                            result.checked,
                            generation,
                            revision,
                        );
                        if let Some(updated) = updated {
                            if let Some((folder, includes)) = folder.zip(result.includes) {
                                self.includes.refresh(folder, includes);
                            }
                            publish_results(&self.client, updated).await;
                            break;
                        }
                    }
                } else {
                    self.client
                        .log_message(
                            MessageType::INFO,
                            "run_check: no project root and no file URI, skipping",
                        )
                        .await;
                }
            }
        }
    }

    async fn run_project_check(&self, root: PathBuf, pending_edit: Option<(Url, u64)>) {
        if pending_edit.is_none() {
            self.client
                .log_message(
                    MessageType::INFO,
                    format!("run_check: project root={}", root.display()),
                )
                .await;
        }

        // Serialize full project checks to prevent concurrent mutations
        // of the persistent interner and parse cache.
        let _guard = self.check_lock.lock().await;

        loop {
            let input = root.clone();
            let checked_root = root.clone();
            let (open_sources, generation) = {
                let raw = self.raw_text.lock().unwrap();
                if pending_edit.as_ref().is_some_and(|(uri, gen)| {
                    !self.diag_cache.lock().unwrap().needs_quick_check(uri, *gen)
                }) {
                    return;
                }
                (raw.clone(), self.change_gen.load(Ordering::SeqCst))
            };
            let cache = self.parse_cache.clone();
            let interner = self.persistent_interner.clone();
            let revision = self.diag_cache.lock().unwrap().start_check();
            let Ok(Some(result)) = tokio::task::spawn_blocking(move || {
                check::check_project_sources(&checked_root, &cache, &interner, &open_sources)
            })
            .await
            else {
                return;
            };
            let _publish = self.publish_lock.lock().await;
            let updated = self.diag_cache.lock().unwrap().replace_project(
                input.clone(),
                result.diagnostics,
                result.syntax_by_module,
                Some(generation),
                revision,
            );
            if let Some(updated) = updated {
                *self.symbol_index.lock().unwrap() = result.index;
                *self.project_modules.lock().unwrap() = result.modules;
                self.includes.refresh(input, result.includes);
                publish_results(&self.client, updated).await;
                break;
            }
        }
    }

    async fn run_quick_check(
        &self,
        uri: Url,
        source: String,
        generation: u64,
        root: Option<PathBuf>,
    ) {
        let source: Arc<str> = source.into();
        loop {
            let revision = {
                let mut cache = self.diag_cache.lock().unwrap();
                if !cache.needs_quick_check(&uri, generation) {
                    return;
                }
                cache.start_check()
            };
            let file = uri.clone();
            let text = source.clone();
            let project = root.clone();
            let includes = self.includes.clone();
            let Ok(reports) = tokio::task::spawn_blocking(move || {
                check::check_single_file_from_source(&file, &text, || {
                    // Outside a project, the full check keeps its settings under the file's folder.
                    let path = file.to_file_path().ok();
                    includes.discover(project.as_deref().or_else(|| path.as_deref()?.parent())?)
                })
            })
            .await
            else {
                return;
            };
            let _publish = self.publish_lock.lock().await;
            let updated = {
                let mut cache = self.diag_cache.lock().unwrap();
                if !cache.needs_quick_check(&uri, generation) {
                    return;
                }
                cache.replace_quick(uri.clone(), reports, revision)
            };
            // A save can supersede a dependency before its first check publishes.
            if let Some(updated) = updated {
                publish_results(&self.client, updated).await;
                return;
            }
        }
    }
}

async fn publish_results(client: &Client, updated: DiagnosticMap) {
    for (uri, diags) in updated {
        client.publish_diagnostics(uri, diags, None).await;
    }
}

// ── Entry point ──────────────────────────────────────────────────────

pub fn run_lsp() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async {
        let stdin = tokio::io::stdin();
        let stdout = tokio::io::stdout();

        let (service, socket) = LspService::new(NeraBackend::new);
        Server::new(stdin, stdout, socket).serve(service).await;
    });
    Ok(())
}
