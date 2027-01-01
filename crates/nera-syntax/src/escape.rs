//! Escape sequences in strings, quoted atoms and character literals, read
//! as OTP 29's `erl_scan` reads them.

/// Characters `erl_scan` accepts in a literal: Unicode scalar values except
/// the noncharacters U+FFFE and U+FFFF.
fn is_erlang_char(c: char) -> bool {
    !matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// Decode one escape sequence. `rest` is the text after the backslash.
///
/// Returns the character and how many bytes of `rest` the sequence spans,
/// or `None` for a sequence `erl_scan` calls an illegal character, such as
/// `\x4g`, `\x{}`, `\x{110000}` or `\^1`.
pub(crate) fn decode_escape(rest: &str) -> Option<(char, usize)> {
    let bytes = rest.as_bytes();
    let first = rest.chars().next()?;
    let code = match first {
        '0'..='7' => {
            let len = bytes
                .iter()
                .take(3)
                .take_while(|b| (b'0'..=b'7').contains(b))
                .count();
            // Three octal digits reach at most 511, below the surrogates, so
            // every such value is a character.
            let value = u32::from_str_radix(&rest[..len], 8).ok()?;
            return char::from_u32(value).map(|c| (c, len));
        }
        'x' if bytes.get(1) == Some(&b'{') => {
            let digits = bytes[2..]
                .iter()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            if digits == 0 || bytes.get(2 + digits) != Some(&b'}') {
                return None;
            }
            let value = u32::from_str_radix(&rest[2..2 + digits], 16).ok()?;
            let c = char::from_u32(value).filter(|&c| is_erlang_char(c))?;
            return Some((c, digits + 3));
        }
        'x' => {
            let digits = rest
                .get(1..3)
                .filter(|d| d.bytes().all(|b| b.is_ascii_hexdigit()))?;
            let value = u8::from_str_radix(digits, 16).ok()?;
            return Some((char::from(value), 3));
        }
        '^' => {
            let code = match *bytes.get(1)? {
                b'?' => 0x7f,
                c @ (b'@'..=b'_' | b'a'..=b'z') => c & 0x1f,
                _ => return None,
            };
            return Some((char::from(code), 2));
        }
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{0B}',
        'b' => '\u{08}',
        'f' => '\u{0C}',
        'e' => '\u{1B}',
        's' => ' ',
        'd' => '\u{7F}',
        c if is_erlang_char(c) => c,
        _ => return None,
    };
    Some((code, first.len_utf8()))
}

/// Whether every escape sequence in a literal's text, without its quotes,
/// is one `erl_scan` accepts.
pub(crate) fn escapes_are_legal(text: &str) -> bool {
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        match decode_escape(&rest[at + 1..]) {
            Some((_, len)) => rest = &rest[at + 1 + len..],
            None => return false,
        }
    }
    true
}

