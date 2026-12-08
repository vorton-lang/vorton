use crate::ast::Span;
use crate::diagnostic::{
    ExpectedToken, FoundToken, FrontendDiagnostic, LexicalDiagnosticKind, TokenClass,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Token {
    pub(crate) tag: Tag,
    pub(crate) span: Span,
    /// Whether a line break separates this token from the previous one.
    pub(crate) newline_before: bool,
    /// The name of an identifier, the digits of a number or the decoded
    /// content of a string segment; empty for every other token.
    pub(crate) text: String,
}

/// The kind of a token. The tags are declared in the order of
/// [`TEXT_TOKENS`], then of [`FIXED_TOKENS`], then `Eof`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tag {
    Ident,
    Integer,
    Float,
    String,
    /// A raw string between `r"` and `"`.
    RawString,
    /// A raw string between `r#"` and `"#`.
    HashRawString,
    InterpolationStart,
    InterpolationMiddle,
    InterpolationEnd,
    Fn,
    Let,
    Mut,
    Const,
    Struct,
    Enum,
    Match,
    Impl,
    Effect,
    Handle,
    With,
    If,
    Else,
    Catch,
    Return,
    For,
    In,
    Pub,
    Where,
    True,
    False,
    Trait,
    While,
    Break,
    Continue,
    Loop,
    Use,
    As,
    Extern,
    Mod,
    Super,
    Requires,
    Unsafe,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqualEqual,
    BangEqual,
    Less,
    Greater,
    LessEqual,
    GreaterEqual,
    AndAnd,
    OrOr,
    Bang,
    Pipe,
    Amp,
    Equal,
    PlusEqual,
    MinusEqual,
    StarEqual,
    SlashEqual,
    PercentEqual,
    DotDot,
    DotDotEqual,
    Dot,
    ColonColon,
    Arrow,
    FatArrow,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semicolon,
    Eof,
}

/// The tags of the tokens that carry text, with their classes.
const TEXT_TOKENS: &[(Tag, TokenClass)] = &[
    (Tag::Ident, TokenClass::Identifier),
    (Tag::Integer, TokenClass::IntegerLiteral),
    (Tag::Float, TokenClass::FloatLiteral),
    (Tag::String, TokenClass::StringLiteral),
    (Tag::RawString, TokenClass::RawStringLiteral),
    (Tag::HashRawString, TokenClass::RawStringLiteral),
    (Tag::InterpolationStart, TokenClass::InterpolatedStringStart),
    (
        Tag::InterpolationMiddle,
        TokenClass::InterpolatedStringMiddle,
    ),
    (Tag::InterpolationEnd, TokenClass::InterpolatedStringEnd),
];

/// The tags of the tokens with a fixed spelling, with their spellings: the
/// keywords, then the punctuation.
const FIXED_TOKENS: &[(Tag, &str)] = &[
    (Tag::Fn, "fn"),
    (Tag::Let, "let"),
    (Tag::Mut, "mut"),
    (Tag::Const, "const"),
    (Tag::Struct, "struct"),
    (Tag::Enum, "enum"),
    (Tag::Match, "match"),
    (Tag::Impl, "impl"),
    (Tag::Effect, "effect"),
    (Tag::Handle, "handle"),
    (Tag::With, "with"),
    (Tag::If, "if"),
    (Tag::Else, "else"),
    (Tag::Catch, "catch"),
    (Tag::Return, "return"),
    (Tag::For, "for"),
    (Tag::In, "in"),
    (Tag::Pub, "pub"),
    (Tag::Where, "where"),
    (Tag::True, "true"),
    (Tag::False, "false"),
    (Tag::Trait, "trait"),
    (Tag::While, "while"),
    (Tag::Break, "break"),
    (Tag::Continue, "continue"),
    (Tag::Loop, "loop"),
    (Tag::Use, "use"),
    (Tag::As, "as"),
    (Tag::Extern, "extern"),
    (Tag::Mod, "mod"),
    (Tag::Super, "super"),
    (Tag::Requires, "requires"),
    (Tag::Unsafe, "unsafe"),
    (Tag::Plus, "+"),
    (Tag::Minus, "-"),
    (Tag::Star, "*"),
    (Tag::Slash, "/"),
    (Tag::Percent, "%"),
    (Tag::EqualEqual, "=="),
    (Tag::BangEqual, "!="),
    (Tag::Less, "<"),
    (Tag::Greater, ">"),
    (Tag::LessEqual, "<="),
    (Tag::GreaterEqual, ">="),
    (Tag::AndAnd, "&&"),
    (Tag::OrOr, "||"),
    (Tag::Bang, "!"),
    (Tag::Pipe, "|"),
    (Tag::Amp, "&"),
    (Tag::Equal, "="),
    (Tag::PlusEqual, "+="),
    (Tag::MinusEqual, "-="),
    (Tag::StarEqual, "*="),
    (Tag::SlashEqual, "/="),
    (Tag::PercentEqual, "%="),
    (Tag::DotDot, ".."),
    (Tag::DotDotEqual, "..="),
    (Tag::Dot, "."),
    (Tag::ColonColon, "::"),
    (Tag::Arrow, "->"),
    (Tag::FatArrow, "=>"),
    (Tag::LParen, "("),
    (Tag::RParen, ")"),
    (Tag::LBrace, "{"),
    (Tag::RBrace, "}"),
    (Tag::LBracket, "["),
    (Tag::RBracket, "]"),
    (Tag::Comma, ","),
    (Tag::Colon, ":"),
    (Tag::Semicolon, ";"),
];

