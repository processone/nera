//! Token-level Erlang preprocessor.
//!
//! Handles `-define`, `-undef`, `-ifdef/-ifndef/-else/-endif`,
//! `-include`, and `?MACRO` expansions. Operates on the token stream
//! produced by the lexer, before the parser sees it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use crate::error::ParseError;
use crate::lexer::{illegal_floats, Lexer};
use crate::span::Span;
use crate::token::Token;

type SubstitutedBody = (AnnotatedTokens, Vec<(usize, Span)>);

/// A parallel, sparse record of OTP runtime locations. The token spans remain
/// unchanged for spelling, built-in values, and compile-time diagnostics.
#[derive(Default)]
struct AnnotatedTokens {
    tokens: Vec<(Token, Span)>,
    sites: Vec<(usize, Span)>,
}

impl AnnotatedTokens {
    fn push(&mut self, token: (Token, Span), site: Option<Span>) {
        if let Some(site) = site {
            self.sites.push((self.tokens.len(), site));
        }
        self.tokens.push(token);
    }

    fn append(&mut self, other: Self) {
        let offset = self.tokens.len();
        self.sites.extend(
            other
                .sites
                .into_iter()
                .map(|(index, span)| (index + offset, span)),
        );
        self.tokens.extend(other.tokens);
    }

    fn one(token: Token, syntax: Span, site: Span) -> Self {
        Self {
            tokens: vec![(token, syntax)],
            sites: vec![(0, site)],
        }
    }
}

pub(crate) fn stacktrace_site(sites: &[(usize, Span)], index: usize) -> Option<Span> {
    let position = sites
        .binary_search_by_key(&index, |(token, _)| *token)
        .ok()?;
    Some(sites[position].1)
}

/// Tokens and their expansion metadata, ready for `Parser::with_preprocessed`.
#[derive(Debug)]
pub struct PreprocessedTokens {
    pub(crate) tokens: Vec<(Token, Span)>,
    pub(crate) expansions: ExpansionSpans,
    pub(crate) stacktrace_sites: Vec<(usize, Span)>,
    pub(crate) segments: Vec<FileSegment>,
}

impl PreprocessedTokens {
    pub fn token_count(&self) -> usize {
        self.tokens.len()
    }

    pub fn hash_expansions(&self, state: &mut impl std::hash::Hasher) {
        std::hash::Hash::hash(&self.expansions, state);
        std::hash::Hash::hash(&self.stacktrace_sites, state);
        std::hash::Hash::hash(&self.segments, state);
    }
}

/// Location of a `-define(NAME, ...)` macro definition, tracked for go-to-definition.
/// The `combined_span` is in terms of the combined source so it can be resolved
/// via `resolve_span_to_location` just like any other span.
#[derive(Debug, Clone)]
pub struct MacroLocation {
    pub name: String,
    /// `None` for object-like macros, `Some(n)` for function-like macros with n parameters.
    pub arity: Option<u32>,
    pub combined_span: Span,
}

/// Describes a byte range in `combined_source` that belongs to a specific file.
#[derive(Debug, Clone, Hash)]
pub struct FileSegment {
    /// Start byte offset in `combined_source` (inclusive).
    pub start: usize,
    /// End byte offset in `combined_source` (exclusive).
    pub end: usize,
    /// The filename (display path) for this segment.
    pub filename: String,
}

/// Maximum macro expansion depth to prevent infinite recursion.
const MAX_EXPANSION_DEPTH: usize = 64;

/// A macro definition: either object-like or function-like.
///
/// Each variant stores the source text from which the body tokens were defined.
/// This is needed because body tokens carry spans referencing their definition
/// source (e.g., a header file), but expansion may happen in a different file
/// where `self.source` is different.
#[derive(Debug, Clone)]
enum MacroDef {
    /// Object-like: `-define(NAME, replacement tokens).`
    Object {
        body: Vec<(Token, Span)>,
        source: Rc<str>,
        source_depth: usize,
    },
    /// Function-like: `-define(NAME(Arg1, Arg2), body tokens).`
    Function {
        params: Vec<String>,
        body: Vec<(Token, Span)>,
        source: Rc<str>,
        source_depth: usize,
    },
}

/// State for conditional compilation (`-ifdef`/`-ifndef`/`-else`/`-endif`).
#[derive(Debug, Clone)]
struct CondState {
    /// Is the current branch active (should tokens be emitted)?
    active: bool,
    /// Have we seen `-else` for this level?
    seen_else: bool,
    /// Was the condition true for the if-branch?
    if_was_true: bool,
    /// Span of the opening `-ifdef`/`-ifndef` for error reporting.
    open_span: Span,
}

/// Callback resolving Erlang include paths.
pub type IncludeLibResolver = dyn Fn(&str) -> Option<PathBuf>;

// Constant guards needed by version-dependent dependency headers.
fn eval_condition(
    expr: &crate::ast::Expr,
    names: &HashMap<crate::ast::AtomId, String>,
) -> Option<bool> {
    use crate::ast::{BinOp, Expr, UnaryOp};
    enum Step<'a> {
        Eval(&'a Expr),
        Not,
        AfterLeft(BinOp, &'a Expr),
        Combine(BinOp, bool),
    }

    let mut pending = vec![Step::Eval(expr)];
    let mut value = false;
    while let Some(step) = pending.pop() {
        match step {
            Step::Eval(Expr::Atom(id, _)) => {
                value = match names.get(id)?.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return None,
                };
            }
            Step::Eval(Expr::UnaryOp(UnaryOp::Not, inner, _)) => {
                pending.extend([Step::Not, Step::Eval(inner)]);
            }
            Step::Eval(Expr::BinOp(op, a, b, _)) => {
                if matches!(
                    op,
                    BinOp::Andalso | BinOp::Orelse | BinOp::And | BinOp::Or | BinOp::Xor
                ) {
                    pending.extend([Step::AfterLeft(*op, b), Step::Eval(a)]);
                } else {
                    let (Some(a), Some(b)) = (a.small_integer(), b.small_integer()) else {
                        return None;
                    };
                    value = match op {
                        BinOp::Eq | BinOp::ExactEq => a == b,
                        BinOp::NotEq | BinOp::ExactNotEq => a != b,
                        BinOp::Lt => a < b,
                        BinOp::LtEq => a <= b,
                        BinOp::Gt => a > b,
                        BinOp::GtEq => a >= b,
                        _ => return None,
                    };
                }
            }
            Step::Eval(_) => return None,
            Step::Not => value = !value,
            Step::AfterLeft(BinOp::Andalso, _) if !value => {}
            Step::AfterLeft(BinOp::Orelse, _) if value => {}
            Step::AfterLeft(op, rhs) => pending.extend([Step::Combine(op, value), Step::Eval(rhs)]),
            Step::Combine(op, lhs) => {
                value = match op {
                    BinOp::And | BinOp::Andalso => lhs & value,
                    BinOp::Or | BinOp::Orelse => lhs | value,
                    BinOp::Xor => lhs ^ value,
                    _ => unreachable!(),
                };
            }
        }
    }
    Some(value)
}

/// Locations for tokens whose spelling and diagnostic span come from different places.
#[derive(Clone, Debug, Default, Hash)]
pub(crate) struct ExpansionSpans {
    tokens: Vec<ExpansionSpan>,
    // Key by the written opening parenthesis, not by a reused definition token.
    // The range starts at the invocation and ends at the physical file boundary.
    call_aliases: BTreeMap<usize, Span>,
}

#[derive(Clone, Debug, Hash)]
struct ExpansionSpan {
    token: Span,
    origin: Span,
    spelling: Option<Span>,
}

impl ExpansionSpans {
    pub(crate) fn origin(&self, span: Span) -> Span {
        let index = self
            .tokens
            .partition_point(|entry| entry.token.end < span.start);
        self.tokens
            .get(index)
            .filter(|entry| entry.token.start <= span.start)
            .map_or(span, |entry| entry.origin)
    }

    pub(crate) fn spelling(&self, span: Span) -> Option<Span> {
        let index = self
            .tokens
            .binary_search_by_key(&span.start, |entry| entry.token.start)
            .ok()?;
        self.tokens[index].spelling
    }

    /// Write a token's text at the end of `source`, at an offset no other token
    /// has, and record where the token comes from.
    pub(crate) fn spell(
        &mut self,
        source: &mut String,
        text: &str,
        origin: Span,
        spelling: Option<Span>,
    ) -> Span {
        source.push(' ');
        let start = source.len();
        source.push_str(text);
        let token = Span::new(start, source.len());
        self.tokens.push(ExpansionSpan {
            token,
            origin,
            spelling,
        });
        token
    }

    pub(crate) fn alias_call_span(&self, open: Span, close: Span) -> Option<Span> {
        let source = self.call_aliases.get(&open.start)?;
        (close.start >= open.end && close.end <= source.end)
            .then_some(Span::new(source.start, close.end))
    }

    pub(crate) fn map_error(&self, mut error: ParseError) -> ParseError {
        error.map_span(|span| self.origin(span));
        error
    }

    fn append(&mut self, child: Self, offset: usize) {
        let shift = |span: Span| Span::new(span.start + offset, span.end + offset);
        self.tokens
            .extend(child.tokens.into_iter().map(|entry| ExpansionSpan {
                token: shift(entry.token),
                origin: shift(entry.origin),
                spelling: entry.spelling.map(shift),
            }));
        self.call_aliases.extend(
            child
                .call_aliases
                .into_iter()
                .map(|(open, invocation)| (open + offset, shift(invocation))),
        );
    }
}

/// The `include` folder of the application a source file belongs to: the
/// nearest enclosing folder holding one, not looking past an application root.
fn own_app_include(file: &Path) -> Option<PathBuf> {
    let dir = std::path::absolute(file.parent().unwrap_or(Path::new("."))).ok()?;
    for ancestor in dir.ancestors() {
        let include = ancestor.join("include");
        if include.is_dir() {
            return Some(include);
        }
        let has_app_src = std::fs::read_dir(ancestor.join("src")).is_ok_and(|mut entries| {
            entries.any(|e| e.is_ok_and(|e| e.file_name().to_string_lossy().ends_with(".app.src")))
        });
        if has_app_src {
            return None;
        }
    }
    None
}

/// Token-level Erlang preprocessor.
pub struct Preprocessor<'src> {
    include_depth: usize,
    missing_includes: Vec<PathBuf>,
    expansions: ExpansionSpans,
    /// Macro definitions keyed by name and arity (`None` for object macros).
    macros: HashMap<(String, Option<usize>), MacroDef>,
    /// Source text for extracting token slices.
    source: &'src str,
    /// Path of the current file (for `?FILE` and `-include` resolution).
    file_path: PathBuf,
    /// Module name, its span and the include depth that declared it (tracked
    /// from `-module(name).` for `?MODULE`). A quoted name is stored decoded.
    module_name: Option<(String, Span, usize)>,
    /// Conditional compilation stack.
    cond_stack: Vec<CondState>,
    /// Current macro expansion depth (for recursion detection).
    expansion_depth: usize,
    /// Additional directories to search for `-include` files (like `-I` in C).
    include_paths: Vec<PathBuf>,
    /// Combined source text: main source + all included file sources.
    /// Used to ensure all token spans are valid against a single source buffer.
    combined_source: String,
    /// Segment table mapping byte ranges in `combined_source` to filenames.
    segments: Vec<FileSegment>,
    /// Tracked macro definition locations for go-to-definition.
    macro_locations: Vec<MacroLocation>,
    /// Names of user-defined macros that were actually referenced (via `?M`,
    /// `-ifdef(M)`, or `-ifndef(M)`).  Used for unused-macro detection.
    used_macros: HashSet<String>,
    /// Optional resolver for `-include_lib("app/path")` directives.
    /// Takes the raw path (e.g. `"kernel/include/file.hrl"`) and returns
    /// the resolved absolute path, or `None` if the app is not found.
    include_lib_resolver: Option<std::rc::Rc<IncludeLibResolver>>,
    /// Headers shipped inside the compiler, as `(include_lib path, source)`.
    /// Tried only after the resolver and the include paths find nothing, so an
    /// installed OTP or a project's own header of the same name wins.
    bundled_includes: &'static [(&'static str, &'static str)],
    /// Offset in `source` of the `?` that began the macro expansion now in
    /// progress. A `?LINE` in a macro body reports that line, as in OTP, not
    /// the line of the definition; one in an argument keeps its own.
    expansion_site: Option<usize>,
    /// The `include` folder of the application that owns the file being
    /// compiled: `None` before the first lookup, `Some(None)` when it has none.
    /// Included files keep their includer's value, since the application is
    /// the one being compiled, not the one the header lives in.
    app_include: Option<Option<PathBuf>>,
}

