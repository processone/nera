pub mod escape;
pub mod token;

use logos::Logos;
use std::ops::Range;
use token::{LexError, Token};

type Spanned<T> = (T, Range<usize>);

pub fn lex(source: &str) -> Result<Vec<Spanned<Token>>, Vec<Spanned<LexError>>> {
    let mut lexer = Token::lexer(source);
    let mut tokens = Vec::new();
    let mut errors = Vec::new();
    while let Some(result) = lexer.next() {
        let span = lexer.span();
        match result {
            Ok(Token::Comment) => {}
            Ok(token) => tokens.push((token.normalized(), span)),
            Err(error) => errors.push((error, span)),
        }
    }
    if errors.is_empty() {
        Ok(tokens)
    } else {
        Err(errors)
    }
}