// Every tag but `Eof` has exactly one entry in the two tables, at its
// position in the declaration order.
const _: () = {
    let mut index = 0;
    while index < TEXT_TOKENS.len() {
        assert!(TEXT_TOKENS[index].0 as usize == index);
        index += 1;
    }
    let mut index = 0;
    while index < FIXED_TOKENS.len() {
        assert!(FIXED_TOKENS[index].0 as usize == TEXT_TOKENS.len() + index);
        index += 1;
    }
    assert!(Tag::Eof as usize == TEXT_TOKENS.len() + FIXED_TOKENS.len());
};

/// For each ASCII byte, the entries of [`FIXED_TOKENS`] whose spellings
/// start with it, longest first. No byte starts more than four spellings,
/// or evaluating this fails.
const FIXED_TOKENS_BY_FIRST_BYTE: [[Option<(Tag, &str)>; 4]; 128] = {
    let mut table: [[Option<(Tag, &str)>; 4]; 128] = [[None; 4]; 128];
    let mut index = 0;
    while index < FIXED_TOKENS.len() {
        let mut entry = FIXED_TOKENS[index];
        let candidates = &mut table[entry.1.as_bytes()[0] as usize];
        let mut slot = 0;
        while let Some(occupant) = candidates[slot] {
            if occupant.1.len() < entry.1.len() {
                candidates[slot] = Some(entry);
                entry = occupant;
            }
            slot += 1;
        }
        candidates[slot] = Some(entry);
        index += 1;
    }
    table
};

/// The entries of [`FIXED_TOKENS`] whose spellings start with `byte`,
/// longest first.
fn fixed_tokens_starting_with(byte: u8) -> impl Iterator<Item = (Tag, &'static str)> {
    FIXED_TOKENS_BY_FIRST_BYTE
        .get(usize::from(byte))
        .into_iter()
        .flatten()
        .map_while(|&entry| entry)
}

impl Tag {
    /// Every tag, in declaration order.
    pub(crate) fn all() -> impl Iterator<Item = Self> {
        let text = TEXT_TOKENS.iter().map(|&(tag, _)| tag);
        let fixed = FIXED_TOKENS.iter().map(|&(tag, _)| tag);
        text.chain(fixed).chain([Self::Eof])
    }

    pub(crate) fn expected(self) -> ExpectedToken {
        if let Some(class) = self.class() {
            ExpectedToken::Class(class)
        } else if let Some(spelling) = self.spelling() {
            ExpectedToken::Fixed(spelling.to_owned())
        } else {
            ExpectedToken::Eof
        }
    }

    pub(crate) fn found(self) -> FoundToken {
        if let Some(class) = self.class() {
            FoundToken::Class(class)
        } else if let Some(spelling) = self.spelling() {
            FoundToken::Fixed(spelling.to_owned())
        } else {
            FoundToken::Eof
        }
    }

