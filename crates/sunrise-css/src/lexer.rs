#[derive(Debug, Clone, PartialEq)]
pub enum TokenType<'a> {
    Ident(&'a str),
    AtKeyword(&'a str),
    Hash(&'a str),
    String(String),
    Url(String),
    Function(&'a str),
    Number { value: f64, unit: &'a str, is_int: bool },
    Colon,
    Semicolon,
    Comma,
    Dot,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Gt,
    Plus,
    Minus,
    Tilde,
    Star,
    Slash,
    Bang,
    Equals,
    PrefixMatch,
    SuffixMatch,
    ContainsMatch,
    Whitespace,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token<'a> {
    pub token_type: TokenType<'a>,
    pub line: usize,
    pub start: usize,
    pub end: usize,
}

pub fn tokenize(input: &str) -> Vec<Token<'_>> {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut line = 1usize;
    let mut tokens = Vec::with_capacity(len / 4 + 8);

    while pos < len {
        let start = pos;
        let tok_line = line;
        let b = bytes[pos];

        if b.is_ascii_whitespace() {
            while pos < len && bytes[pos].is_ascii_whitespace() {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos += 1;
            }
            tokens.push(Token {
                token_type: TokenType::Whitespace,
                line: tok_line,
                start,
                end: pos,
            });
            continue;
        }

        if b == b'/' && pos + 1 < len && bytes[pos + 1] == b'*' {
            pos += 2;
            while pos + 1 < len {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                if bytes[pos] == b'*' && bytes[pos + 1] == b'/' {
                    pos += 2;
                    break;
                }
                pos += 1;
            }
            if pos + 1 == len && !(bytes[pos - 1] == b'/' && pos >= 2 && bytes[pos - 2] == b'*') {
                if bytes[pos] == b'\n' {
                    line += 1;
                }
                pos = len;
            }
            continue;
        }

        match b {
            b':' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Colon, line: tok_line, start, end: pos });
            }
            b';' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Semicolon, line: tok_line, start, end: pos });
            }
            b',' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Comma, line: tok_line, start, end: pos });
            }
            b'.' => {
                if pos + 1 < len && bytes[pos + 1].is_ascii_digit() {
                    let (num, next_pos) = read_number(input, pos);
                    pos = next_pos;
                    tokens.push(Token { token_type: num, line: tok_line, start, end: pos });
                } else {
                    pos += 1;
                    tokens.push(Token { token_type: TokenType::Dot, line: tok_line, start, end: pos });
                }
            }
            b'{' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::LBrace, line: tok_line, start, end: pos });
            }
            b'}' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::RBrace, line: tok_line, start, end: pos });
            }
            b'(' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::LParen, line: tok_line, start, end: pos });
            }
            b')' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::RParen, line: tok_line, start, end: pos });
            }
            b'[' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::LBracket, line: tok_line, start, end: pos });
            }
            b']' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::RBracket, line: tok_line, start, end: pos });
            }
            b'>' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Gt, line: tok_line, start, end: pos });
            }
            b'+' => {
                if pos + 1 < len && (bytes[pos + 1].is_ascii_digit() || (bytes[pos + 1] == b'.' && pos + 2 < len && bytes[pos + 2].is_ascii_digit())) {
                    let (num, next_pos) = read_number(input, pos);
                    pos = next_pos;
                    tokens.push(Token { token_type: num, line: tok_line, start, end: pos });
                } else {
                    pos += 1;
                    tokens.push(Token { token_type: TokenType::Plus, line: tok_line, start, end: pos });
                }
            }
            b'~' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Tilde, line: tok_line, start, end: pos });
            }
            b'/' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Slash, line: tok_line, start, end: pos });
            }
            b'!' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Bang, line: tok_line, start, end: pos });
            }
            b'=' => {
                pos += 1;
                tokens.push(Token { token_type: TokenType::Equals, line: tok_line, start, end: pos });
            }
            b'^' if pos + 1 < len && bytes[pos + 1] == b'=' => {
                pos += 2;
                tokens.push(Token { token_type: TokenType::PrefixMatch, line: tok_line, start, end: pos });
            }
            b'$' if pos + 1 < len && bytes[pos + 1] == b'=' => {
                pos += 2;
                tokens.push(Token { token_type: TokenType::SuffixMatch, line: tok_line, start, end: pos });
            }
            b'*' => {
                if pos + 1 < len && bytes[pos + 1] == b'=' {
                    pos += 2;
                    tokens.push(Token { token_type: TokenType::ContainsMatch, line: tok_line, start, end: pos });
                } else {
                    pos += 1;
                    tokens.push(Token { token_type: TokenType::Star, line: tok_line, start, end: pos });
                }
            }
            b'"' | b'\'' => {
                let (val, next_pos, next_line) = read_string(input, pos, line);
                pos = next_pos;
                line = next_line;
                tokens.push(Token { token_type: TokenType::String(val), line: tok_line, start, end: pos });
            }
            b'#' => {
                pos += 1;
                let name_start = pos;
                while pos < len && is_ident_char(bytes[pos]) {
                    pos += 1;
                }
                tokens.push(Token {
                    token_type: TokenType::Hash(&input[name_start..pos]),
                    line: tok_line,
                    start,
                    end: pos,
                });
            }
            b'@' => {
                pos += 1;
                let name_start = pos;
                while pos < len && is_ident_char(bytes[pos]) {
                    pos += 1;
                }
                tokens.push(Token {
                    token_type: TokenType::AtKeyword(&input[name_start..pos]),
                    line: tok_line,
                    start,
                    end: pos,
                });
            }
            b'-' => {
                if pos + 1 < len && (bytes[pos + 1].is_ascii_digit() || (bytes[pos + 1] == b'.' && pos + 2 < len && bytes[pos + 2].is_ascii_digit())) {
                    let (num, next_pos) = read_number(input, pos);
                    pos = next_pos;
                    tokens.push(Token { token_type: num, line: tok_line, start, end: pos });
                } else if pos + 1 < len && is_ident_start(bytes[pos + 1]) {
                    pos += 1;
                    while pos < len && is_ident_char(bytes[pos]) {
                        pos += 1;
                    }
                    let ident = &input[start..pos];
                    if pos < len && bytes[pos] == b'(' {
                        pos += 1;
                        tokens.push(Token { token_type: TokenType::Function(ident), line: tok_line, start, end: pos });
                    } else {
                        tokens.push(Token { token_type: TokenType::Ident(ident), line: tok_line, start, end: pos });
                    }
                } else {
                    pos += 1;
                    tokens.push(Token { token_type: TokenType::Minus, line: tok_line, start, end: pos });
                }
            }
            c if c.is_ascii_digit() => {
                let (num, next_pos) = read_number(input, pos);
                pos = next_pos;
                tokens.push(Token { token_type: num, line: tok_line, start, end: pos });
            }
            c if is_ident_start(c) => {
                pos += 1;
                while pos < len && is_ident_char(bytes[pos]) {
                    pos += 1;
                }
                let ident = &input[start..pos];
                if pos < len && bytes[pos] == b'(' {
                    pos += 1;
                    if ident.eq_ignore_ascii_case("url") {
                        let mut probe = pos;
                        while probe < len && bytes[probe].is_ascii_whitespace() {
                            probe += 1;
                        }
                        if probe < len && bytes[probe] != b'"' && bytes[probe] != b'\'' {
                            let (url_val, next_pos, next_line) = read_unquoted_url(input, probe, line);
                            pos = next_pos;
                            line = next_line;
                            tokens.push(Token {
                                token_type: TokenType::Url(url_val),
                                line: tok_line,
                                start,
                                end: pos,
                            });
                            continue;
                        }
                    }
                    tokens.push(Token { token_type: TokenType::Function(ident), line: tok_line, start, end: pos });
                } else {
                    tokens.push(Token { token_type: TokenType::Ident(ident), line: tok_line, start, end: pos });
                }
            }
            _ => {
                pos += input[pos..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }

    tokens.push(Token {
        token_type: TokenType::Eof,
        line,
        start: len,
        end: len,
    });
    tokens
}