impl<'src> Preprocessor<'src> {
    /// Create a new preprocessor for the given source text and file path.
    pub fn new(source: &'src str, file_path: &Path) -> Self {
        let display_path = file_path.display().to_string();
        Self {
            include_depth: 0,
            expansions: ExpansionSpans::default(),
            macros: HashMap::new(),
            source,
            file_path: file_path.to_path_buf(),
            module_name: None,
            cond_stack: Vec::new(),
            expansion_depth: 0,
            include_paths: Vec::new(),
            combined_source: source.to_string(),
            segments: vec![FileSegment {
                start: 0,
                end: source.len(),
                filename: display_path,
            }],
            macro_locations: Vec::new(),
            used_macros: HashSet::new(),
            missing_includes: Vec::new(),
            include_lib_resolver: None,
            bundled_includes: &[],
            expansion_site: None,
            app_include: None,
        }
    }

    /// Define macros as `erlc -D` does: `NAME` is `true`, `NAME=VALUE` reads
    /// VALUE as an Erlang term. An error names the definition that failed.
    pub fn set_defines(&mut self, defines: &[String]) -> Result<(), String> {
        for define in defines {
            let (name, value) = define.split_once('=').unwrap_or((define, "true"));
            let name = name.trim();
            let valid = name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '@');
            if !valid {
                return Err(format!("invalid macro name in -D {define}"));
            }
            let tokens = Lexer::lex_all(value)
                .map_err(|_| format!("-D {define}: the value is not an Erlang term"))?;
            if tokens.is_empty() {
                return Err(format!("-D {define}: the value is not an Erlang term"));
            }
            // Every depth differs from usize::MAX, so each use copies the
            // value's text into the combined source its spans point into.
            self.macros.insert(
                (name.to_string(), None),
                MacroDef::Object {
                    body: tokens,
                    source: Rc::from(value),
                    source_depth: usize::MAX,
                },
            );
        }
        Ok(())
    }

    /// Supply the release of the selected external OTP installation.
    pub fn set_otp_release(&mut self, release: u32) {
        self.macros.insert(
            ("OTP_RELEASE".into(), None),
            MacroDef::Object {
                body: vec![(Token::Integer(release.into()), Span { start: 0, end: 0 })],
                source: Rc::from(""),
                source_depth: self.include_depth,
            },
        );
    }

    /// Set additional directories to search for `-include` files.
    ///
    /// These paths are tried in order when the default resolution (relative
    /// to the current file) fails.  Analogous to the `-I` flag in C compilers.
    pub fn set_include_paths(&mut self, paths: Vec<PathBuf>) {
        self.include_paths = paths;
    }

    /// Set the resolver for `-include_lib` directives.
    ///
    /// The closure receives the raw path string (e.g. `"kernel/include/file.hrl"`)
    /// and should return the resolved absolute path, or `None` if the application
    /// cannot be found.
    pub fn set_include_lib_resolver(&mut self, resolver: Box<IncludeLibResolver>) {
        self.include_lib_resolver = Some(resolver.into());
    }

    /// Set the headers the compiler carries for `-include_lib` paths nothing
    /// else resolves, so that e.g. `kernel/include/logger.hrl` works without OTP.
    pub fn set_bundled_includes(&mut self, includes: &'static [(&'static str, &'static str)]) {
        self.bundled_includes = includes;
    }

    /// Whether these lexer tokens can use the project's include paths or OTP release.
    pub fn needs_project_inputs(&self, tokens: &[(Token, Span)]) -> bool {
        tokens.windows(2).any(|pair| {
            pair[0].0 == Token::Minus
                && matches!(
                    self.token_text(&pair[1]).as_deref(),
                    Some("include" | "include_lib")
                )
        }) || tokens.iter().any(|(token, span)| {
            // The name can also arrive as a conditional or a macro argument, without a `?`.
            *token == Token::Variable && &self.source[span.start..span.end] == "OTP_RELEASE"
        })
    }

    /// Unreadable candidates that would take precedence if saved.
    pub fn missing_includes(&self) -> &[PathBuf] {
        &self.missing_includes
    }

    /// Return the combined source text (main source + all included files).
    /// Pass this source and the result of `process()` to `Parser::with_preprocessed`.
    pub fn take_combined_source(self) -> String {
        self.combined_source
    }

    /// Return the combined source text and file segments.
    /// Use the segments to build a `MultiSourceMap` for accurate error reporting
    /// across included files.
    pub fn take_combined_source_and_segments(self) -> (String, Vec<FileSegment>) {
        (self.combined_source, self.segments)
    }

    /// Return the combined source, file segments, macro definition locations,
    /// and the set of macro names that were actually referenced.
    pub fn take_all(
        self,
    ) -> (
        String,
        Vec<FileSegment>,
        Vec<MacroLocation>,
        HashSet<String>,
    ) {
        (
            self.combined_source,
            self.segments,
            self.macro_locations,
            self.used_macros,
        )
    }

    /// Process a token stream, expanding macros and handling directives.
    ///
    /// Returns the processed token stream ready for the parser. Both token
    /// and error spans refer to the combined source, including on failure.
    pub fn process(
        &mut self,
        tokens: Vec<(Token, Span)>,
    ) -> Result<PreprocessedTokens, Vec<ParseError>> {
        let AnnotatedTokens { tokens, sites } = self.preprocess(tokens)?;
        Ok(PreprocessedTokens {
            tokens,
            expansions: std::mem::take(&mut self.expansions),
            stacktrace_sites: sites,
            segments: self.segments.clone(),
        })
    }

    fn preprocess(
        &mut self,
        tokens: Vec<(Token, Span)>,
    ) -> Result<AnnotatedTokens, Vec<ParseError>> {
        let mut output = AnnotatedTokens::default();
        let mut errors = Vec::new();
        let mut pos = 0;
        // Tokens before `checked` were consumed while `checked_active` held.
        // As in OTP's epp, an illegal float is an error in active code,
        // directives and macro definitions included, and is ignored in a
        // skipped conditional section.
        let mut checked = 0;
        let mut checked_active = self.is_active();

        while pos < tokens.len() {
            if checked_active {
                errors.extend(illegal_floats(&tokens[checked..pos]));
            }
            checked = pos;
            checked_active = self.is_active();

            // Check if this is a directive: Minus followed by a directive atom
            if tokens[pos].0 == Token::Minus && pos + 1 < tokens.len() {
                let directive_name = self.token_text(&tokens[pos + 1]);
                match directive_name.as_deref() {
                    Some("define") => {
                        match self.parse_define(&tokens, &mut pos) {
                            Ok(()) => continue,
                            Err(e) => {
                                errors.push(e);
                                // Skip to next dot to recover
                                self.skip_to_dot(&tokens, &mut pos);
                                continue;
                            }
                        }
                    }
                    Some("undef") => match self.parse_undef(&tokens, &mut pos) {
                        Ok(()) => continue,
                        Err(e) => {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    },
                    Some("elif") => {
                        if let Err(e) = self.parse_elif(&tokens, &mut pos) {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                        }
                        continue;
                    }
                    Some("if") => {
                        if let Err(e) = self.parse_if(&tokens, &mut pos) {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                        }
                        continue;
                    }
                    Some("ifdef") => match self.parse_ifdef(&tokens, &mut pos, false) {
                        Ok(()) => continue,
                        Err(e) => {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    },
                    Some("ifndef") => match self.parse_ifdef(&tokens, &mut pos, true) {
                        Ok(()) => continue,
                        Err(e) => {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    },
                    Some("else") => match self.parse_else(&tokens, &mut pos) {
                        Ok(()) => continue,
                        Err(e) => {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    },
                    Some("endif") => match self.parse_endif(&tokens, &mut pos) {
                        Ok(()) => continue,
                        Err(e) => {
                            errors.push(e);
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    },
                    Some("include") => {
                        if self.is_active() {
                            match self.parse_include(&tokens, &mut pos) {
                                Ok(included_tokens) => {
                                    output.append(included_tokens);
                                    continue;
                                }
                                Err(e) => {
                                    errors.push(e);
                                    self.skip_to_dot(&tokens, &mut pos);
                                    continue;
                                }
                            }
                        } else {
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    }
                    Some("include_lib") => {
                        if self.is_active() {
                            match self.parse_include_lib(&tokens, &mut pos) {
                                Ok(included_tokens) => {
                                    output.append(included_tokens);
                                    continue;
                                }
                                Err(e) => {
                                    errors.push(e);
                                    self.skip_to_dot(&tokens, &mut pos);
                                    continue;
                                }
                            }
                        } else {
                            self.skip_to_dot(&tokens, &mut pos);
                            continue;
                        }
                    }
                    Some("module") if self.is_active() => {
                        // Track the module name for ?MODULE
                        self.track_module_name(&tokens, pos);
                        // Fall through — output the -module attribute normally
                    }
                    _ => {
                        // Not a preprocessor directive — fall through
                    }
                }
            }

            // Check if this is a macro invocation: ?NAME
            if tokens[pos].0 == Token::Question && self.is_active() {
                match self.expand_source_macro(&tokens, &mut pos, &mut errors) {
                    Ok(expanded) => {
                        output.append(expanded);
                        continue;
                    }
                    Err(e) => {
                        errors.push(e);
                        pos += 1;
                        continue;
                    }
                }
            }

            // Regular token — output if we're in an active conditional branch
            if self.is_active() {
                output.push(tokens[pos].clone(), None);
            }
            pos += 1;
        }
        if checked_active {
            errors.extend(illegal_floats(&tokens[checked..]));
        }

        // Check for unclosed conditionals
        if let Some(cond) = self.cond_stack.last() {
            errors.push(ParseError::UnclosedConditional {
                span: cond.open_span,
            });
        }

        if errors.is_empty() {
            Ok(output)
        } else {
            Err(errors)
        }
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------

    /// Check if we're in an active branch (all conditionals on the stack are active).
    fn is_active(&self) -> bool {
        self.cond_stack.iter().all(|c| c.active)
    }

    /// Get the text of a token by slicing the source.
    fn token_text(&self, token_span: &(Token, Span)) -> Option<String> {
        let (ref tok, ref span) = token_span;
        match tok {
            Token::Atom | Token::Variable | Token::QuotedAtom => {
                let text = &self.source[span.start..span.end];
                // Strip quotes from quoted atoms
                if matches!(tok, Token::QuotedAtom) {
                    Some(text[1..text.len() - 1].to_string())
                } else {
                    Some(text.to_string())
                }
            }
            // Keywords that might be used as macro names
            Token::KwModule => Some("module".to_string()),
            Token::KwExport => Some("export".to_string()),
            Token::KwImport => Some("import".to_string()),
            Token::KwElse => Some("else".to_string()),
            Token::KwIf => Some("if".to_string()),
            Token::KwMaybe => Some("maybe".to_string()),
            _ => None,
        }
    }

    /// Get the text of a token that could be a macro name (atom, variable, or keyword).
    fn macro_name_text(&self, token_span: &(Token, Span)) -> Option<String> {
        Self::macro_name_text_in(token_span, self.source)
    }

    fn macro_name_text_in(token_span: &(Token, Span), source: &str) -> Option<String> {
        let (tok, span) = token_span;
        match tok {
            Token::Atom | Token::Variable => Self::extract_if_valid(span, source, tok),
            Token::QuotedAtom => source
                .get(span.start..span.end)?
                .strip_prefix('\'')?
                .strip_suffix('\'')
                .map(crate::escape::unescape),
            Token::KwModule => Some("module".to_string()),
            Token::KwExport => Some("export".to_string()),
            _ => source
                .get(span.start..span.end)
                .filter(|text| !text.is_empty())
                .map(str::to_owned),
        }
    }

    /// Extract text from a source if the span is valid and the text matches
    /// the expected pattern for the token type.
    fn extract_if_valid(span: &Span, source: &str, tok: &Token) -> Option<String> {
        if span.start >= span.end || span.end > source.len() {
            return None;
        }
        let text = &source[span.start..span.end];
        // Validate: Atom must start with lowercase, Variable with uppercase or _
        let valid = match tok {
            Token::Atom => text.starts_with(|c: char| c.is_ascii_lowercase()),
            Token::Variable => text.starts_with(|c: char| c.is_ascii_uppercase() || c == '_'),
            _ => !text.is_empty(),
        };
        if valid {
            Some(text.to_string())
        } else {
            None
        }
    }

    /// Skip tokens until we hit a `Dot` (and consume it).
    fn skip_to_dot(&self, tokens: &[(Token, Span)], pos: &mut usize) {
        while *pos < tokens.len() {
            if tokens[*pos].0 == Token::Dot {
                *pos += 1;
                return;
            }
            *pos += 1;
        }
    }

    /// Compute line number (1-based) from a byte offset in the source.
    fn line_number(&self, offset: usize) -> i64 {
        let offset = offset.min(self.source.len());
        self.source[..offset].chars().filter(|&c| c == '\n').count() as i64 + 1
    }

    /// Track the module name from a `-module(name).` attribute.
    fn track_module_name(&mut self, tokens: &[(Token, Span)], minus_pos: usize) {
        // Pattern: Minus, KwModule, LParen, Atom/QuotedAtom, RParen, Dot
        let mut i = minus_pos + 1; // skip Minus
        if i >= tokens.len() {
            return;
        }
        i += 1; // skip 'module' keyword
        if i >= tokens.len() || tokens[i].0 != Token::LParen {
            return;
        }
        i += 1; // skip '('
        if i >= tokens.len() {
            return;
        }
        if let Some(name) = self.token_text(&tokens[i]) {
            let name = if tokens[i].0 == Token::QuotedAtom {
                crate::escape::unescape(&name)
            } else {
                name
            };
            let name_span = tokens[i].1;
            self.module_name = Some((name, name_span, self.include_depth));
        }
    }

    // -----------------------------------------------------------------------
    // Directive parsing
    // -----------------------------------------------------------------------

    /// Parse `-define(NAME, Body).` or `-define(NAME(Args), Body).`
    fn parse_define(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
    ) -> Result<(), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'define'

        // Expect '('
        if *pos >= tokens.len() || tokens[*pos].0 != Token::LParen {
            return Err(ParseError::UnexpectedToken {
                expected: "'(' after -define".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1; // skip '('

        // Read macro name
        if *pos >= tokens.len() {
            return Err(ParseError::UnexpectedEof {
                position: tokens.last().map(|t| t.1.end).unwrap_or(0),
            });
        }
        let macro_name =
            self.macro_name_text(&tokens[*pos])
                .ok_or_else(|| ParseError::UnexpectedToken {
                    expected: "macro name (atom or variable)".into(),
                    found: self.current_desc(tokens, *pos),
                    span: tokens[*pos].1,
                    hint: None,
                })?;
        *pos += 1;

        // Check if function-like: next token is '(' immediately (no comma)
        let macro_def = if *pos < tokens.len() && tokens[*pos].0 == Token::LParen {
            // Function-like macro: -define(NAME(Arg1, Arg2), Body).
            *pos += 1; // skip '('
            let mut params = Vec::new();
            if *pos < tokens.len() && tokens[*pos].0 != Token::RParen {
                params.push(self.expect_variable_name(tokens, pos)?);
                while *pos < tokens.len() && tokens[*pos].0 == Token::Comma {
                    *pos += 1; // skip ','
                    params.push(self.expect_variable_name(tokens, pos)?);
                }
            }
            // Expect ')'
            if *pos >= tokens.len() || tokens[*pos].0 != Token::RParen {
                return Err(ParseError::UnexpectedToken {
                    expected: "')' closing macro parameters".into(),
                    found: self.current_desc(tokens, *pos),
                    span: self.current_span_or(tokens, *pos, start_span),
                    hint: None,
                });
            }
            *pos += 1; // skip ')'

            // Expect ','
            if *pos >= tokens.len() || tokens[*pos].0 != Token::Comma {
                return Err(ParseError::UnexpectedToken {
                    expected: "',' after macro parameters".into(),
                    found: self.current_desc(tokens, *pos),
                    span: self.current_span_or(tokens, *pos, start_span),
                    hint: None,
                });
            }
            *pos += 1; // skip ','

            // Read body tokens until ')' '.' with proper nesting
            let body = self.read_macro_body(tokens, pos)?;
            MacroDef::Function {
                params,
                body,
                source: Rc::from(self.source),
                source_depth: self.include_depth,
            }
        } else if *pos < tokens.len() && tokens[*pos].0 == Token::Comma {
            // Object-like macro with body: -define(NAME, Body).
            *pos += 1; // skip ','
            let body = self.read_macro_body(tokens, pos)?;
            MacroDef::Object {
                body,
                source: Rc::from(self.source),
                source_depth: self.include_depth,
            }
        } else if *pos < tokens.len() && tokens[*pos].0 == Token::RParen {
            // Object-like macro with no body: -define(NAME).
            *pos += 1; // skip ')'
                       // Expect '.'
            if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
                *pos += 1; // skip '.'
            }
            MacroDef::Object {
                body: Vec::new(),
                source: Rc::from(self.source),
                source_depth: self.include_depth,
            }
        } else {
            return Err(ParseError::UnexpectedToken {
                expected: "',' or '(' or ')' after macro name".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        };

        // Only store the definition if we're in an active branch
        if self.is_active() {
            // Track the location of this macro definition for go-to-definition.
            // The span covers from the `-` of `-define` to the end of the last
            // consumed token (the `.` after `)`).
            let end_offset = if *pos > 0 {
                tokens[*pos - 1].1.end
            } else {
                start_span.end
            };
            let arity = match &macro_def {
                MacroDef::Function { params, .. } => Some(params.len() as u32),
                MacroDef::Object { .. } => None,
            };
            self.macro_locations.push(MacroLocation {
                name: macro_name.clone(),
                arity,
                combined_span: Span::new(start_span.start, end_offset),
            });
            self.macros
                .insert((macro_name, arity.map(|n| n as usize)), macro_def);
        }
        Ok(())
    }

    /// Read macro body tokens until the closing `)` `.` at depth 0.
    fn read_macro_body(
        &self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
    ) -> Result<Vec<(Token, Span)>, ParseError> {
        let mut body = Vec::new();
        let mut paren_depth = 0;

        while *pos < tokens.len() {
            let tok = &tokens[*pos].0;

            if *tok == Token::RParen && paren_depth == 0 {
                // This closes the -define(...)
                *pos += 1; // skip ')'
                           // Expect '.'
                if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
                    *pos += 1; // skip '.'
                }
                return Ok(body);
            }

            match tok {
                Token::LParen => paren_depth += 1,
                Token::RParen => paren_depth -= 1,
                _ => {}
            }

            body.push(tokens[*pos].clone());
            *pos += 1;
        }

        Err(ParseError::UnexpectedEof {
            position: tokens.last().map(|t| t.1.start).unwrap_or(0),
        })
    }

    /// Parse `-undef(NAME).`
    fn parse_undef(&mut self, tokens: &[(Token, Span)], pos: &mut usize) -> Result<(), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'undef'

        // Expect '('
        if *pos >= tokens.len() || tokens[*pos].0 != Token::LParen {
            return Err(ParseError::UnexpectedToken {
                expected: "'(' after -undef".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;

        // Read macro name
        if *pos >= tokens.len() {
            return Err(ParseError::UnexpectedEof {
                position: tokens.last().map(|t| t.1.end).unwrap_or(0),
            });
        }
        let macro_name =
            self.macro_name_text(&tokens[*pos])
                .ok_or_else(|| ParseError::UnexpectedToken {
                    expected: "macro name".into(),
                    found: self.current_desc(tokens, *pos),
                    span: tokens[*pos].1,
                    hint: None,
                })?;
        *pos += 1;

        // Expect ')' '.'
        if *pos >= tokens.len() || tokens[*pos].0 != Token::RParen {
            return Err(ParseError::UnexpectedToken {
                expected: "')'".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;
        if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
            *pos += 1;
        }

        if self.is_active() {
            self.macros.retain(|(name, _), _| name != &macro_name);
        }
        Ok(())
    }

    /// Evaluate a constant conditional using the normal expression parser.
    /// Unsupported expressions are rejected rather than selecting a wrong branch.
    fn parse_if(&mut self, tokens: &[(Token, Span)], pos: &mut usize) -> Result<(), ParseError> {
        let start = tokens[*pos].1;
        let parent_active = self.is_active();
        let active = self.eval_if_condition(tokens, pos, parent_active)?;
        self.cond_stack.push(CondState {
            active: parent_active && active,
            seen_else: false,
            if_was_true: active,
            open_span: start,
        });
        Ok(())
    }

    /// `-elif(Cond).` selects its branch only when no earlier branch of the
    /// same conditional did, and its condition is not evaluated otherwise
    /// (OTP's epp skips it, so it may mention undefined macros).
    fn parse_elif(&mut self, tokens: &[(Token, Span)], pos: &mut usize) -> Result<(), ParseError> {
        let start = tokens[*pos].1;
        let Some(cond) = self.cond_stack.last() else {
            return Err(ParseError::UnexpectedDirective {
                directive: "elif".into(),
                span: start,
            });
        };
        if cond.seen_else {
            return Err(ParseError::UnexpectedDirective {
                directive: "elif (after else)".into(),
                span: start,
            });
        }
        let earlier_taken = cond.if_was_true;
        let parent_active = self.cond_stack[..self.cond_stack.len() - 1]
            .iter()
            .all(|c| c.active);
        let active = self.eval_if_condition(tokens, pos, parent_active && !earlier_taken)?;
        let cond = self.cond_stack.last_mut().unwrap();
        cond.active = parent_active && !earlier_taken && active;
        cond.if_was_true = earlier_taken || active;
        Ok(())
    }

    /// Consume `-if(...).` or `-elif(...).` at `pos` and evaluate it when
    /// `evaluate` holds; a skipped condition is consumed unread.
    fn eval_if_condition(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        evaluate: bool,
    ) -> Result<bool, ParseError> {
        let start = tokens[*pos].1;
        *pos += 2;
        let begin = *pos;
        self.skip_to_dot(tokens, pos);
        let end = *pos;
        if !evaluate {
            return Ok(false);
        }
        let mut expanded = Vec::new();
        let mut i = begin;
        while i < end {
            if tokens[i].0 == Token::Question {
                let mut errors = Vec::new();
                expanded.extend(
                    self.expand_source_macro(tokens, &mut i, &mut errors)?
                        .tokens,
                );
                if let Some(error) = errors.into_iter().next() {
                    return Err(error);
                }
            } else {
                expanded.push(tokens[i].clone());
                i += 1;
            }
        }
        let mut parser =
            crate::parser::Parser::with_tokens(&self.combined_source, expanded, Default::default())
                .with_expansion_spans(&self.expansions);
        let expr = parser
            .parse_condition()
            .map_err(|error| self.expansions.map_error(error))?;
        let names = parser.atom_names();
        eval_condition(&expr, &names).ok_or(ParseError::UnexpectedToken {
            expected: "supported constant boolean expression in -if".into(),
            found: "unsupported conditional expression".into(),
            span: start,
            hint: None,
        })
    }

    /// Parse `-ifdef(NAME).` or `-ifndef(NAME).`
    fn parse_ifdef(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        negated: bool,
    ) -> Result<(), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'ifdef'/'ifndef'

        // Expect '('
        if *pos >= tokens.len() || tokens[*pos].0 != Token::LParen {
            return Err(ParseError::UnexpectedToken {
                expected: "'('".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;

        // Read macro name
        if *pos >= tokens.len() {
            return Err(ParseError::UnexpectedEof {
                position: tokens.last().map(|t| t.1.end).unwrap_or(0),
            });
        }
        let macro_name =
            self.macro_name_text(&tokens[*pos])
                .ok_or_else(|| ParseError::UnexpectedToken {
                    expected: "macro name".into(),
                    found: self.current_desc(tokens, *pos),
                    span: tokens[*pos].1,
                    hint: None,
                })?;
        *pos += 1;

        // Expect ')' '.'
        if *pos >= tokens.len() || tokens[*pos].0 != Token::RParen {
            return Err(ParseError::UnexpectedToken {
                expected: "')'".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;
        if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
            *pos += 1;
        }

        let is_defined = self.macros.keys().any(|(name, _)| name == &macro_name);
        let active = if negated { !is_defined } else { is_defined };

        // Track that this macro was referenced (for unused-macro detection).
        self.used_macros.insert(macro_name.clone());

        // If we're already in an inactive branch, this nested ifdef is also inactive
        let parent_active = self.is_active();

        self.cond_stack.push(CondState {
            active: parent_active && active,
            seen_else: false,
            if_was_true: active,
            open_span: start_span,
        });

        Ok(())
    }

    /// Parse `-else.`
    fn parse_else(&mut self, tokens: &[(Token, Span)], pos: &mut usize) -> Result<(), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'else'

        // Expect '.'
        if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
            *pos += 1;
        }

        let cond = self
            .cond_stack
            .last_mut()
            .ok_or(ParseError::UnexpectedDirective {
                directive: "else".into(),
                span: start_span,
            })?;

        if cond.seen_else {
            return Err(ParseError::UnexpectedDirective {
                directive: "else (duplicate)".into(),
                span: start_span,
            });
        }

        cond.seen_else = true;

        // Check if parent conditionals are active
        let parent_active = if self.cond_stack.len() > 1 {
            self.cond_stack[..self.cond_stack.len() - 1]
                .iter()
                .all(|c| c.active)
        } else {
            true
        };

        // Flip: if the if-branch was true, else is inactive, and vice versa
        let cond = self.cond_stack.last_mut().unwrap();
        cond.active = parent_active && !cond.if_was_true;

        Ok(())
    }

    /// Parse `-endif.`
    fn parse_endif(&mut self, tokens: &[(Token, Span)], pos: &mut usize) -> Result<(), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'endif'

        // Expect '.'
        if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
            *pos += 1;
        }

        if self.cond_stack.pop().is_none() {
            return Err(ParseError::UnexpectedDirective {
                directive: "endif".into(),
                span: start_span,
            });
        }

        Ok(())
    }

    /// Parse the `("path").` portion of an include directive and return the
    /// raw path string and its span.  Works for both `-include` and `-include_lib`.
    fn parse_include_path(
        &self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        directive: &str,
    ) -> Result<(String, Span), ParseError> {
        let start_span = tokens[*pos].1;
        *pos += 1; // skip '-'
        *pos += 1; // skip 'include' or 'include_lib'

        // Expect '('
        if *pos >= tokens.len() || tokens[*pos].0 != Token::LParen {
            return Err(ParseError::UnexpectedToken {
                expected: format!("'(' after -{directive}"),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;

        // Expect string literal with the file path
        if *pos >= tokens.len() || tokens[*pos].0 != Token::String {
            return Err(ParseError::UnexpectedToken {
                expected: "string literal (include path)".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        let include_span = tokens[*pos].1;
        let raw_path = &self.source[include_span.start..include_span.end];
        // Strip quotes
        let include_path_str = raw_path[1..raw_path.len() - 1].to_string();
        *pos += 1;

        // Expect ')' '.'
        if *pos >= tokens.len() || tokens[*pos].0 != Token::RParen {
            return Err(ParseError::UnexpectedToken {
                expected: "')'".into(),
                found: self.current_desc(tokens, *pos),
                span: self.current_span_or(tokens, *pos, start_span),
                hint: None,
            });
        }
        *pos += 1;
        if *pos < tokens.len() && tokens[*pos].0 == Token::Dot {
            *pos += 1;
        }

        Ok((include_path_str, include_span))
    }

    /// Process an included file: read, lex, preprocess, and merge into the
    /// parent's combined source.  Shared by `-include` and `-include_lib`.
    fn process_included_file(
        &mut self,
        include_path: &Path,
        include_span: Span,
    ) -> Result<AnnotatedTokens, ParseError> {
        // Read the included file
        let include_source = std::fs::read_to_string(include_path).map_err(|_| {
            self.missing_includes.push(include_path.to_path_buf());
            ParseError::IncludeError {
                path: include_path.display().to_string(),
                span: include_span,
            }
        })?;
        self.process_included_source(include_path, &include_source, include_span)
    }

    /// Lex, preprocess and merge the text of an included file.
    fn process_included_source(
        &mut self,
        include_path: &Path,
        include_source: &str,
        include_span: Span,
    ) -> Result<AnnotatedTokens, ParseError> {
        let mut child = Preprocessor::new(include_source, include_path);
        child.include_depth = self.include_depth + 1;
        let result = Lexer::lex_all(include_source).and_then(|tokens| {
            child.macros = self.macros.clone();
            child.module_name = self.module_name.clone();
            child.expansion_depth = self.expansion_depth;
            child.include_paths = self.include_paths.clone();
            child.app_include = self.app_include.clone();
            child.include_lib_resolver = self.include_lib_resolver.clone();
            child.bundled_includes = self.bundled_includes;
            child.preprocess(tokens)
        });

        // A failed include must still contribute its source and segments so
        // diagnostics can point into it, including into any nested headers.
        let span_offset = self.combined_source.len() + 1; // +1 for newline separator
        self.combined_source.push('\n');
        self.combined_source.push_str(&child.combined_source);

        // Incorporate the child's file segments with adjusted offsets.
        for mut seg in child.segments {
            seg.start += span_offset;
            seg.end += span_offset;
            self.segments.push(seg);
        }

        self.expansions.append(child.expansions, span_offset);
        self.missing_includes.extend(child.missing_includes);

        let tokens = result.map_err(|errors| {
            errors
                .into_iter()
                .next()
                .map(|mut error| {
                    error.map_span(|span| {
                        Span::new(span.start + span_offset, span.end + span_offset)
                    });
                    error
                })
                .unwrap_or_else(|| ParseError::IncludeError {
                    path: include_path.display().to_string(),
                    span: include_span,
                })
        })?;

        // Merge child's used macro names (for unused-macro detection).
        self.used_macros.extend(child.used_macros);

        // Merge child macro locations with adjusted spans.
        for mut loc in child.macro_locations {
            loc.combined_span = Span::new(
                loc.combined_span.start + span_offset,
                loc.combined_span.end + span_offset,
            );
            self.macro_locations.push(loc);
        }

        // Adjust macro body spans for macros newly defined by the child.
        // Inherited macros already have spans valid for the parent's
        // combined_source prefix, so they don't need adjustment.
        let mut combined = None;
        for def in child.macros.values_mut() {
            let (body, source, source_depth) = match def {
                MacroDef::Object {
                    body,
                    source,
                    source_depth,
                }
                | MacroDef::Function {
                    body,
                    source,
                    source_depth,
                    ..
                } => (body, source, source_depth),
            };
            if *source_depth == child.include_depth {
                for (_, span) in body {
                    span.start += span_offset;
                    span.end += span_offset;
                }
                *source = Rc::clone(
                    combined.get_or_insert_with(|| Rc::from(self.combined_source.as_str())),
                );
                *source_depth = self.include_depth;
            }
        }
        self.macros = child.macros;

        let mut adjusted = tokens;
        let shift = |span: &mut Span| {
            span.start += span_offset;
            span.end += span_offset;
        };
        for (_, span) in adjusted.tokens.iter_mut() {
            shift(span);
        }
        for (_, span) in adjusted.sites.iter_mut() {
            shift(span);
        }
        Ok(adjusted)
    }

    fn find_include(&mut self, path: &str) -> Option<PathBuf> {
        let path = Path::new(path);
        let parent = self.file_path.parent().unwrap_or(Path::new("."));
        // erlc under rebar3 searches the including file's directory, then the
        // application's own include folder, then the -I paths.
        let app_include = self
            .app_include
            .get_or_insert_with(|| own_app_include(&self.file_path))
            .clone()
            .filter(|_| !path.is_absolute());
        let extra = self.include_paths.iter().filter(|_| !path.is_absolute());
        let searched = std::iter::once(parent.to_path_buf())
            .chain(app_include)
            .chain(extra.cloned());
        for candidate in searched.map(|dir| dir.join(path)) {
            if candidate.exists() {
                return Some(candidate);
            }
            self.missing_includes.push(candidate);
        }
        None
    }

    fn parse_include(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
    ) -> Result<AnnotatedTokens, ParseError> {
        let (path, span) = self.parse_include_path(tokens, pos, "include")?;
        let resolved = self
            .find_include(&path)
            .ok_or_else(|| ParseError::IncludeError {
                path: self
                    .file_path
                    .parent()
                    .unwrap_or(Path::new("."))
                    .join(path)
                    .display()
                    .to_string(),
                span,
            })?;
        self.process_included_file(&resolved, span)
    }

    fn parse_include_lib(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
    ) -> Result<AnnotatedTokens, ParseError> {
        let (path, span) = self.parse_include_path(tokens, pos, "include_lib")?;
        let library = self
            .include_lib_resolver
            .as_ref()
            .and_then(|resolve| resolve(&path));
        if let Some(resolved) = library.as_ref().filter(|path| path.is_file()) {
            return self.process_included_file(resolved, span);
        }
        self.missing_includes.extend(library);
        if let Some(resolved) = self.find_include(&path) {
            return self.process_included_file(&resolved, span);
        }
        if let Some((_, source)) = self.bundled_includes.iter().find(|(name, _)| *name == path) {
            let shown = PathBuf::from(format!("<nera>/{path}"));
            return self.process_included_source(&shown, source, span);
        }
        Err(ParseError::IncludeError { path, span })
    }

    // -----------------------------------------------------------------------
    // Macro expansion
    // -----------------------------------------------------------------------

    fn expand_source_macro(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        errors: &mut Vec<ParseError>,
    ) -> Result<AnnotatedTokens, ParseError> {
        let source_tokens = &tokens[*pos..];
        let first_nested_error = errors.len();
        let expanded = self.expand_macro(tokens, pos, errors, None, source_tokens, &[]);
        for error in &mut errors[first_nested_error..] {
            error.map_span(|span| self.expansions.origin(span));
        }
        expanded.map_err(|error| self.expansions.map_error(error))
    }

    fn append_expansion(&mut self, text: &str, invocation: Span, spelling: Option<Span>) -> Span {
        let invocation = self.expansions.origin(invocation);
        // The parser needs the expansion spelling, but reports errors at its use.
        self.expansions
            .spell(&mut self.combined_source, text, invocation, spelling)
    }

    fn copy_foreign_tokens(&mut self, body: &mut [(Token, Span)], source: &str, invocation: Span) {
        for (_, span) in body {
            *span = self.append_expansion(
                source.get(span.start..span.end).unwrap_or(""),
                invocation,
                None,
            );
        }
    }

    fn expand_macro(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        errors: &mut Vec<ParseError>,
        substituted_name: Option<Span>,
        source_tokens: &[(Token, Span)],
        sites: &[(usize, Span)],
    ) -> Result<AnnotatedTokens, ParseError> {
        let start = *pos;
        let outermost = self.expansion_site.is_none();
        if outermost {
            self.expansion_site = Some(self.expansions.origin(tokens[*pos].1).start);
        }
        let expanded =
            self.expand_macro_tokens(tokens, pos, errors, substituted_name, source_tokens, sites);
        if outermost {
            self.expansion_site = None;
        }
        let expanded = expanded?;
        if let (
            [(Token::Atom | Token::QuotedAtom | Token::KwThrow | Token::KwTrue | Token::KwFalse, _)],
            Some((Token::LParen, open)),
        ) = (expanded.tokens.as_slice(), tokens.get(*pos))
        {
            // Substitution preserves the spans of written arguments. A run of
            // those original tokens distinguishes an invocation from a call
            // assembled out of macro body tokens or separate arguments.
            let invocation = &tokens[start..=*pos];
            let question = invocation[0].1.start;
            let written = source_tokens
                .binary_search_by_key(&question, |(_, span)| span.start)
                .ok()
                .and_then(|index| source_tokens.get(index..index + invocation.len()));
            if written.is_some_and(|written| written == invocation) {
                self.expansions
                    .call_aliases
                    .insert(open.start, Span::new(question, self.source.len()));
            }
        }
        Ok(expanded)
    }

    /// Expand a `?MACRO` or `?MACRO(args)` invocation.
    ///
    /// `pos` points to the `?` token. On success, `pos` is advanced past the
    /// macro invocation and the expanded tokens are returned.
    fn expand_macro_tokens(
        &mut self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        errors: &mut Vec<ParseError>,
        substituted_name: Option<Span>,
        source_tokens: &[(Token, Span)],
        sites: &[(usize, Span)],
    ) -> Result<AnnotatedTokens, ParseError> {
        let question_span = tokens[*pos].1;
        *pos += 1; // skip '?'

        if *pos >= tokens.len() {
            return Err(ParseError::UnexpectedEof {
                position: tokens.last().map(|t| t.1.end).unwrap_or(0),
            });
        }

        let name_span = tokens[*pos].1;
        let stacktrace_origin =
            stacktrace_site(sites, *pos).unwrap_or_else(|| self.expansions.origin(name_span));
        let macro_name = Self::macro_name_text_in(&tokens[*pos], &self.combined_source)
            .ok_or_else(|| ParseError::UnexpectedToken {
                expected: "macro name after '?'".into(),
                found: self.current_desc(tokens, *pos),
                span: tokens[*pos].1,
                hint: None,
            })?;
        *pos += 1; // skip the macro name

        let combined_span = question_span.merge(name_span);
        let question_origin = self.expansions.origin(question_span);
        let name_origin = self.expansions.origin(name_span);
        let error_span = substituted_name
            .map(|span| self.expansions.origin(span))
            .unwrap_or_else(|| {
                match (question_origin != question_span, name_origin != name_span) {
                    // In a substituted macro name, prefer the actual argument to the copied punctuation.
                    (true, false) => name_origin,
                    (false, true) => question_origin,
                    _ => question_origin.merge(name_origin),
                }
            });

        // Decode built-ins from the original spelling before attaching a diagnostic origin.
        let builtin = |this: &mut Self, token, span: Span| {
            let span = if let Some(argument) = substituted_name {
                // Reserve a distinct offset, but borrow the existing spelling. A
                // substituted name can be far from the question mark it follows.
                this.append_expansion("", argument, Some(span))
            } else {
                span
            };
            Ok(AnnotatedTokens::one(token, span, stacktrace_origin))
        };
        match macro_name.as_str() {
            "MODULE" | "MODULE_STRING" => {
                if let Some((ref mod_name, mod_span, depth)) = self.module_name {
                    if macro_name == "MODULE_STRING" {
                        // The parser reads a string token's value from its
                        // spelling between the quotes, so spell the module
                        // name as a string literal.
                        let literal = Self::quote_text(mod_name, '"');
                        let span = self.append_expansion(&literal, combined_span, None);
                        return builtin(self, Token::String, span);
                    }
                    // The parser reads an atom token's spelling literally and
                    // decodes a quoted one, so spell the name as the atom epp
                    // substitutes: bare when it can be, quoted otherwise.
                    let (token, spelling) = if crate::token::atom_needs_quoting(mod_name) {
                        (Token::QuotedAtom, Self::quote_text(mod_name, '\''))
                    } else {
                        (Token::Atom, mod_name.clone())
                    };
                    // Borrow the declaration's spelling where it reads the same,
                    // so diagnostics point at the -module attribute; a bare
                    // spelling may sit inside the declaration's quotes.
                    let declared = if depth == self.include_depth {
                        self.combined_source.get(mod_span.start..mod_span.end)
                    } else {
                        None
                    };
                    let borrowed = match declared {
                        Some(text) if text == spelling => Some(mod_span),
                        Some(text)
                            if text
                                .strip_prefix('\'')
                                .and_then(|text| text.strip_suffix('\''))
                                == Some(spelling.as_str()) =>
                        {
                            Some(Span::new(mod_span.start + 1, mod_span.end - 1))
                        }
                        _ => None,
                    };
                    let span = match borrowed {
                        Some(span) => span,
                        None => self.append_expansion(&spelling, name_span, None),
                    };
                    return builtin(self, token, span);
                }
                // MODULE not set yet — output as an atom (the parser will handle it)
                return builtin(self, Token::Atom, combined_span);
            }
            "LINE" => {
                let written = source_tokens
                    .binary_search_by_key(&question_span.start, |(_, span)| span.start)
                    .is_ok();
                let at = match self.expansion_site {
                    Some(site) if !written => site,
                    _ => self.expansions.origin(question_span).start,
                };
                let line = self.line_number(at);
                return builtin(self, Token::Integer(line), combined_span);
            }
            "FILE" => {
                let literal = Self::quote_text(&self.file_macro_value(), '"');
                let span = self.append_expansion(&literal, combined_span, None);
                return builtin(self, Token::String, span);
            }
            "FUNCTION_NAME" => {
                return builtin(self, Token::MacroFunctionName, combined_span);
            }
            "FUNCTION_ARITY" => {
                return builtin(self, Token::MacroFunctionArity, combined_span);
            }
            _ => {}
        }

        // Look up user-defined macro
        let mut args = Vec::new();
        let arity = if self.macros.contains_key(&(macro_name.clone(), None)) {
            None
        } else if *pos < tokens.len() && tokens[*pos].0 == Token::LParen {
            *pos += 1;
            args = self.parse_macro_args(tokens, pos, sites)?;
            Some(args.len())
        } else {
            None
        };
        let macro_def = self
            .macros
            .get(&(macro_name.clone(), arity))
            .cloned()
            .ok_or_else(|| ParseError::UndefinedMacro {
                name: macro_name.clone(),
                span: error_span,
            })?;

        // Track that this macro was referenced (for unused-macro detection).
        self.used_macros.insert(macro_name.clone());

        match macro_def {
            MacroDef::Object {
                mut body,
                source,
                source_depth,
            } => {
                if source_depth != self.include_depth {
                    self.copy_foreign_tokens(&mut body, &source, name_span);
                }
                if self.expansion_depth >= MAX_EXPANSION_DEPTH {
                    return Err(ParseError::MacroRecursion {
                        name: macro_name,
                        span: error_span,
                    });
                }
                self.expansion_depth += 1;
                let sites = (0..body.len())
                    .map(|index| (index, stacktrace_origin))
                    .collect();
                let body = AnnotatedTokens {
                    tokens: body,
                    sites,
                };
                let expanded = self.expand_nested_tokens(&body, &[], errors, source_tokens)?;
                self.expansion_depth -= 1;
                Ok(expanded)
            }
            MacroDef::Function {
                params,
                mut body,
                source,
                source_depth,
            } => {
                if source_depth != self.include_depth {
                    self.copy_foreign_tokens(&mut body, &source, name_span);
                }
                let (substituted, origins) =
                    self.substitute_params(&body, &params, &args, name_span, stacktrace_origin);

                if self.expansion_depth >= MAX_EXPANSION_DEPTH {
                    return Err(ParseError::MacroRecursion {
                        name: macro_name,
                        span: error_span,
                    });
                }
                self.expansion_depth += 1;
                let expanded =
                    self.expand_nested_tokens(&substituted, &origins, errors, source_tokens)?;
                self.expansion_depth -= 1;
                Ok(expanded)
            }
        }
    }

    /// Parse macro arguments: comma-separated groups of tokens with proper nesting.
    fn parse_macro_args(
        &self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
        sites: &[(usize, Span)],
    ) -> Result<Vec<AnnotatedTokens>, ParseError> {
        let mut args = Vec::new();
        let mut current_arg = AnnotatedTokens::default();
        let mut depth = 0;
        let mut block_depth = 0;

        while *pos < tokens.len() {
            let tok = &tokens[*pos].0;

            if *tok == Token::RParen && depth == 0 && block_depth == 0 {
                // End of arguments
                if !current_arg.tokens.is_empty() || !args.is_empty() {
                    args.push(current_arg);
                }
                *pos += 1; // skip ')'
                return Ok(args);
            }

            if *tok == Token::Comma && depth == 0 && block_depth == 0 {
                args.push(std::mem::take(&mut current_arg));
                *pos += 1;
                continue;
            }

            match tok {
                Token::LParen | Token::LBrace | Token::LBracket | Token::BinOpen => depth += 1,
                Token::RParen | Token::RBrace | Token::RBracket | Token::BinClose => depth -= 1,
                Token::KwBegin
                | Token::KwCase
                | Token::KwIf
                | Token::KwReceive
                | Token::KwTry
                | Token::KwMaybe => block_depth += 1,
                // Function references have no `end`; anonymous and named funs do.
                Token::KwFun
                    if matches!(tokens.get(*pos + 1).map(|t| &t.0), Some(Token::LParen))
                        || (matches!(
                            tokens.get(*pos + 1).map(|t| &t.0),
                            Some(Token::Variable | Token::Atom | Token::QuotedAtom)
                        ) && matches!(
                            tokens.get(*pos + 2).map(|t| &t.0),
                            Some(Token::LParen)
                        )) =>
                {
                    block_depth += 1;
                }
                Token::KwEnd if block_depth > 0 => block_depth -= 1,
                _ => {}
            }

            let site = stacktrace_site(sites, *pos)
                .unwrap_or_else(|| self.expansions.origin(tokens[*pos].1));
            current_arg.push(tokens[*pos].clone(), Some(site));
            *pos += 1;
        }

        Err(ParseError::UnexpectedEof {
            position: tokens.last().map(|t| t.1.end).unwrap_or(0),
        })
    }

    fn file_macro_value(&self) -> String {
        let path = self.file_path.as_path();
        // erlc shortens paths under its working directory without resolving
        // symlinks or `..`. Keep this spelling separate from include lookup.
        let relative = if path.is_absolute() {
            std::env::current_dir()
                .ok()
                .and_then(|cwd| path.strip_prefix(cwd).ok())
        } else {
            None
        };
        let normalized: PathBuf = relative
            .unwrap_or(path)
            .components()
            .filter(|part| *part != Component::CurDir)
            .collect();
        if cfg!(windows) {
            normalized.to_string_lossy().replace('\\', "/")
        } else {
            normalized.to_string_lossy().into_owned()
        }
    }

    fn quote_text(text: &str, delimiter: char) -> String {
        format!(
            "{delimiter}{}{delimiter}",
            crate::escape::escape_literal(text, Some(delimiter))
        )
    }

    fn stringify_token(token: &Token, raw: &str) -> String {
        match token {
            Token::Char(value) => {
                let c = char::from_u32(*value as u32).unwrap();
                if c == ' ' {
                    return "$\\s".into();
                }
                format!("${}", crate::escape::escape_literal(&c.to_string(), None))
            }
            Token::Integer(value) => value.to_string(),
            Token::BigInteger(value) => value.clone(),
            Token::Float(value) => {
                if !value.is_finite() {
                    return raw.to_string();
                }
                let mut fixed = value.to_string();
                if !fixed.contains('.') {
                    fixed.push_str(".0");
                }
                let scientific = format!("{value:e}");
                let (mantissa, exponent) = scientific.split_once('e').unwrap();
                let scientific = format!(
                    "{}{}e{}",
                    mantissa,
                    if mantissa.contains('.') { "" } else { ".0" },
                    exponent
                );
                if value.abs() >= 9_007_199_254_740_992.0 || scientific.len() < fixed.len() {
                    scientific
                } else {
                    fixed
                }
            }
            Token::String | Token::QuotedAtom => {
                let text = crate::escape::unescape(&raw[1..raw.len() - 1]);
                if *token == Token::QuotedAtom && !crate::token::atom_needs_quoting(&text) {
                    return text;
                }
                Self::quote_text(&text, if *token == Token::String { '"' } else { '\'' })
            }
            _ => raw.to_string(),
        }
    }

    /// Substitute parameter references in body tokens with argument tokens.
    fn substitute_params(
        &mut self,
        body: &[(Token, Span)],
        params: &[String],
        args: &[AnnotatedTokens],
        invocation: Span,
        mut site: Span,
    ) -> SubstitutedBody {
        let mut result = AnnotatedTokens::default();
        let mut origins = Vec::new();
        let mut pos = 0;
        while pos < body.len() {
            // ??Parameter quotes the unexpanded argument token sequence.
            if pos + 2 < body.len()
                && body[pos].0 == Token::Question
                && body[pos + 1].0 == Token::Question
                && body[pos + 2].0 == Token::Variable
            {
                let span = body[pos + 2].1;
                if let Some(name) = self.combined_source.get(span.start..span.end) {
                    if let Some(index) = params.iter().position(|p| p == name) {
                        let text = args[index]
                            .tokens
                            .iter()
                            .map(|(token, span)| {
                                let raw =
                                    self.combined_source.get(span.start..span.end).unwrap_or("");
                                Self::stringify_token(token, raw)
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        let quoted = Self::quote_text(&text, '"');
                        let span = self.append_expansion(&quoted, invocation, None);
                        result.push((Token::String, span), Some(site));
                        pos += 3;
                        continue;
                    }
                }
            }
            let (tok, span) = &body[pos];
            if *tok == Token::Variable {
                if let Some(name) = self.combined_source.get(span.start..span.end) {
                    if let Some(index) = params.iter().position(|p| p == name) {
                        let argument = &args[index];
                        if let (Some((Token::Question, _)), Some((_, name_span))) =
                            (result.tokens.last(), argument.tokens.first())
                        {
                            origins.push((result.tokens.len() - 1, *name_span));
                        }
                        let offset = result.tokens.len();
                        result.sites.extend(
                            argument
                                .sites
                                .iter()
                                .map(|(index, span)| (index + offset, *span)),
                        );
                        result.tokens.extend(argument.tokens.iter().cloned());
                        // OTP annotates subsequent body tokens with the last
                        // argument token, not necessarily the invocation line.
                        if let Some((_, last_site)) = argument.sites.last() {
                            site = *last_site;
                        }
                        pos += 1;
                        continue;
                    }
                }
            }
            result.push(body[pos].clone(), Some(site));
            pos += 1;
        }
        (result, origins)
    }

    fn expand_nested_tokens(
        &mut self,
        body: &AnnotatedTokens,
        origins: &[(usize, Span)],
        errors: &mut Vec<ParseError>,
        source_tokens: &[(Token, Span)],
    ) -> Result<AnnotatedTokens, ParseError> {
        let tokens = &body.tokens;
        let mut output = AnnotatedTokens::default();
        let mut pos = 0;

        while pos < tokens.len() {
            if tokens[pos].0 == Token::Question {
                let origin = origins
                    .binary_search_by_key(&pos, |(token, _)| *token)
                    .ok()
                    .map(|index| origins[index].1);
                match self.expand_macro(
                    tokens,
                    &mut pos,
                    errors,
                    origin,
                    source_tokens,
                    &body.sites,
                ) {
                    Ok(expanded) => {
                        output.append(expanded);
                        continue;
                    }
                    Err(e) => {
                        errors.push(e);
                        pos += 1;
                        continue;
                    }
                }
            }
            output.push(tokens[pos].clone(), stacktrace_site(&body.sites, pos));
            pos += 1;
        }

        Ok(output)
    }

    // -----------------------------------------------------------------------
    // Token description helpers (for error messages)
    // -----------------------------------------------------------------------

    fn current_desc(&self, tokens: &[(Token, Span)], pos: usize) -> String {
        if pos >= tokens.len() {
            "end of file".to_string()
        } else {
            tokens[pos].0.description().to_string()
        }
    }

    fn current_span_or(&self, tokens: &[(Token, Span)], pos: usize, fallback: Span) -> Span {
        if pos < tokens.len() {
            tokens[pos].1
        } else {
            fallback
        }
    }

    /// Read a variable name token, returning the text.
    fn expect_variable_name(
        &self,
        tokens: &[(Token, Span)],
        pos: &mut usize,
    ) -> Result<String, ParseError> {
        if *pos >= tokens.len() {
            return Err(ParseError::UnexpectedEof {
                position: tokens.last().map(|t| t.1.end).unwrap_or(0),
            });
        }
        let (ref tok, ref span) = tokens[*pos];
        match tok {
            Token::Variable => {
                let name = self.source[span.start..span.end].to_string();
                *pos += 1;
                Ok(name)
            }
            _ => Err(ParseError::UnexpectedToken {
                expected: "variable name".into(),
                found: tok.description().to_string(),
                span: *span,
                hint: None,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use std::path::PathBuf;

    fn preprocess(source: &str) -> Result<Vec<(Token, Span)>, Vec<ParseError>> {
        let tokens = Lexer::lex_all(source)?;
        let path = PathBuf::from("test.erl");
        let mut pp = Preprocessor::new(source, &path);
        pp.process(tokens).map(|result| result.tokens)
    }

    fn token_kinds(tokens: &[(Token, Span)]) -> Vec<Token> {
        tokens.iter().map(|(t, _)| t.clone()).collect()
    }

    fn include_fixture_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("nera-preproc-")
            .tempdir()
            .expect("create preprocessor include fixture directory")
    }

    #[test]
    fn test_simple_object_macro() {
        let src = "-define(FOO, 42).\nstart() -> ?FOO.";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // Should contain: Atom(start) LParen RParen Arrow Integer(42) Dot
        assert!(kinds.contains(&Token::Integer(42)));
        // Should NOT contain Question
        assert!(!kinds.contains(&Token::Question));
    }

    #[test]
    fn test_object_macro_no_body() {
        let src = "-define(DEBUG).\n-ifdef(DEBUG).\nfoo() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // foo() -> ok. should be present
        assert!(kinds.contains(&Token::Arrow));
    }

    /// OTP 29 readings: erlc rejects a float literal beyond the float range
    /// as an illegal float in active code, an unused macro definition and an
    /// `-if` condition included, and ignores it in a skipped section.
    #[test]
    fn illegal_float_only_in_active_code() {
        let digits_309 = format!("1{}.0", "0".repeat(309));
        for literal in [
            "1.0e309",
            "1.7976931348623159e308",
            "9.9e99999999999",
            &digits_309,
        ] {
            for (prefix, suffix) in [
                ("f() -> ", "."),
                ("-define(BIG, ", ").\nf() -> ok."),
                ("-if(", " > 1).\n-endif.\nf() -> ok."),
            ] {
                let source = format!("{prefix}{literal}{suffix}");
                let start = prefix.len();
                let expected = Span::new(start, start + literal.len());
                let errors = preprocess(&source).unwrap_err();
                let floats: Vec<Span> = errors
                    .iter()
                    .filter_map(|error| match error {
                        ParseError::InvalidFloat { span } => Some(*span),
                        _ => None,
                    })
                    .collect();
                assert_eq!(floats, vec![expected], "{source}: {errors:?}");
            }
        }
        let skipped = "-ifdef(UNDEF).\nbig() -> 1.0e309.\n-endif.\n\
                       -if(false).\nbig() -> 1.0e309.\n-endif.\n\
                       -define(D, 1).\n-ifdef(D).\nf() -> ok.\n-else.\nbig() -> 1.0e309.\n-endif.\n\
                       -ifdef(UNDEF).\n-ifdef(D).\nbig() -> 1.0e309.\n-endif.\n-define(BIG, 1.0e309).\n-endif.\n";
        let tokens = preprocess(skipped).unwrap();
        assert_eq!(
            token_kinds(&tokens),
            token_kinds(&Lexer::lex_all("f() -> ok.").unwrap())
        );
    }

    #[test]
    fn macro_args_keep_begin_block_commas() {
        let source = "-define(PAIR(A, B), {A, B}). test() -> ?PAIR(begin X = 1, X + 1 end, 3).";
        let result = preprocess(source);
        assert!(
            result.is_ok(),
            "block commas must not change macro arity: {result:?}"
        );
        assert_eq!(
            token_kinds(&result.unwrap()),
            token_kinds(&Lexer::lex_all("test() -> {begin X = 1, X + 1 end, 3}.").unwrap())
        );
    }

    #[test]
    fn macro_args_keep_nested_blocks_and_fun_references() {
        let expressions = [
            "begin case 1 of 1 -> A = 2, A end, 3 end",
            "case 1 of 1 -> A = 2, A end",
            "if true -> A = 2, A end",
            "receive A -> B = A, B after 0 -> C = 2, C end",
            "try A = 2, A catch _:_ -> B = 3, B after ok end",
            "fun(A) -> B = A, B end",
            "fun Loop(0) -> ok; Loop(N) -> A = N - 1, Loop(A) end",
            "begin F = fun local/1, G = fun erlang:abs/1, {F, G} end",
            "fun local/1",
            "fun erlang:abs/1",
            "fun M:F/A",
            "maybe {ok, A} ?= {ok, 1}, A else _ -> 0 end",
        ];
        for expr in expressions {
            let source = format!("-define(PAIR(A, B), {{A, B}}). test() -> ?PAIR({expr}, 9).");
            let result = preprocess(&source).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
            let expected = Lexer::lex_all(&format!("test() -> {{{expr}, 9}}.")).unwrap();
            assert_eq!(token_kinds(&result), token_kinds(&expected), "{expr}");
        }
    }

    #[test]
    fn test_function_macro() {
        let src = "-define(ADD(X, Y), X + Y).\nstart() -> ?ADD(1, 2).";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // Should see: start ( ) -> 1 + 2 .
        assert!(kinds.contains(&Token::Plus));
        assert!(kinds.contains(&Token::Integer(1)));
        assert!(kinds.contains(&Token::Integer(2)));
    }

    #[test]
    fn constant_conditionals_and_invalid_conditions() {
        for condition in [
            "true",
            "2 >= 1",
            "(1 < 2) andalso not false",
            "false orelse true",
        ] {
            let source =
                format!("-if({condition}). test() -> selected. -else. test() -> ?MISSING. -endif.");
            assert!(preprocess(&source).is_ok(), "{condition}");
        }
        for condition in ["false", "2 < 1", "true andalso false"] {
            let source =
                format!("-if({condition}). test() -> ?MISSING. -else. test() -> selected. -endif.");
            assert!(preprocess(&source).is_ok(), "{condition}");
        }
        assert!(preprocess(
            "-if(false). -if(?MISSING > 0). test() -> ?NO. -endif. -else. test() -> ok. -endif."
        )
        .is_ok());
        for source in [
            "-if(true, false). test() -> ok. -endif.",
            "-if true. test() -> ok. -endif.",
            "-if(erlang:self()). test() -> ok. -endif.",
            "-if(1). test() -> ok. -endif.",
            "-if(?MISSING >= 25). test() -> ok. -endif.",
        ] {
            assert!(preprocess(source).is_err(), "{source}");
        }
    }

    #[test]
    fn elif_selects_first_true_branch_and_skips_later_conditions() {
        // OTP 29 epp semantics: later -elif conditions are not evaluated once
        // a branch was taken, so they may use undefined macros.
        let tokens = |source: &str| -> Vec<Token> {
            preprocess(source)
                .unwrap()
                .into_iter()
                .map(|(t, _)| t)
                .collect()
        };
        let pick = |source: &str, n: i64| tokens(source).contains(&Token::Integer(n));
        let chain = "-if(false). t() -> 1. -elif(true). t() -> 2. -elif(?MISSING > 0). t() -> 3. -else. t() -> 4. -endif.";
        assert!(pick(chain, 2) && !pick(chain, 1) && !pick(chain, 3) && !pick(chain, 4));
        let first = "-if(true). t() -> 1. -elif(true). t() -> 2. -endif.";
        assert!(pick(first, 1) && !pick(first, 2));
        let fallthrough = "-if(false). t() -> 1. -elif(false). t() -> 2. -else. t() -> 4. -endif.";
        assert!(pick(fallthrough, 4) && !pick(fallthrough, 2));
        let nested = "-if(false). -if(true). t() -> 1. -elif(true). t() -> 2. -endif. -elif(true). t() -> 5. -endif.";
        assert!(pick(nested, 5) && !pick(nested, 1) && !pick(nested, 2));
        for source in ["-elif(true).", "-if(true). -else. -elif(true). -endif."] {
            assert!(preprocess(source).is_err(), "{source}");
        }
    }

    #[test]
    fn otp_release_selects_header_branches() {
        let dir = include_fixture_dir();
        std::fs::write(
            dir.path().join("version.hrl"),
            "-if(?OTP_RELEASE >= 25). -define(PEER, modern). -else. -define(PEER, legacy). -endif.",
        )
        .unwrap();
        let source = "-include(\"version.hrl\"). test() -> {?OTP_RELEASE, ?PEER}.";
        for (release, expected) in [(24, "legacy"), (29, "modern")] {
            let mut pp = Preprocessor::new(source, &dir.path().join("probe.erl"));
            pp.set_otp_release(release);
            let tokens = pp.process(Lexer::lex_all(source).unwrap()).unwrap().tokens;
            let combined = pp.take_combined_source();
            assert!(tokens
                .iter()
                .any(|(t, _)| *t == Token::Integer(release.into())));
            assert!(tokens
                .iter()
                .any(|(t, span)| *t == Token::Atom && &combined[span.start..span.end] == expected));
        }
    }

    #[test]
    fn test_predefined_line() {
        let src = "-module(test).\nstart() -> ?LINE.";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // ?LINE on line 2 should produce an integer
        let has_integer = kinds.iter().any(|t| matches!(t, Token::Integer(2)));
        assert!(
            has_integer,
            "Expected integer 2 for ?LINE, got: {:?}",
            kinds
        );
    }

    #[test]
    fn line_inside_a_macro_body_is_the_invocation_line() {
        // erlc reports the line of the outermost ?MACRO use, not the -define line.
        let src = "-module(test).\n-define(HERE, ?LINE).\n-define(NEST, {?HERE, ?LINE}).\n\nf() -> ?HERE.\ng() -> ?NEST.\n";
        let ints: Vec<i64> = token_kinds(&preprocess(src).unwrap())
            .into_iter()
            .filter_map(|t| {
                if let Token::Integer(n) = t {
                    Some(n)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(ints, vec![5, 6, 6]);
    }

    #[test]
    fn bundled_include_lib_resolves_without_an_otp_install() {
        static BUNDLE: &[(&str, &str)] = &[("kernel/include/demo.hrl", "-define(DEMO, 7).\n")];
        let src = "-module(test).\n-include_lib(\"kernel/include/demo.hrl\").\nf() -> ?DEMO.\n";
        let mut pp = Preprocessor::new(src, Path::new("test.erl"));
        pp.set_bundled_includes(BUNDLE);
        let tokens = pp.process(Lexer::lex_all(src).unwrap()).unwrap().tokens;
        assert!(token_kinds(&tokens).contains(&Token::Integer(7)));
    }

    #[test]
    fn test_predefined_module() {
        let src = "-module(mymod).\nstart() -> ?MODULE.";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // ?MODULE should produce an Atom token
        // Count atoms — there should be at least one from ?MODULE expansion
        let atom_count = kinds.iter().filter(|t| matches!(t, Token::Atom)).count();
        assert!(atom_count >= 2); // 'mymod' in -module + 'start' + ?MODULE expansion
    }

    #[test]
    fn test_ifdef_defined() {
        let src = "-define(FOO, 1).\n-ifdef(FOO).\nyes() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // yes() -> ok. should be present
        assert!(kinds.contains(&Token::Arrow));
    }

    #[test]
    fn test_ifdef_undefined() {
        let src = "-ifdef(FOO).\nyes() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // yes() -> ok. should NOT be present
        assert!(!kinds.contains(&Token::Arrow));
    }

    #[test]
    fn test_ifdef_else() {
        let src = "-define(FOO, 1).\n-ifdef(FOO).\nyes() -> ok.\n-else.\nno() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        // Should contain 'yes' but not 'no'
        let has_yes = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "yes");
        let has_no = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "no");
        assert!(has_yes, "Expected 'yes' to be present");
        assert!(!has_no, "Expected 'no' to be absent");
    }

    #[test]
    fn test_ifndef() {
        let src = "-ifndef(FOO).\nyes() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // yes() -> ok. should be present (FOO not defined)
        assert!(kinds.contains(&Token::Arrow));
    }

    #[test]
    fn test_ifndef_defined() {
        let src = "-define(FOO, 1).\n-ifndef(FOO).\nyes() -> ok.\n-endif.\n";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // yes() -> ok. should NOT be present (FOO IS defined)
        assert!(!kinds.contains(&Token::Arrow));
    }

    #[test]
    fn test_nested_ifdef() {
        let src = "\
-define(A, 1).
-ifdef(A).
-ifdef(B).
inner() -> ok.
-endif.
outer() -> ok.
-endif.
";
        let tokens = preprocess(src).unwrap();
        let has_inner = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "inner");
        let has_outer = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "outer");
        assert!(!has_inner, "inner should be absent (B not defined)");
        assert!(has_outer, "outer should be present (A defined)");
    }

    #[test]
    fn test_undef() {
        let src = "\
-define(FOO, 1).
-ifdef(FOO).
a() -> ok.
-endif.
-undef(FOO).
-ifdef(FOO).
b() -> ok.
-endif.
";
        let tokens = preprocess(src).unwrap();
        let has_a = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "a");
        let has_b = tokens
            .iter()
            .any(|(t, s)| matches!(t, Token::Atom) && &src[s.start..s.end] == "b");
        assert!(has_a, "a should be present");
        assert!(!has_b, "b should be absent after -undef");
    }

    #[test]
    fn test_undefined_macro_error() {
        let src = "start() -> ?UNDEFINED.";
        let result = preprocess(src);
        assert!(result.is_err());
        let errs = result.unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, ParseError::UndefinedMacro { .. })));
    }

    #[test]
    fn test_unclosed_conditional_error() {
        let src = "-ifdef(FOO).\nfoo() -> ok.\n";
        let result = preprocess(src);
        assert!(result.is_err());
        let errs = result.unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, ParseError::UnclosedConditional { .. })));
    }

    #[test]
    fn test_unexpected_endif_error() {
        let src = "-endif.\n";
        let result = preprocess(src);
        assert!(result.is_err());
        let errs = result.unwrap_err();
        assert!(errs
            .iter()
            .any(|e| matches!(e, ParseError::UnexpectedDirective { .. })));
    }

    #[test]
    fn test_passthrough_no_directives() {
        let src = "-module(test).\n-export([start/0]).\nstart() -> ok.";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        // Everything should pass through unchanged
        assert_eq!(kinds[0], Token::Minus);
        assert_eq!(kinds[1], Token::KwModule);
    }

    #[test]
    fn test_multiple_macros() {
        let src = "-define(A, 1).\n-define(B, 2).\nstart() -> {?A, ?B}.";
        let tokens = preprocess(src).unwrap();
        let kinds = token_kinds(&tokens);
        assert!(kinds.contains(&Token::Integer(1)));
        assert!(kinds.contains(&Token::Integer(2)));
    }

    fn preprocess_with_header(header_src: &str, body: &str) -> (Vec<(Token, Span)>, String) {
        let source = format!("-module(test).\n-include(\"header.hrl\").\n{body}");
        preprocess_with_include_files(&[("header.hrl", header_src)], "test.erl", &source)
    }

    #[test]
    fn test_cross_file_object_macro_with_atom() {
        let (tokens, source) =
            preprocess_with_header("-define(HOST, localhost).", "host() -> ?HOST.");
        assert!(tokens.iter().any(|(token, span)| {
            *token == Token::Atom && source.get(span.start..span.end) == Some("localhost")
        }));
    }

    #[test]
    fn test_cross_file_function_macro_with_atoms() {
        let (tokens, source) = preprocess_with_header(
            "-define(LOG(Msg), io:format(Msg)).",
            "start() -> ?LOG(hello).",
        );
        let names: Vec<_> = tokens
            .iter()
            .filter(|(token, _)| *token == Token::Atom)
            .map(|(_, span)| &source[span.start..span.end])
            .collect();
        assert!(names.ends_with(&["io", "format", "hello"]));
    }

    #[test]
    fn test_cross_file_nested_macro_in_body() {
        let (tokens, _) = preprocess_with_header(
            "-define(PORT, 8080).\n-define(WRAPPER, ?PORT).",
            "start() -> ?WRAPPER.",
        );
        assert!(token_kinds(&tokens).contains(&Token::Integer(8080)));
    }

    #[test]
    fn test_cross_file_function_macro_with_macro_in_arg() {
        let (tokens, _) = preprocess_with_header(
            "-define(WRAP(X), {wrapped, X}).",
            "-define(VAL, 42).\nstart() -> ?WRAP(?VAL).",
        );
        assert!(token_kinds(&tokens).contains(&Token::Integer(42)));
    }

    #[test]
    fn substituted_builtins_keep_values_without_copying_intervening_source() {
        use crate::ast::Expr;
        let source = concat!(
            "-define(INVOKE(Name), ?Name).\n",
            "line() -> {?INVOKE(LINE), ?INVOKE(LINE), ?INVOKE(LINE)}.\n",
            "file() -> ?INVOKE(FILE).\n",
            "-module(example).\n",
            "name() -> ?INVOKE(MODULE_STRING).\n",
        );
        let path = std::env::current_dir().unwrap().join("./src//example.erl");
        let mut preproc = Preprocessor::new(source, &path);
        let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
        let expanded = preproc.take_combined_source();
        // Each substituted built-in reserves one byte. ?FILE and
        // ?MODULE_STRING also spell their literals after a separating space.
        let literals = " \"src/example.erl\" \"example\"".len();
        assert!(
            expanded.len() <= source.len() + 5 + literals,
            "expanded source has {} bytes",
            expanded.len()
        );
        let mut parser =
            crate::parser::Parser::with_preprocessed(&expanded, tokens, Default::default());
        let parsed = parser.parse_module();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let functions = &parsed.module.functions;
        let Expr::Tuple(values, _) = &functions[0].clauses[0].body[0] else {
            panic!("expected the line tuple")
        };
        assert!(matches!(
            values.as_slice(),
            [
                Expr::Integer(2, _),
                Expr::Integer(2, _),
                Expr::Integer(2, _)
            ]
        ));
        // erlc spells an absolute path under the working directory relative to it.
        let file = &functions[1].clauses[0].body[0];
        assert!(
            matches!(file, Expr::String(value, _) if value == "src/example.erl"),
            "{file:?}"
        );
        assert!(
            matches!(&functions[2].clauses[0].body[0], Expr::String(value, _) if value == "example")
        );
    }

    #[test]
    fn module_string_is_the_quoted_module_name_decoded() {
        use crate::ast::Expr;
        // OTP 29 reads ?MODULE_STRING here as "qA\"b", atom_to_list('qA"b').
        let source = "-module('q\\x41\"b').\nname() -> ?MODULE_STRING.\n";
        let path = PathBuf::from("example.erl");
        let mut preproc = Preprocessor::new(source, &path);
        let tokens = preproc.process(Lexer::lex_all(source).unwrap()).unwrap();
        let expanded = preproc.take_combined_source();
        let mut parser =
            crate::parser::Parser::with_preprocessed(&expanded, tokens, Default::default());
        let parsed = parser.parse_module();
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let body = &parsed.module.functions[0].clauses[0].body[0];
        assert!(
            matches!(body, Expr::String(value, _) if value == "qA\"b"),
            "{body:?}"
        );
    }

    #[test]
    fn module_is_the_quoted_module_name_decoded() {
        use crate::ast::Expr;
        // OTP 29 reads ?MODULE as qm in -module('qm') and as 'qA"b' in
        // -module('q\x41"b'), in the module and in a header it includes.
        let dir = include_fixture_dir();
        std::fs::write(dir.path().join("name.hrl"), "included() -> ?MODULE.\n").unwrap();
        for (declared, expected) in [("'qm'", "qm"), ("'q\\x41\"b'", "qA\"b")] {
            let source =
                format!("-module({declared}).\n-include(\"name.hrl\").\nname() -> ?MODULE.\n");
            let path = dir.path().join("example.erl");
            let mut preproc = Preprocessor::new(&source, &path);
            let tokens = preproc.process(Lexer::lex_all(&source).unwrap()).unwrap();
            let expanded = preproc.take_combined_source();
            let mut parser =
                crate::parser::Parser::with_preprocessed(&expanded, tokens, Default::default());
            let parsed = parser.parse_module();
            assert!(parsed.errors.is_empty(), "{declared}: {:?}", parsed.errors);
            assert_eq!(parsed.module.functions.len(), 2, "{declared}");
            for function in &parsed.module.functions {
                let body = &function.clauses[0].body[0];
                assert!(
                    matches!(body, Expr::Atom(id, _) if parser.resolve(*id) == Some(expected)),
                    "{declared}: {body:?}"
                );
            }
        }
    }

    #[test]
    fn stringify_from_nested_header_keeps_caller_text() {
        let (tokens, source) = preprocess_with_include_files(
            &[
                ("outer.hrl", "-include(\"inner.hrl\")."),
                ("inner.hrl", "-define(S(X), ??X). -define(WRAP(X), ?S(X))."),
            ],
            "probe.erl",
            "-module(probe). -include(\"outer.hrl\"). test() -> ?WRAP({hello, 16#ff}).",
        );
        let (_, span) = tokens.iter().find(|(t, _)| *t == Token::String).unwrap();
        assert_eq!(&source[span.start..span.end], "\"{ hello , 255 }\"");
    }

    #[test]
    fn stringify_macro_argument_without_evaluating_it() {
        let source = "-define(S(X), ??X). test() -> ?S(missing(16#ff) + Value).";
        let path = PathBuf::from("probe.erl");
        let mut pp = Preprocessor::new(source, &path);
        let result = pp.process(Lexer::lex_all(source).unwrap());
        assert!(result.is_ok(), "stringification failed: {result:?}");
        let tokens = result.unwrap().tokens;
        let (_, span) = tokens.iter().find(|(t, _)| *t == Token::String).unwrap();
        assert_eq!(
            &pp.combined_source[span.start..span.end],
            "\"missing ( 255 ) + Value\""
        );
    }

    #[test]
    fn quoted_macro_name_is_shared_by_conditionals_and_undef() {
        // OTP's epp uses the atom value for conditional lookup and removal.
        let source = "\
-define('FLAG', 1).
-ifdef(FLAG).
-define(SELECTED, selected).
-else.
-define(SELECTED, missed).
-endif.
-undef('FLAG').
-ifndef(FLAG).
-define(AFTER_UNDEF, removed).
-else.
-define(AFTER_UNDEF, retained).
-endif.
result() -> {?SELECTED, ?AFTER_UNDEF}.";
        let tokens = preprocess(source).unwrap();
        let atoms: Vec<_> = tokens
            .iter()
            .filter(|(token, _)| *token == Token::Atom)
            .map(|(_, span)| &source[span.start..span.end])
            .collect();
        assert_eq!(atoms, ["result", "selected", "removed"]);
    }

    #[test]
    fn undef_removes_all_macro_arities() {
        let result = preprocess("-define(M(), 1). -define(M(X), X). -undef(M). -ifdef(M). test() -> ?UNDEFINED. -else. test() -> ok. -endif.");
        assert!(result.is_ok(), "undef left an overload: {result:?}");
        assert!(preprocess("-define(M(X), X). test() -> ?M(1,2).").is_err());
    }

    #[test]
    fn macros_with_distinct_arities_coexist() {
        let result =
            preprocess("-define(M(X), X). -define(M(X,Y), {X,Y}). test() -> {?M(1), ?M(2,3)}.");
        assert!(result.is_ok(), "overloaded macros failed: {result:?}");
        let kinds = token_kinds(&result.unwrap());
        for value in [1, 2, 3] {
            assert!(kinds.contains(&Token::Integer(value)));
        }
    }

    #[test]
    fn nested_include_lib_keeps_application_resolver() {
        let dir = include_fixture_dir();
        let root = dir.path().to_path_buf();
        std::fs::write(
            root.join("outer.hrl"),
            "-include_lib(\"stdlib/include/assert.hrl\").",
        )
        .unwrap();
        std::fs::write(root.join("inner.hrl"), "-define(VALUE, 42).").unwrap();
        let source = "-module(probe). -include_lib(\"eunit/include/eunit.hrl\"). test() -> ?VALUE.";
        let mut pp = Preprocessor::new(source, &root.join("probe.erl"));
        pp.set_include_lib_resolver(Box::new(move |path| match path {
            "eunit/include/eunit.hrl" => Some(root.join("outer.hrl")),
            "stdlib/include/assert.hrl" => Some(root.join("inner.hrl")),
            _ => None,
        }));
        let result = pp.process(Lexer::lex_all(source).unwrap());
        assert!(result.is_ok(), "nested include failed: {result:?}");
        assert!(token_kinds(&result.unwrap().tokens).contains(&Token::Integer(42)));
    }

    #[test]
    fn test_include_span_validity() {
        // Regression: tokens from included files had spans pointing into the
        // include file's source text. When the parser used them against the
        // main source, it got wrong text. The combined_source mechanism fixes
        // this by adjusting spans so all tokens index into a single buffer.
        let main_src =
            "-module(test_inc).\n-include(\"test_inc.hrl\").\n-export([test/0]).\ntest() -> ok.\n";
        let (processed, combined) = preprocess_with_include_files(
            &[("test_inc.hrl", "-record(from_hrl, {x, y}).\n")],
            "test_inc.erl",
            main_src,
        );

        // Every token's span must be valid within the combined source
        for (tok, span) in &processed {
            assert!(
                span.end <= combined.len(),
                "Token {:?} span ({}, {}) exceeds combined source len {}",
                tok,
                span.start,
                span.end,
                combined.len()
            );
            // For Atom tokens, the text should be resolvable
            if *tok == Token::Atom {
                let text = &combined[span.start..span.end];
                assert!(
                    !text.is_empty(),
                    "Atom token has empty text at span ({}, {})",
                    span.start,
                    span.end
                );
            }
        }

        // The combined source should contain the record name from the header
        assert!(
            combined.contains("from_hrl"),
            "Combined source should contain 'from_hrl' from include"
        );
    }

    fn preprocess_with_include_files(
        files: &[(&str, &str)],
        main_filename: &str,
        main_src: &str,
    ) -> (Vec<(Token, Span)>, String) {
        let dir = include_fixture_dir();
        for (name, content) in files {
            std::fs::write(dir.path().join(name), content).unwrap();
        }

        let erl_path = dir.path().join(main_filename);
        std::fs::write(&erl_path, main_src).unwrap();

        let tokens = Lexer::lex_all(main_src).unwrap();
        let mut pp = Preprocessor::new(main_src, &erl_path);
        let processed = pp.process(tokens).unwrap().tokens;
        (processed, pp.take_combined_source())
    }

    /// Assert every token span is valid in the combined source, and return
    /// the text of all Atom tokens for further verification.
    fn assert_spans_valid(tokens: &[(Token, Span)], combined: &str) -> Vec<String> {
        let mut atom_texts = Vec::new();
        for (tok, span) in tokens {
            assert!(
                span.end <= combined.len(),
                "Token {:?} span ({}, {}) exceeds combined source len {}",
                tok,
                span.start,
                span.end,
                combined.len()
            );
            if span.start < span.end {
                let text = &combined[span.start..span.end];
                if *tok == Token::Atom {
                    atom_texts.push(text.to_string());
                }
            }
        }
        atom_texts
    }

    #[test]
    fn test_include_function_macro_span_remapping() {
        // Regression test: function-like macros defined in include files had
        // body token spans pointing into the include file's raw source. After
        // expansion in the main file, the parser would read garbled text from
        // combined_source because the spans weren't adjusted.
        let hrl = "-define(CRITICAL_MSG(Format, Args),\n    error_logger:error_msg(\"CRITICAL:~n\"++Format, Args)).";
        let main = "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?CRITICAL_MSG(\"hello ~p\", [42]).";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        let atom_texts = assert_spans_valid(&tokens, &combined);

        // The expanded macro body should contain 'error_logger' and 'error_msg'
        // as properly resolved atoms (not garbled text).
        assert!(
            atom_texts.contains(&"error_logger".to_string()),
            "Expected 'error_logger' atom from include macro, got atoms: {:?}",
            atom_texts
        );
        assert!(
            atom_texts.contains(&"error_msg".to_string()),
            "Expected 'error_msg' atom from include macro, got atoms: {:?}",
            atom_texts
        );
    }

    #[test]
    fn test_include_object_macro_span_remapping() {
        // Object-like macro with atom body from include file.
        let hrl = "-define(DEFAULT_PORT, 8080).";
        let main = "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?DEFAULT_PORT.";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        assert_spans_valid(&tokens, &combined);
        let kinds = token_kinds(&tokens);
        assert!(
            kinds.contains(&Token::Integer(8080)),
            "Expected 8080 from include object macro, got: {:?}",
            kinds
        );
    }

    #[test]
    fn test_include_macro_with_module_colon_function() {
        // Macro body contains module:function pattern (the exact case that
        // produced garbled output like 'jerome.sautr:t@proces/2').
        let hrl = "-define(LOG(Msg), io:format(Msg)).";
        let main = "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?LOG(\"hello\").";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        let atom_texts = assert_spans_valid(&tokens, &combined);

        assert!(
            atom_texts.contains(&"io".to_string()),
            "Expected 'io' atom from include macro body, got atoms: {:?}",
            atom_texts
        );
        assert!(
            atom_texts.contains(&"format".to_string()),
            "Expected 'format' atom from include macro body, got atoms: {:?}",
            atom_texts
        );
    }

    #[test]
    fn test_include_nested_macro_from_include() {
        // Header defines two macros where one references the other.
        // Both body token spans need remapping.
        let hrl = "-define(PORT, 8080).\n-define(ADDR, {localhost, ?PORT}).";
        let main = "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?ADDR.";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        assert_spans_valid(&tokens, &combined);
        let kinds = token_kinds(&tokens);
        assert!(
            kinds.contains(&Token::Integer(8080)),
            "Expected 8080 from nested macro in include, got: {:?}",
            kinds
        );
    }

    #[test]
    fn test_include_macro_with_ifdef() {
        // Include file uses -ifdef to conditionally define a macro.
        let hrl = "-define(DEBUG_MODE, true).\n-ifdef(DEBUG_MODE).\n-define(DEBUG(Format, Args), error_logger:info_msg(\"D:\"++Format, Args)).\n-else.\n-define(DEBUG(F,A),[]).\n-endif.";
        let main =
            "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?DEBUG(\"test ~p\", [1]).";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        let atom_texts = assert_spans_valid(&tokens, &combined);

        // The DEBUG branch should be active, producing error_logger:info_msg
        assert!(
            atom_texts.contains(&"error_logger".to_string()),
            "Expected 'error_logger' from ifdef-guarded macro, got atoms: {:?}",
            atom_texts
        );
        assert!(
            atom_texts.contains(&"info_msg".to_string()),
            "Expected 'info_msg' from ifdef-guarded macro, got atoms: {:?}",
            atom_texts
        );
    }

    #[test]
    fn test_include_multiple_macro_expansions() {
        // Multiple expansions of the same include-defined macro in one file.
        // All expansions should produce valid spans.
        let hrl = "-define(LOG(Msg), io:format(Msg)).";
        let main =
            "-module(test_mod).\n-include(\"test.hrl\").\ntest() -> ?LOG(\"a\"), ?LOG(\"b\").";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        let atom_texts = assert_spans_valid(&tokens, &combined);

        // 'io' and 'format' should appear at least twice (once per expansion)
        let io_count = atom_texts.iter().filter(|s| *s == "io").count();
        let format_count = atom_texts.iter().filter(|s| *s == "format").count();
        assert!(
            io_count >= 2,
            "Expected 'io' at least 2 times, got {} in {:?}",
            io_count,
            atom_texts
        );
        assert!(
            format_count >= 2,
            "Expected 'format' at least 2 times, got {} in {:?}",
            format_count,
            atom_texts
        );
    }

    #[test]
    fn test_include_macro_mixed_with_local_macro() {
        // Include-defined macro and locally-defined macro used together.
        // Ensures span adjustment doesn't break local macros.
        let hrl = "-define(REMOTE_FUN, lists:reverse).";
        let main = "-module(test_mod).\n-include(\"test.hrl\").\n-define(LOCAL, 42).\ntest() -> {?REMOTE_FUN, ?LOCAL}.";

        let (tokens, combined) =
            preprocess_with_include_files(&[("test.hrl", hrl)], "test_mod.erl", main);

        let atom_texts = assert_spans_valid(&tokens, &combined);
        let kinds = token_kinds(&tokens);

        assert!(
            atom_texts.contains(&"lists".to_string()),
            "Expected 'lists' from include macro, got atoms: {:?}",
            atom_texts
        );
        assert!(
            atom_texts.contains(&"reverse".to_string()),
            "Expected 'reverse' from include macro, got atoms: {:?}",
            atom_texts
        );
        assert!(
            kinds.contains(&Token::Integer(42)),
            "Expected 42 from local macro, got: {:?}",
            kinds
        );
    }

    fn preprocess_with_locations(source: &str) -> (Vec<(Token, Span)>, Vec<MacroLocation>) {
        let tokens = Lexer::lex_all(source).unwrap();
        let path = PathBuf::from("test.erl");
        let mut pp = Preprocessor::new(source, &path);
        let result = pp.process(tokens).unwrap();
        let (_, _, locs, _) = pp.take_all();
        (result.tokens, locs)
    }

    #[test]
    fn test_macro_location_object_arity() {
        let src = "-define(PORT, 11211).\n-define(DEBUG).\nstart() -> ?PORT.";
        let (_, locs) = preprocess_with_locations(src);
        assert_eq!(locs.len(), 2);
        let port = locs.iter().find(|m| m.name == "PORT").unwrap();
        assert_eq!(port.arity, None, "object-like macro should have arity None");
        let debug = locs.iter().find(|m| m.name == "DEBUG").unwrap();
        assert_eq!(debug.arity, None, "bodyless macro should have arity None");
    }

    #[test]
    fn test_macro_location_function_arity() {
        let src = "-define(ADD(X, Y), X + Y).\n-define(ID(X), X).\nstart() -> ?ADD(1, 2).";
        let (_, locs) = preprocess_with_locations(src);
        assert_eq!(locs.len(), 2);
        let add = locs.iter().find(|m| m.name == "ADD").unwrap();
        assert_eq!(add.arity, Some(2), "ADD should have arity 2");
        let id = locs.iter().find(|m| m.name == "ID").unwrap();
        assert_eq!(id.arity, Some(1), "ID should have arity 1");
    }

    #[test]
    fn test_macro_location_zero_arity_function() {
        let src = "-define(NOW(), erlang:system_time()).\nstart() -> ?NOW().";
        let (_, locs) = preprocess_with_locations(src);
        assert_eq!(locs.len(), 1);
        assert_eq!(locs[0].name, "NOW");
        assert_eq!(
            locs[0].arity,
            Some(0),
            "zero-arg function macro should have arity Some(0)"
        );
    }

    // ── Used macro tracking tests ─────────────────────────────────

    fn preprocess_used_macros(source: &str) -> HashSet<String> {
        let tokens = Lexer::lex_all(source).unwrap();
        let path = PathBuf::from("test.erl");
        let mut pp = Preprocessor::new(source, &path);
        let _ = pp.process(tokens).unwrap();
        let (_, _, _, used) = pp.take_all();
        used
    }

    #[test]
    fn used_macros_tracks_expansion() {
        let src = "-define(PORT, 8080).\nstart() -> ?PORT.";
        let used = preprocess_used_macros(src);
        assert!(used.contains("PORT"), "expanded macro should be tracked");
    }

    #[test]
    fn used_macros_unused_macro_not_tracked() {
        let src = "-define(PORT, 8080).\n-define(HOST, localhost).\nstart() -> ?PORT.";
        let used = preprocess_used_macros(src);
        assert!(used.contains("PORT"), "expanded macro should be tracked");
        assert!(!used.contains("HOST"), "unused macro should not be tracked");
    }

    #[test]
    fn used_macros_ifdef_counts_as_reference() {
        let src = "-define(DEBUG).\n-ifdef(DEBUG).\nstart() -> ok.\n-endif.";
        let used = preprocess_used_macros(src);
        assert!(used.contains("DEBUG"), "-ifdef should count as a reference");
    }

    #[test]
    fn used_macros_ifndef_counts_as_reference() {
        let src =
            "-define(PROD).\n-ifndef(PROD).\nstart() -> debug.\n-else.\nstart() -> prod.\n-endif.";
        let used = preprocess_used_macros(src);
        assert!(used.contains("PROD"), "-ifndef should count as a reference");
    }

    #[test]
    fn used_macros_function_macro_tracked() {
        let src = "-define(ADD(X, Y), X + Y).\nstart() -> ?ADD(1, 2).";
        let used = preprocess_used_macros(src);
        assert!(
            used.contains("ADD"),
            "function-like macro should be tracked"
        );
    }
}