/// Decode the escape sequences in a string or quoted atom's text, without
/// its quotes.
///
/// The lexer rejects a literal with an illegal escape, so each sequence here
/// decodes; one that does not, in text built by other means, keeps its
/// backslash.
pub fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        match decode_escape(&rest[at + 1..]) {
            Some((c, len)) => {
                out.push(c);
                rest = &rest[at + 1 + len..];
            }
            None => {
                out.push('\\');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The value of a triple-quoted string token (EEP 64): the lines between the
/// opening line and the closing one, without the closing line's indentation
/// and without the last line break. Nothing is unescaped, and a line break
/// is `\n` whichever way the source wrote it. The lexer has already checked
/// that the token is well formed.
pub fn triple_quoted(token: &str) -> String {
    let quotes = token.len() - token.trim_start_matches('"').len();
    let body = &token[quotes..token.len() - quotes];
    let Some((_, body)) = body.split_once('\n') else {
        return String::new();
    };
    let mut lines: Vec<&str> = body
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let closing = lines.pop().unwrap_or("");
    let indent_len = closing.len() - closing.trim_start_matches([' ', '\t']).len();
    let indent = &closing[..indent_len];
    lines
        .iter()
        .map(|line| line.strip_prefix(indent).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Write `text` as the inside of a string, quoted atom or character literal,
/// as OTP's `io_lib:write_string/2` and `io_lib:write_char/1` write it: a
/// named escape for each control character that has one (`\n`, `\t`, `\r`,
/// `\v`, `\b`, `\f`, `\e`, `\d`), three octal digits for the rest of
/// U+0000..U+001F and U+007F..U+009F, a backslash before `\` and before
/// `delimiter`, and every other character as itself.
///
/// A character literal has no delimiter, so `$"` and `$'` stay bare; pass
/// `None` for it.
pub fn escape_literal(text: &str, delimiter: Option<char>) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\u{0B}' => out.push_str("\\v"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\u{1B}' => out.push_str("\\e"),
            '\u{7F}' => out.push_str("\\d"),
            '\\' => out.push_str("\\\\"),
            c if Some(c) == delimiter => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_control() => out.push_str(&format!("\\{:03o}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// OTP 29 `erl_scan:string/1` readings of triple-quoted strings.
    #[test]
    fn triple_quoted_strings_read_as_erl_scan() {
        for (token, expected) in [
            ("\"\"\"\n  a\n    b \\n \"q\"\n  \"\"\"", "a\n  b \\n \"q\""),
            ("\"\"\"  \n  a\n\n  b\n  \"\"\"", "a\n\nb"),
            ("\"\"\"\n\"\"\"", ""),
            ("\"\"\"\n  a  \n  \"\"\"", "a  "),
            ("\"\"\"\r\n  a\r\n  \"\"\"", "a"),
            ("\"\"\"\"\n  a \"\"\" b\n  \"\"\"\"", "a \"\"\" b"),
            ("\"\"\"\n\ta\n\t\"\"\"", "a"),
        ] {
            assert_eq!(triple_quoted(token), expected, "{token:?}");
        }
    }

    /// OTP 29 `erl_scan:string/1` readings of the hexadecimal, control,
    /// delete and unknown escapes, and of a backslash before a newline.
    #[test]
    fn decodes_as_erl_scan() {
        for (text, expected) in [
            (r"\x41bc", "Abc"),
            (r"\x{41}bc", "Abc"),
            (r"\x{0000000041}", "A"),
            (r"\x{3b1}", "\u{3b1}"),
            (r"\x{10FFFF}", "\u{10FFFF}"),
            (r"\xff", "\u{ff}"),
            (r"\x414", "A4"),
            (r"\^A", "\u{1}"),
            (r"\^a", "\u{1}"),
            (r"\^@", "\u{0}"),
            (r"\^?", "\u{7f}"),
            (r"\^[", "\u{1b}"),
            (r"\^_", "\u{1f}"),
            (r"\^z", "\u{1a}"),
            (r"\^\", "\u{1c}"),
            (r"\d", "\u{7f}"),
            (r"\q", "q"),
            (r"\X", "X"),
            (r"\$", "$"),
            (r"\ ", " "),
            (r"\é", "é"),
            ("\\\n", "\n"),
            (r"\8", "8"),
        ] {
            assert!(escapes_are_legal(text), "{text}");
            assert_eq!(unescape(text), expected, "{text}");
        }
    }

    /// OTP 29 `erl_scan:string/1` calls each of these an illegal character.
    #[test]
    fn rejects_what_erl_scan_rejects() {
        for text in [
            r"\x4g",
            r"\x4",
            r"\x",
            r"\xg",
            r"\x{}",
            r"\x{g}",
            r"\x{41",
            r"\x{110000}",
            r"\x{D800}",
            r"\x{FFFE}",
            r"\x{FFFF}",
            r"\x{FFFFFFFFFFFFFFFFFFFF}",
            r"\^1",
            r"\^ ",
            r"\^é",
            r"\^{",
            r"\^`",
        ] {
            assert!(!escapes_are_legal(text), "{text}");
        }
    }
}