#[inline]
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'-' || b >= 0x80
}

#[inline]
fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b >= 0x80
}

fn read_number(input: &str, start: usize) -> (TokenType<'_>, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = start;
    let mut is_int = true;

    if pos < len && (bytes[pos] == b'+' || bytes[pos] == b'-') {
        pos += 1;
    }
    while pos < len && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    if pos + 1 < len && bytes[pos] == b'.' && bytes[pos + 1].is_ascii_digit() {
        is_int = false;
        pos += 1;
        while pos < len && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
    }
    let num_end = pos;
    let value = input[start..num_end].parse::<f64>().unwrap_or(0.0);
    let unit_start = pos;
    if pos < len && bytes[pos] == b'%' {
        pos += 1;
    } else {
        while pos < len && (bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'-' || bytes[pos] == b'_') {
            pos += 1;
        }
    }
    let unit = &input[unit_start..pos];
    (TokenType::Number { value, unit, is_int }, pos)
}

fn read_string(input: &str, start: usize, mut line: usize) -> (String, usize, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let quote = bytes[start];
    let mut pos = start + 1;
    let mut out = String::new();

    while pos < len {
        let b = bytes[pos];
        if b == quote {
            pos += 1;
            break;
        }
        if b == b'\\' && pos + 1 < len {
            pos += 1;
            match bytes[pos] {
                b'n' => {
                    out.push('\n');
                    pos += 1;
                }
                b'r' => {
                    out.push('\r');
                    pos += 1;
                }
                b't' => {
                    out.push('\t');
                    pos += 1;
                }
                b'\n' => {
                    line += 1;
                    pos += 1;
                }
                b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F' => {
                    let hex_start = pos;
                    while pos < len && pos - hex_start < 6 && bytes[pos].is_ascii_hexdigit() {
                        pos += 1;
                    }
                    if let Ok(code) = u32::from_str_radix(&input[hex_start..pos], 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                    if pos < len && bytes[pos].is_ascii_whitespace() {
                        if bytes[pos] == b'\n' {
                            line += 1;
                        }
                        pos += 1;
                    }
                }
                _ => {
                    if let Some(ch) = input[pos..].chars().next() {
                        out.push(ch);
                        pos += ch.len_utf8();
                    } else {
                        pos += 1;
                    }
                }
            }
            continue;
        }
        if b == b'\n' {
            line += 1;
        }
        if let Some(ch) = input[pos..].chars().next() {
            out.push(ch);
            pos += ch.len_utf8();
        } else {
            pos += 1;
        }
    }

    (out, pos, line)
}

fn read_unquoted_url(input: &str, start: usize, mut line: usize) -> (String, usize, usize) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = start;
    while pos < len && bytes[pos] != b')' {
        if bytes[pos] == b'\n' {
            line += 1;
        }
        pos += 1;
    }
    let val = input[start..pos].trim().to_owned();
    if pos < len && bytes[pos] == b')' {
        pos += 1;
    }
    (val, pos, line)
}
