use nera_syntax::error::ParseError;
use nera_syntax::lexer::Lexer;
use nera_syntax::parser::Parser;
use nera_syntax::span::Span;
use nera_syntax::token::Token;
use string_interner::DefaultStringInterner;

// The preprocessor only rewrites a form at its `?` tokens, so a form without
// one reaches the compiler's parser exactly as written and its errors here
// are the compiler's.
pub(crate) fn module_errors(source: &str) -> Vec<ParseError> {
    let tokens = match Lexer::lex_all(source) {
        Ok(tokens) => tokens,
        Err(errors) => return errors,
    };
    forms(source, &tokens)
        .into_iter()
        .filter(|form| !form.iter().any(|(token, _)| *token == Token::Question))
        .flat_map(|form| {
            Parser::with_tokens(source, form.to_vec(), DefaultStringInterner::default())
                .parse_module()
                .errors
        })
        .collect()
}

/// Split tokens after each dot that ends a form: a `.` followed by
/// whitespace, a comment or the end of the file, as Erlang's scanner reads
/// it. The lexer gives `..` and `...` as adjacent dots, and their last dot
/// may also be followed by a space, as in `[atom(), ... ]`. Each form is
/// parsed on its own, so one error cannot run into the next form, and the
/// spans stay offsets into `source`.
fn forms<'a>(source: &str, tokens: &'a [(Token, Span)]) -> Vec<&'a [(Token, Span)]> {
    let mut forms = Vec::new();
    let mut start = 0;
    for (i, (token, span)) in tokens.iter().enumerate() {
        let after_dot = i > 0 && tokens[i - 1].0 == Token::Dot && tokens[i - 1].1.end == span.start;
        let ends_form = *token == Token::Dot
            && !after_dot
            && source[span.end..]
                .chars()
                .next()
                .is_none_or(|c| c.is_whitespace() || c == '%');
        if ends_form {
            forms.push(&tokens[start..=i]);
            start = i + 1;
        }
    }
    if start < tokens.len() {
        forms.push(&tokens[start..]);
    }
    forms
}

pub(crate) fn term_file_errors(source: &str) -> Vec<ParseError> {
    // `format_term_file` turns an empty file into a single newline.
    if source.trim().is_empty() {
        return Vec::new();
    }
    if let Err(errors) = Lexer::lex_all(source) {
        return errors;
    }
    Parser::new(source).parse_term().err().into_iter().collect()
}