    fn class(self) -> Option<TokenClass> {
        TEXT_TOKENS.get(self as usize).map(|&(_, class)| class)
    }

    fn spelling(self) -> Option<&'static str> {
        let index = (self as usize).checked_sub(TEXT_TOKENS.len())?;
        FIXED_TOKENS.get(index).map(|&(_, spelling)| spelling)
    }
}

pub(crate) fn lex(source: &str) -> Result<Vec<Token>, FrontendDiagnostic> {
    let mut lexer = Lexer {
        source,
        bytes: source.as_bytes(),
        position: 0,
        tokens: Vec::new(),
        saw_newline: false,
    };
    lexer.lex_top_level()?;
    lexer.tokens.push(Token {
        tag: Tag::Eof,
        span: Span::new(source.len(), source.len()),
        newline_before: lexer.saw_newline,
        text: String::new(),
    });
    Ok(lexer.tokens)
}

struct Lexer<'source> {
    source: &'source str,
    bytes: &'source [u8],
    position: usize,
    tokens: Vec<Token>,
    saw_newline: bool,
}

impl Lexer<'_> {
    fn lex_top_level(&mut self) -> Result<(), FrontendDiagnostic> {
        loop {
            self.skip_trivia();
            if self.position == self.bytes.len() {
                return Ok(());
            }
            self.lex_token()?;
        }
    }

    fn lex_interpolation(&mut self, interpolation_start: usize) -> Result<(), FrontendDiagnostic> {
        let mut brace_depth = 0usize;
        loop {
            self.skip_trivia();
            if self.position == self.bytes.len() {
                return Err(self.error_from(
                    interpolation_start,
                    LexicalDiagnosticKind::UnterminatedInterpolation,
                ));
            }
            match self.bytes[self.position] {
                b'{' => {
                    let start = self.position;
                    self.position += 1;
                    brace_depth += 1;
                    self.push(Tag::LBrace, start, String::new());
                }
                b'}' if brace_depth == 0 => {
                    let segment_start = self.position;
                    self.position += 1;
                    return self.lex_interpolation_continuation(interpolation_start, segment_start);
                }
                b'}' => {
                    let start = self.position;
                    self.position += 1;
                    brace_depth -= 1;
                    self.push(Tag::RBrace, start, String::new());
                }
                _ => self.lex_token()?,
            }
        }
    }

    fn lex_token(&mut self) -> Result<(), FrontendDiagnostic> {
        let start = self.position;

        if self.starts_with(b"r#\"") {
            return self.lex_raw_string(Tag::HashRawString, 3, b"\"#");
        }
        if self.starts_with(b"r\"") {
            return self.lex_raw_string(Tag::RawString, 2, b"\"");
        }

        let byte = self.bytes[start];
        if is_ident_start(byte) {
            self.position += 1;
            while self.position < self.bytes.len() && is_ident_continue(self.bytes[self.position]) {
                self.position += 1;
            }
            let spelling = &self.source[start..self.position];
            match keyword(spelling) {
                Some(tag) => self.push(tag, start, String::new()),
                None => self.push(Tag::Ident, start, spelling.to_owned()),
            }
            return Ok(());
        }
        if byte.is_ascii_digit() {
            return self.lex_number();
        }
        if byte == b'"' {
            return self.lex_cooked_string();
        }

        let longest = fixed_tokens_starting_with(byte)
            .find(|(_, spelling)| self.starts_with(spelling.as_bytes()));
        let Some((tag, spelling)) = longest else {
            let width = self.source[start..]
                .chars()
                .next()
                .expect("position is before EOF")
                .len_utf8();
            self.position += width;
            return Err(FrontendDiagnostic::lexical(
                Span::new(start, self.position),
                LexicalDiagnosticKind::UnexpectedCharacter,
            ));
        };
        self.position += spelling.len();
        self.push(tag, start, String::new());
        Ok(())
    }

    fn lex_number(&mut self) -> Result<(), FrontendDiagnostic> {
        let start = self.position;
        while self.position < self.bytes.len() && self.bytes[self.position].is_ascii_digit() {
            self.position += 1;
        }
        // After `.`, a number is a tuple index, so `pair.0.1` is two indices.
        let after_dot = self
            .tokens
            .last()
            .is_some_and(|token| token.tag == Tag::Dot && token.span.end == start);
        let is_float = !after_dot
            && self.position + 1 < self.bytes.len()
            && self.bytes[self.position] == b'.'
            && self.bytes[self.position + 1].is_ascii_digit();
        let tag = if is_float {
            self.position += 1;
            while self.position < self.bytes.len() && self.bytes[self.position].is_ascii_digit() {
                self.position += 1;
            }
            Tag::Float
        } else {
            Tag::Integer
        };
        self.push(tag, start, self.source[start..self.position].to_owned());
        Ok(())
    }

    fn lex_raw_string(
        &mut self,
        tag: Tag,
        prefix_length: usize,
        terminator: &[u8],
    ) -> Result<(), FrontendDiagnostic> {
        let start = self.position;
        self.position += prefix_length;
        let content_start = self.position;
        while self.position < self.bytes.len() {
            if self.bytes[self.position..].starts_with(terminator) {
                let value = self.source[content_start..self.position].to_owned();
                self.position += terminator.len();
                self.push(tag, start, value);
                return Ok(());
            }
            self.position += self.source[self.position..]
                .chars()
                .next()
                .expect("position is before EOF")
                .len_utf8();
        }
        Err(self.error_from(start, LexicalDiagnosticKind::UnterminatedRawString))
    }

    fn lex_cooked_string(&mut self) -> Result<(), FrontendDiagnostic> {
        let start = self.position;
        self.position += 1;
        let mut value = String::new();
        loop {
            if self.position == self.bytes.len() {
                return Err(self.error_from(start, LexicalDiagnosticKind::UnterminatedCookedString));
            }
            if self.bytes[self.position] == b'"' {
                self.position += 1;
                self.push(Tag::String, start, value);
                return Ok(());
            }
            if self.starts_with(b"${") {
                self.position += 2;
                self.push(Tag::InterpolationStart, start, value);
                return self.lex_interpolation(start);
            }
            self.push_cooked_character(
                &mut value,
                start,
                LexicalDiagnosticKind::UnterminatedCookedString,
            )?;
        }
    }

    fn lex_interpolation_continuation(
        &mut self,
        interpolation_start: usize,
        segment_start: usize,
    ) -> Result<(), FrontendDiagnostic> {
        let mut value = String::new();
        loop {
            if self.position == self.bytes.len() {
                return Err(self.error_from(
                    interpolation_start,
                    LexicalDiagnosticKind::UnterminatedInterpolation,
                ));
            }
            if self.bytes[self.position] == b'"' {
                self.position += 1;
                self.push(Tag::InterpolationEnd, segment_start, value);
                return Ok(());
            }
            if self.starts_with(b"${") {
                self.position += 2;
                self.push(Tag::InterpolationMiddle, segment_start, value);
                return self.lex_interpolation(interpolation_start);
            }
            self.push_cooked_character(
                &mut value,
                interpolation_start,
                LexicalDiagnosticKind::UnterminatedInterpolation,
            )?;
        }
    }

    fn push_cooked_character(
        &mut self,
        value: &mut String,
        unterminated_start: usize,
        unterminated_kind: LexicalDiagnosticKind,
    ) -> Result<(), FrontendDiagnostic> {
        let start = self.position;
        match self.bytes[start] {
            b'\r' | b'\n' => Err(FrontendDiagnostic::lexical(
                Span::new(unterminated_start, start),
                unterminated_kind,
            )),
            b'\\' => {
                self.position += 1;
                if self.position == self.bytes.len() {
                    return Err(FrontendDiagnostic::lexical(
                        Span::new(start, self.position),
                        LexicalDiagnosticKind::InvalidEscape,
                    ));
                }
                let decoded = match self.bytes[self.position] {
                    b'\\' => '\\',
                    b'"' => '"',
                    b'n' => '\n',
                    b't' => '\t',
                    b'r' => '\r',
                    b'0' => '\0',
                    _ => {
                        let width = self.source[self.position..]
                            .chars()
                            .next()
                            .expect("position is before EOF")
                            .len_utf8();
                        self.position += width;
                        return Err(FrontendDiagnostic::lexical(
                            Span::new(start, self.position),
                            LexicalDiagnosticKind::InvalidEscape,
                        ));
                    }
                };
                self.position += 1;
                value.push(decoded);
                Ok(())
            }
            _ => {
                let character = self.source[start..]
                    .chars()
                    .next()
                    .expect("position is before EOF");
                self.position += character.len_utf8();
                value.push(character);
                Ok(())
            }
        }
    }

    fn skip_trivia(&mut self) {
        loop {
            while self.position < self.bytes.len()
                && matches!(self.bytes[self.position], b' ' | b'\t' | b'\r' | b'\n')
            {
                if matches!(self.bytes[self.position], b'\r' | b'\n') {
                    self.saw_newline = true;
                }
                self.position += 1;
            }
            if self.starts_with(b"//") {
                self.position += 2;
                while self.position < self.bytes.len()
                    && !matches!(self.bytes[self.position], b'\r' | b'\n')
                {
                    self.position += 1;
                }
                continue;
            }
            return;
        }
    }

    fn starts_with(&self, spelling: &[u8]) -> bool {
        self.bytes[self.position..].starts_with(spelling)
    }

    fn push(&mut self, tag: Tag, start: usize, text: String) {
        self.tokens.push(Token {
            tag,
            span: Span::new(start, self.position),
            newline_before: std::mem::take(&mut self.saw_newline),
            text,
        });
    }

    fn error_from(&self, start: usize, kind: LexicalDiagnosticKind) -> FrontendDiagnostic {
        FrontendDiagnostic::lexical(Span::new(start, self.position), kind)
    }
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn is_ident_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

