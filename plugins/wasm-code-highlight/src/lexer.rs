#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Rust,
    JavaScript,
    TypeScript,
    Json,
    Python,
    Css,
    Bash,
    Plain,
}

impl Language {
    pub fn from_tag(tag: &str) -> Self {
        match tag.trim().to_ascii_lowercase().as_str() {
            "rs" | "rust" => Self::Rust,
            "js" | "jsx" | "mjs" | "cjs" | "javascript" => Self::JavaScript,
            "ts" | "tsx" | "mts" | "cts" | "typescript" => Self::TypeScript,
            "json" | "jsonc" | "json5" => Self::Json,
            "py" | "python" | "python3" => Self::Python,
            "css" | "scss" | "sunrisess" => Self::Css,
            "sh" | "bash" | "zsh" | "shell" | "console" => Self::Bash,
            _ => Self::Plain,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Json => "JSON",
            Self::Python => "Python",
            Self::Css => "CSS",
            Self::Bash => "Bash",
            Self::Plain => "Text",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenType {
    Plain,
    Keyword,
    TypeName,
    StringLit,
    NumberLit,
    Comment,
    Function,
    Macro,
    Property,
    Operator,
    Punctuation,
    Flag,
    Attribute,
    Boolean,
    Variable,
    Selector,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub token_type: TokenType,
    pub text: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FencedBlock {
    pub language: String,
    pub code: String,
    pub start_byte: usize,
    pub end_byte: usize,
}

pub fn extract_fenced_blocks(source: &str) -> Vec<FencedBlock> {
    let mut blocks = Vec::new();
    let bytes = source.as_bytes();
    let mut pos = 0usize;

    while pos < bytes.len() {
        let line_start = pos;
        let mut line_end = pos;
        while line_end < bytes.len() && bytes[line_end] != b'\n' {
            line_end += 1;
        }
        let line_raw = &source[line_start..line_end];
        let line = line_raw.strip_suffix('\r').unwrap_or(line_raw);
        let trimmed = line.trim_start();

        let fence_byte = if trimmed.starts_with("```") {
            Some(b'`')
        } else if trimmed.starts_with("~~~") {
            Some(b'~')
        } else {
            None
        };

        if let Some(ch) = fence_byte {
            let fence_len = trimmed.bytes().take_while(|b| *b == ch).count();
            let info = trimmed[fence_len..].trim();
            let language = info
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_owned();
            let content_start = if line_end < bytes.len() {
                line_end + 1
            } else {
                line_end
            };
            let mut scan = content_start;
            let mut closed_at = None;
            let mut content_end = bytes.len();

            while scan < bytes.len() {
                let inner_start = scan;
                let mut inner_end = scan;
                while inner_end < bytes.len() && bytes[inner_end] != b'\n' {
                    inner_end += 1;
                }
                let inner_raw = &source[inner_start..inner_end];
                let inner = inner_raw.strip_suffix('\r').unwrap_or(inner_raw).trim_start();
                let close_len = inner.bytes().take_while(|b| *b == ch).count();
                if close_len >= fence_len && inner[close_len..].trim().is_empty() {
                    content_end = inner_start;
                    closed_at = Some(if inner_end < bytes.len() {
                        inner_end + 1
                    } else {
                        inner_end
                    });
                    break;
                }
                scan = if inner_end < bytes.len() {
                    inner_end + 1
                } else {
                    inner_end
                };
            }

            let mut code = source[content_start..content_end].to_owned();
            if code.ends_with("\r\n") {
                code.truncate(code.len() - 2);
            } else if code.ends_with('\n') {
                code.pop();
            }

            let end_byte = closed_at.unwrap_or(bytes.len());
            blocks.push(FencedBlock {
                language,
                code,
                start_byte: line_start,
                end_byte,
            });
            pos = end_byte;
            continue;
        }

        pos = if line_end < bytes.len() {
            line_end + 1
        } else {
            line_end
        };
    }

    blocks
}

pub fn tokenize(language: Language, code: &str) -> Vec<Token> {
    match language {
        Language::Rust => tokenize_rust(code),
        Language::JavaScript => tokenize_js_ts(code, false),
        Language::TypeScript => tokenize_js_ts(code, true),
        Language::Json => tokenize_json(code),
        Language::Python => tokenize_python(code),
        Language::Css => tokenize_css(code),
        Language::Bash => tokenize_bash(code),
        Language::Plain => tokenize_plain(code),
    }
}

struct Scanner<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: u32,
    col: u32,
    tokens: Vec<Token>,
}

impl<'a> Scanner<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 0,
            col: 0,
            tokens: Vec::new(),
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn peek_str(&self, s: &str) -> bool {
        self.src[self.pos..].starts_with(s)
    }

    fn peek_next_non_ws(&self, from: usize) -> Option<u8> {
        let mut i = from;
        while i < self.bytes.len() {
            let b = self.bytes[i];
            if b != b' ' && b != b'\t' && b != b'\r' && b != b'\n' {
                return Some(b);
            }
            i += 1;
        }
        None
    }

    fn advance_to(&mut self, end: usize) -> &'a str {
        let slice = &self.src[self.pos..end];
        for ch in slice.chars() {
            if ch == '\n' {
                self.line += 1;
                self.col = 0;
            } else {
                self.col += 1;
            }
        }
        self.pos = end;
        slice
    }

    fn push_span(&mut self, token_type: TokenType, end: usize) {
        if end <= self.pos {
            return;
        }
        let line = self.line;
        let col = self.col;
        let text = self.advance_to(end).to_owned();
        if let Some(last) = self.tokens.last_mut() {
            if token_type == TokenType::Plain
                && last.token_type == TokenType::Plain
                && last.line == line
                && !text.contains('\n')
                && !last.text.contains('\n')
            {
                last.text.push_str(&text);
                return;
            }
        }
        self.tokens.push(Token {
            token_type,
            text,
            line,
            col,
        });
    }

    fn next_char_len(&self) -> usize {
        self.src[self.pos..].chars().next().map_or(0, char::len_utf8)
    }

    fn take_line_comment(&mut self) {
        let mut end = self.pos;
        while end < self.bytes.len() && self.bytes[end] != b'\n' {
            end += 1;
        }
        self.push_span(TokenType::Comment, end);
    }

    fn take_block_comment(&mut self, nested: bool) {
        let mut end = self.pos + 2;
        let mut depth = 1usize;
        while end < self.bytes.len() && depth > 0 {
            if nested && self.bytes[end] == b'/' && self.bytes.get(end + 1) == Some(&b'*') {
                depth += 1;
                end += 2;
            } else if self.bytes[end] == b'*' && self.bytes.get(end + 1) == Some(&b'/') {
                depth -= 1;
                end += 2;
            } else {
                end += 1;
            }
        }
        self.push_span(TokenType::Comment, end);
    }

    fn take_quoted(&mut self, quote: u8, allow_multiline: bool, token_type: TokenType) {
        let mut end = self.pos + 1;
        while end < self.bytes.len() {
            let b = self.bytes[end];
            if b == b'\\' && end + 1 < self.bytes.len() {
                end += 2;
                continue;
            }
            if b == quote {
                end += 1;
                break;
            }
            if b == b'\n' && !allow_multiline {
                break;
            }
            end += 1;
        }
        self.push_span(token_type, end);
    }

    fn take_number(&mut self, allow_hex_units: bool) {
        let mut end = self.pos;
        if self.bytes[end] == b'0' && end + 1 < self.bytes.len() {
            let prefix = self.bytes[end + 1];
            if matches!(prefix, b'x' | b'X' | b'b' | b'B' | b'o' | b'O') {
                end += 2;
                while end < self.bytes.len()
                    && (self.bytes[end].is_ascii_hexdigit() || self.bytes[end] == b'_')
                {
                    end += 1;
                }
                while end < self.bytes.len()
                    && (self.bytes[end].is_ascii_alphanumeric() || self.bytes[end] == b'_')
                {
                    end += 1;
                }
                self.push_span(TokenType::NumberLit, end);
                return;
            }
        }
        while end < self.bytes.len()
            && (self.bytes[end].is_ascii_digit() || self.bytes[end] == b'_')
        {
            end += 1;
        }
        if end < self.bytes.len()
            && self.bytes[end] == b'.'
            && self.bytes.get(end + 1).is_some_and(u8::is_ascii_digit)
        {
            end += 1;
            while end < self.bytes.len()
                && (self.bytes[end].is_ascii_digit() || self.bytes[end] == b'_')
            {
                end += 1;
            }
        }
        if end < self.bytes.len() && matches!(self.bytes[end], b'e' | b'E') {
            let mut exp_end = end + 1;
            if matches!(self.bytes.get(exp_end), Some(b'+' | b'-')) {
                exp_end += 1;
            }
            if self.bytes.get(exp_end).is_some_and(u8::is_ascii_digit) {
                end = exp_end;
                while end < self.bytes.len() && self.bytes[end].is_ascii_digit() {
                    end += 1;
                }
            }
        }
        if allow_hex_units {
            while end < self.bytes.len()
                && (self.bytes[end].is_ascii_alphabetic() || self.bytes[end] == b'%')
            {
                end += 1;
            }
        } else {
            while end < self.bytes.len()
                && (self.bytes[end].is_ascii_alphanumeric() || self.bytes[end] == b'_')
            {
                end += 1;
            }
        }
        self.push_span(TokenType::NumberLit, end);
    }

    fn take_ident_end(&self, extra_dash: bool) -> usize {
        let mut end = self.pos;
        while end < self.bytes.len() {
            let b = self.bytes[end];
            if b.is_ascii_alphanumeric() || b == b'_' || (extra_dash && b == b'-') {
                end += 1;
            } else {
                break;
            }
        }
        end
    }
}

fn is_pascal_type(word: &str) -> bool {
    let mut chars = word.chars();
    match chars.next() {
        Some(c) if c.is_ascii_uppercase() => {
            word.len() > 1 && chars.any(|ch| ch.is_ascii_lowercase())
        }
        _ => false,
    }
}

fn tokenize_plain(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    if !code.is_empty() {
        sc.push_span(TokenType::Plain, code.len());
    }
    sc.tokens
}

fn tokenize_rust(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'/' && sc.peek_at(1) == Some(b'/') {
            sc.take_line_comment();
        } else if b == b'/' && sc.peek_at(1) == Some(b'*') {
            sc.take_block_comment(true);
        } else if b == b'#' && (sc.peek_at(1) == Some(b'[') || sc.peek_str("#![")) {
            let mut end = sc.pos + 1;
            let mut depth = 0i32;
            while end < sc.bytes.len() {
                match sc.bytes[end] {
                    b'[' => depth += 1,
                    b']' => {
                        depth -= 1;
                        end += 1;
                        if depth <= 0 {
                            break;
                        }
                        continue;
                    }
                    b'\n' if depth <= 0 => break,
                    _ => {}
                }
                end += 1;
            }
            sc.push_span(TokenType::Attribute, end);
        } else if b == b'r'
            && matches!(sc.peek_at(1), Some(b'"' | b'#'))
            && try_rust_raw_string(&mut sc)
        {
            continue;
        } else if b == b'"' {
            sc.take_quoted(b'"', true, TokenType::StringLit);
        } else if b == b'\'' {
            if let Some(next) = sc.peek_at(1) {
                if next == b'\\' || sc.peek_at(2) == Some(b'\'') {
                    sc.take_quoted(b'\'', false, TokenType::StringLit);
                } else if next.is_ascii_alphabetic() || next == b'_' {
                    let mut end = sc.pos + 2;
                    while end < sc.bytes.len()
                        && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    sc.push_span(TokenType::TypeName, end);
                } else {
                    sc.push_span(TokenType::Punctuation, sc.pos + 1);
                }
            } else {
                sc.push_span(TokenType::Punctuation, sc.pos + 1);
            }
        } else if b.is_ascii_digit() {
            sc.take_number(false);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let end = sc.take_ident_end(false);
            let word = &sc.src[sc.pos..end];
            if matches!(word, "true" | "false") {
                sc.push_span(TokenType::Boolean, end);
            } else if is_rust_keyword(word) {
                sc.push_span(TokenType::Keyword, end);
            } else if is_rust_builtin_type(word) || is_pascal_type(word) {
                sc.push_span(TokenType::TypeName, end);
            } else if sc.bytes.get(end) == Some(&b'!')
                && sc.bytes.get(end + 1) != Some(&b'=')
            {
                sc.push_span(TokenType::Macro, end + 1);
            } else if sc.peek_next_non_ws(end) == Some(b'(') {
                sc.push_span(TokenType::Function, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if b.is_ascii_whitespace() {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        } else if matches!(b, b'{' | b'}' | b'(' | b')' | b'[' | b']' | b';' | b',' | b'.' | b':') {
            let end = if (b == b':' && sc.peek_at(1) == Some(b':'))
                || (b == b'.' && sc.peek_at(1) == Some(b'.'))
            {
                sc.pos + 2
            } else {
                sc.pos + 1
            };
            sc.push_span(TokenType::Punctuation, end);
        } else if is_operator_byte(b) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() && is_operator_byte(sc.bytes[end]) {
                end += 1;
            }
            sc.push_span(TokenType::Operator, end);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn try_rust_raw_string(sc: &mut Scanner<'_>) -> bool {
    let mut hashes = 0usize;
    let mut cursor = sc.pos + 1;
    while cursor < sc.bytes.len() && sc.bytes[cursor] == b'#' {
        hashes += 1;
        cursor += 1;
    }
    if sc.bytes.get(cursor) != Some(&b'"') {
        return false;
    }
    cursor += 1;
    while cursor < sc.bytes.len() {
        if sc.bytes[cursor] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && sc.bytes.get(cursor + 1 + matched) == Some(&b'#') {
                matched += 1;
            }
            if matched == hashes {
                cursor += 1 + hashes;
                break;
            }
        }
        cursor += 1;
    }
    sc.push_span(TokenType::StringLit, cursor);
    true
}

fn is_rust_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

fn is_rust_builtin_type(word: &str) -> bool {
    matches!(
        word,
        "Self"
            | "bool"
            | "char"
            | "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
    )
}

fn tokenize_js_ts(code: &str, is_ts: bool) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'/' && sc.peek_at(1) == Some(b'/') {
            sc.take_line_comment();
        } else if b == b'/' && sc.peek_at(1) == Some(b'*') {
            sc.take_block_comment(false);
        } else if b == b'"' || b == b'\'' {
            sc.take_quoted(b, false, TokenType::StringLit);
        } else if b == b'`' {
            sc.take_quoted(b'`', true, TokenType::StringLit);
        } else if b == b'@' && sc.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic()) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'_' || sc.bytes[end] == b'.')
            {
                end += 1;
            }
            sc.push_span(TokenType::Attribute, end);
        } else if b.is_ascii_digit() {
            sc.take_number(false);
        } else if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let mut end = sc.pos;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric()
                    || sc.bytes[end] == b'_'
                    || sc.bytes[end] == b'$')
            {
                end += 1;
            }
            let word = &sc.src[sc.pos..end];
            if matches!(word, "true" | "false" | "null" | "undefined") {
                sc.push_span(TokenType::Boolean, end);
            } else if is_js_keyword(word) || (is_ts && is_ts_keyword(word)) {
                sc.push_span(TokenType::Keyword, end);
            } else if (is_ts && is_ts_builtin_type(word)) || is_pascal_type(word) {
                sc.push_span(TokenType::TypeName, end);
            } else if sc.peek_next_non_ws(end) == Some(b'(') {
                sc.push_span(TokenType::Function, end);
            } else if sc.peek_next_non_ws(end) == Some(b':') {
                sc.push_span(TokenType::Property, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if b.is_ascii_whitespace() {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        } else if matches!(b, b'{' | b'}' | b'(' | b')' | b'[' | b']' | b';' | b',' | b'.' | b':') {
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else if is_operator_byte(b) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() && is_operator_byte(sc.bytes[end]) {
                end += 1;
            }
            sc.push_span(TokenType::Operator, end);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn is_js_keyword(word: &str) -> bool {
    matches!(
        word,
        "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "debugger"
            | "default"
            | "delete"
            | "do"
            | "else"
            | "export"
            | "extends"
            | "finally"
            | "for"
            | "from"
            | "function"
            | "if"
            | "import"
            | "in"
            | "instanceof"
            | "let"
            | "new"
            | "of"
            | "return"
            | "static"
            | "super"
            | "switch"
            | "this"
            | "throw"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "yield"
    )
}

fn is_ts_keyword(word: &str) -> bool {
    matches!(
        word,
        "abstract"
            | "as"
            | "declare"
            | "enum"
            | "implements"
            | "interface"
            | "is"
            | "keyof"
            | "namespace"
            | "override"
            | "private"
            | "protected"
            | "public"
            | "readonly"
            | "satisfies"
            | "type"
    )
}

fn is_ts_builtin_type(word: &str) -> bool {
    matches!(
        word,
        "any" | "bigint" | "boolean" | "never" | "number" | "object" | "string" | "symbol" | "unknown"
    )
}

fn tokenize_json(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'"' {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() {
                if sc.bytes[end] == b'\\' && end + 1 < sc.bytes.len() {
                    end += 2;
                    continue;
                }
                if sc.bytes[end] == b'"' {
                    end += 1;
                    break;
                }
                end += 1;
            }
            let is_key = sc.peek_next_non_ws(end) == Some(b':');
            sc.push_span(
                if is_key {
                    TokenType::Property
                } else {
                    TokenType::StringLit
                },
                end,
            );
        } else if b == b'-' && sc.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            sc.pos += 1;
            sc.take_number(false);
            if let Some(last) = sc.tokens.last_mut() {
                last.text.insert(0, '-');
                last.col = last.col.saturating_sub(1);
            }
        } else if b.is_ascii_digit() {
            sc.take_number(false);
        } else if b.is_ascii_alphabetic() {
            let end = sc.take_ident_end(false);
            let word = &sc.src[sc.pos..end];
            if matches!(word, "true" | "false" | "null") {
                sc.push_span(TokenType::Boolean, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn tokenize_python(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'#' {
            sc.take_line_comment();
        } else if sc.peek_str("\"\"\"") || sc.peek_str("'''") {
            let quote = &sc.src[sc.pos..sc.pos + 3];
            let mut end = sc.pos + 3;
            while end + 2 < sc.bytes.len() {
                if &sc.src[end..end + 3] == quote {
                    end += 3;
                    break;
                }
                if sc.bytes[end] == b'\\' {
                    end += 2;
                } else {
                    end += 1;
                }
            }
            if end > sc.bytes.len() {
                end = sc.bytes.len();
            }
            sc.push_span(TokenType::StringLit, end);
        } else if matches!(b, b'f' | b'r' | b'b' | b'u' | b'F' | b'R' | b'B')
            && matches!(sc.peek_at(1), Some(b'"' | b'\''))
        {
            let q = sc.peek_at(1).unwrap();
            let mut end = sc.pos + 2;
            while end < sc.bytes.len() {
                if sc.bytes[end] == b'\\' && end + 1 < sc.bytes.len() {
                    end += 2;
                    continue;
                }
                if sc.bytes[end] == q {
                    end += 1;
                    break;
                }
                if sc.bytes[end] == b'\n' {
                    break;
                }
                end += 1;
            }
            sc.push_span(TokenType::StringLit, end);
        } else if b == b'"' || b == b'\'' {
            sc.take_quoted(b, false, TokenType::StringLit);
        } else if b == b'@' && sc.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic() || c == b'_') {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric()
                    || sc.bytes[end] == b'_'
                    || sc.bytes[end] == b'.')
            {
                end += 1;
            }
            sc.push_span(TokenType::Attribute, end);
        } else if b.is_ascii_digit() {
            sc.take_number(false);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let end = sc.take_ident_end(false);
            let word = &sc.src[sc.pos..end];
            if matches!(word, "True" | "False" | "None") {
                sc.push_span(TokenType::Boolean, end);
            } else if is_python_keyword(word) {
                sc.push_span(TokenType::Keyword, end);
            } else if matches!(word, "int" | "str" | "float" | "bool" | "list" | "dict" | "tuple" | "set" | "bytes" | "Any")
                || is_pascal_type(word)
            {
                sc.push_span(TokenType::TypeName, end);
            } else if sc.peek_next_non_ws(end) == Some(b'(') {
                sc.push_span(TokenType::Function, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if matches!(b, b'{' | b'}' | b'(' | b')' | b'[' | b']' | b':' | b',' | b'.' | b';') {
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else if is_operator_byte(b) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() && is_operator_byte(sc.bytes[end]) {
                end += 1;
            }
            sc.push_span(TokenType::Operator, end);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn is_python_keyword(word: &str) -> bool {
    matches!(
        word,
        "and"
            | "as"
            | "assert"
            | "async"
            | "await"
            | "break"
            | "case"
            | "class"
            | "continue"
            | "def"
            | "del"
            | "elif"
            | "else"
            | "except"
            | "finally"
            | "for"
            | "from"
            | "global"
            | "if"
            | "import"
            | "in"
            | "is"
            | "lambda"
            | "match"
            | "nonlocal"
            | "not"
            | "or"
            | "pass"
            | "raise"
            | "return"
            | "try"
            | "while"
            | "with"
            | "yield"
    )
}

fn tokenize_css(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    let mut brace_depth = 0i32;

    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'/' && sc.peek_at(1) == Some(b'*') {
            sc.take_block_comment(false);
        } else if b == b'"' || b == b'\'' {
            sc.take_quoted(b, false, TokenType::StringLit);
        } else if b == b'@' && sc.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic()) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'-')
            {
                end += 1;
            }
            sc.push_span(TokenType::Keyword, end);
        } else if b == b'-' && sc.peek_at(1) == Some(b'-') {
            let mut end = sc.pos + 2;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'-' || sc.bytes[end] == b'_')
            {
                end += 1;
            }
            sc.push_span(TokenType::Variable, end);
        } else if b == b'#' {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'-' || sc.bytes[end] == b'_')
            {
                end += 1;
            }
            let ident = &sc.src[sc.pos + 1..end];
            let is_hex = brace_depth > 0
                && matches!(ident.len(), 3 | 4 | 6 | 8)
                && ident.bytes().all(|c| c.is_ascii_hexdigit());
            sc.push_span(
                if is_hex {
                    TokenType::NumberLit
                } else {
                    TokenType::Selector
                },
                end,
            );
        } else if b == b'.' && sc.peek_at(1).is_some_and(|c| c.is_ascii_alphabetic() || c == b'-') {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'-' || sc.bytes[end] == b'_')
            {
                end += 1;
            }
            sc.push_span(TokenType::Selector, end);
        } else if b == b'!' && sc.peek_str("!important") {
            sc.push_span(TokenType::Keyword, sc.pos + "!important".len());
        } else if b == b'{' {
            brace_depth += 1;
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else if b == b'}' {
            brace_depth = (brace_depth - 1).max(0);
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else if b.is_ascii_digit() {
            sc.take_number(true);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let end = sc.take_ident_end(true);
            let word = &sc.src[sc.pos..end];
            if sc.peek_at(end - sc.pos) == Some(b'(') {
                sc.push_span(TokenType::Function, end);
            } else if brace_depth > 0 && sc.peek_next_non_ws(end) == Some(b':') {
                sc.push_span(TokenType::Property, end);
            } else if brace_depth == 0 {
                sc.push_span(TokenType::Selector, end);
            } else if matches!(
                word,
                "none" | "flex" | "grid" | "block" | "absolute" | "relative" | "auto" | "solid" | "dashed" | "hidden" | "scroll" | "clip" | "center" | "transparent" | "inherit"
            ) {
                sc.push_span(TokenType::Keyword, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if matches!(b, b'(' | b')' | b'[' | b']' | b':' | b';' | b',') {
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else if is_operator_byte(b) {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() && is_operator_byte(sc.bytes[end]) {
                end += 1;
            }
            sc.push_span(TokenType::Operator, end);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn tokenize_bash(code: &str) -> Vec<Token> {
    let mut sc = Scanner::new(code);
    while !sc.is_eof() {
        let b = sc.peek().unwrap();
        if b == b'#' {
            sc.take_line_comment();
        } else if b == b'"' || b == b'\'' {
            sc.take_quoted(b, true, TokenType::StringLit);
        } else if b == b'$' {
            let mut end = sc.pos + 1;
            if sc.bytes.get(end) == Some(&b'{') {
                end += 1;
                while end < sc.bytes.len() && sc.bytes[end] != b'}' {
                    end += 1;
                }
                if sc.bytes.get(end) == Some(&b'}') {
                    end += 1;
                }
            } else if sc.bytes.get(end) == Some(&b'(') {
                end += 1;
            } else {
                while end < sc.bytes.len()
                    && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'_' || matches!(sc.bytes[end], b'?' | b'#' | b'@' | b'*'))
                {
                    end += 1;
                }
            }
            sc.push_span(TokenType::Variable, end);
        } else if b == b'-'
            && sc.peek_at(1).is_some_and(|c| c == b'-' || c.is_ascii_alphabetic())
        {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len()
                && (sc.bytes[end].is_ascii_alphanumeric() || sc.bytes[end] == b'-' || sc.bytes[end] == b'_')
            {
                end += 1;
            }
            sc.push_span(TokenType::Flag, end);
        } else if b.is_ascii_digit() {
            sc.take_number(false);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let end = sc.take_ident_end(true);
            let word = &sc.src[sc.pos..end];
            if is_bash_keyword(word) {
                sc.push_span(TokenType::Keyword, end);
            } else if matches!(word, "true" | "false") {
                sc.push_span(TokenType::Boolean, end);
            } else if sc.bytes.get(end) == Some(&b'=') {
                sc.push_span(TokenType::Variable, end);
            } else if matches!(
                word,
                "echo" | "printf" | "cd" | "ls" | "cat" | "grep" | "sed" | "awk" | "curl" | "git" | "cargo" | "bun" | "node" | "mkdir" | "rm" | "cp" | "mv" | "chmod"
            ) {
                sc.push_span(TokenType::Function, end);
            } else {
                sc.push_span(TokenType::Plain, end);
            }
        } else if matches!(b, b'|' | b'&' | b'>' | b'<' | b'=') {
            let mut end = sc.pos + 1;
            while end < sc.bytes.len() && matches!(sc.bytes[end], b'|' | b'&' | b'>' | b'<' | b'=') {
                end += 1;
            }
            sc.push_span(TokenType::Operator, end);
        } else if matches!(b, b'(' | b')' | b'[' | b']' | b'{' | b'}' | b';') {
            sc.push_span(TokenType::Punctuation, sc.pos + 1);
        } else {
            let step = sc.next_char_len();
            sc.push_span(TokenType::Plain, sc.pos + step);
        }
    }
    sc.tokens
}

fn is_bash_keyword(word: &str) -> bool {
    matches!(
        word,
        "case"
            | "do"
            | "done"
            | "elif"
            | "else"
            | "esac"
            | "exit"
            | "export"
            | "fi"
            | "for"
            | "function"
            | "if"
            | "in"
            | "local"
            | "readonly"
            | "return"
            | "set"
            | "source"
            | "then"
            | "unset"
            | "until"
            | "while"
    )
}

fn is_operator_byte(b: u8) -> bool {
    matches!(
        b,
        b'+' | b'-' | b'*' | b'/' | b'%' | b'=' | b'!' | b'<' | b'>' | b'&' | b'|' | b'^' | b'~' | b'?'
    )
}