fn keyword(spelling: &str) -> Option<Tag> {
    let first = *spelling.as_bytes().first()?;
    if !is_ident_start(first) {
        return None;
    }
    fixed_tokens_starting_with(first)
        .find(|&(_, fixed)| fixed == spelling)
        .map(|(tag, _)| tag)
}

pub(crate) fn is_keyword(spelling: &str) -> bool {
    keyword(spelling).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::FrontendDiagnosticKind;

    fn tags(source: &str) -> Vec<Tag> {
        lex(source)
            .expect("source should lex")
            .into_iter()
            .map(|token| token.tag)
            .collect()
    }

    fn tag_and_text(token: &Token) -> (Tag, &str) {
        (token.tag, &token.text)
    }

    #[test]
    fn scans_every_fixed_token() {
        let source = "fn let mut const struct enum match impl effect handle with if else \
            catch return for in pub where true false trait while break continue loop \
            use as extern mod super requires unsafe \
            + - * / % == != < > <= >= && || ! | & = += -= *= /= %= .. ..= . :: -> => \
            ( ) { } [ ] , : ;";
        assert_eq!(
            tags(source),
            vec![
                Tag::Fn,
                Tag::Let,
                Tag::Mut,
                Tag::Const,
                Tag::Struct,
                Tag::Enum,
                Tag::Match,
                Tag::Impl,
                Tag::Effect,
                Tag::Handle,
                Tag::With,
                Tag::If,
                Tag::Else,
                Tag::Catch,
                Tag::Return,
                Tag::For,
                Tag::In,
                Tag::Pub,
                Tag::Where,
                Tag::True,
                Tag::False,
                Tag::Trait,
                Tag::While,
                Tag::Break,
                Tag::Continue,
                Tag::Loop,
                Tag::Use,
                Tag::As,
                Tag::Extern,
                Tag::Mod,
                Tag::Super,
                Tag::Requires,
                Tag::Unsafe,
                Tag::Plus,
                Tag::Minus,
                Tag::Star,
                Tag::Slash,
                Tag::Percent,
                Tag::EqualEqual,
                Tag::BangEqual,
                Tag::Less,
                Tag::Greater,
                Tag::LessEqual,
                Tag::GreaterEqual,
                Tag::AndAnd,
                Tag::OrOr,
                Tag::Bang,
                Tag::Pipe,
                Tag::Amp,
                Tag::Equal,
                Tag::PlusEqual,
                Tag::MinusEqual,
                Tag::StarEqual,
                Tag::SlashEqual,
                Tag::PercentEqual,
                Tag::DotDot,
                Tag::DotDotEqual,
                Tag::Dot,
                Tag::ColonColon,
                Tag::Arrow,
                Tag::FatArrow,
                Tag::LParen,
                Tag::RParen,
                Tag::LBrace,
                Tag::RBrace,
                Tag::LBracket,
                Tag::RBracket,
                Tag::Comma,
                Tag::Colon,
                Tag::Semicolon,
                Tag::Eof,
            ]
        );
    }

    #[test]
    fn applies_boundaries_longest_match_and_decimal_rules() {
        let tokens = lex("mut_value 1..2 12.340 type self alias move test").unwrap();
        assert_eq!(tag_and_text(&tokens[0]), (Tag::Ident, "mut_value"));
        assert_eq!(tag_and_text(&tokens[1]), (Tag::Integer, "1"));
        assert_eq!(tokens[2].tag, Tag::DotDot);
        assert_eq!(tag_and_text(&tokens[3]), (Tag::Integer, "2"));
        assert_eq!(tag_and_text(&tokens[4]), (Tag::Float, "12.340"));
        assert!(tokens[5..10].iter().all(|token| token.tag == Tag::Ident));
    }

    #[test]
    fn reads_numbers_right_after_a_dot_as_tuple_indices() {
        assert_eq!(
            tags("pair.0.1 pair. 0.5"),
            vec![
                Tag::Ident,
                Tag::Dot,
                Tag::Integer,
                Tag::Dot,
                Tag::Integer,
                Tag::Ident,
                Tag::Dot,
                Tag::Float,
                Tag::Eof,
            ]
        );
    }

    #[test]
    fn decodes_cooked_and_preserves_raw_strings() {
        let source = "\"a\\n\\t\\r\\0\\\\\\\"λ\" r\"a\\nb\" r#\"a\"b#\r\n\0\"#";
        let tokens = lex(source).unwrap();
        assert_eq!(tag_and_text(&tokens[0]), (Tag::String, "a\n\t\r\0\\\"λ"));
        assert_eq!(tag_and_text(&tokens[1]), (Tag::RawString, "a\\nb"));
        assert_eq!(
            tag_and_text(&tokens[2]),
            (Tag::HashRawString, "a\"b#\r\n\0")
        );
    }

    #[test]
    fn nests_braces_and_interpolated_strings() {
        let tokens = lex(r#""a${outer(Item { field: "b${inner}" })}c${last}d""#).unwrap();
        assert_eq!(
            tokens.iter().map(|token| token.tag).collect::<Vec<_>>(),
            vec![
                Tag::InterpolationStart,
                Tag::Ident,
                Tag::LParen,
                Tag::Ident,
                Tag::LBrace,
                Tag::Ident,
                Tag::Colon,
                Tag::InterpolationStart,
                Tag::Ident,
                Tag::InterpolationEnd,
                Tag::RBrace,
                Tag::RParen,
                Tag::InterpolationMiddle,
                Tag::Ident,
                Tag::InterpolationEnd,
                Tag::Eof,
            ]
        );
        assert_eq!(tokens[0].text, "a");
        assert_eq!(tokens[12].text, "c");
        assert_eq!(tokens[14].text, "d");
    }

    #[test]
    fn retains_utf8_and_crlf_byte_spans() {
        let tokens = lex("// λ\r\nname\r\n\"λ\"").unwrap();
        assert_eq!(tokens[0].span, Span::new(7, 11));
        assert_eq!(tokens[1].span, Span::new(13, 17));
    }

    #[test]
    fn reports_each_lexical_diagnostic_kind() {
        let cases = [
            ("@", LexicalDiagnosticKind::UnexpectedCharacter),
            ("\"\\x\"", LexicalDiagnosticKind::InvalidEscape),
            ("\"open", LexicalDiagnosticKind::UnterminatedCookedString),
            ("r#\"open", LexicalDiagnosticKind::UnterminatedRawString),
            ("\"${open", LexicalDiagnosticKind::UnterminatedInterpolation),
        ];
        for (source, expected) in cases {
            let diagnostic = lex(source).expect_err(source);
            assert_eq!(
                diagnostic.kind,
                FrontendDiagnosticKind::Lexical(expected),
                "{source:?}"
            );
        }
    }
}
