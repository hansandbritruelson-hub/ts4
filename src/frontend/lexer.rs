use unicode_ident::{is_xid_continue, is_xid_start};

use super::source::{SourceText, TextOffset, TextSpan};
use super::syntax::{LexedToken, ParseOptions, ParseOptionsError, TokenFlags, TokenKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LexErrorKind {
    UnexpectedCharacter,
    InvalidUnicodeEscape,
    InvalidNumericLiteral,
    UnterminatedBlockComment,
    UnterminatedStringLiteral,
    UnterminatedTemplateLiteral,
    UnterminatedRegularExpression,
    DecoratorsDisabled,
    Stage3SyntaxRequired(&'static str),
    JsxDisabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LexError {
    pub kind: LexErrorKind,
    pub span: TextSpan,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JsxLexMode {
    #[default]
    Disabled,
    Tag,
    ChildText,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LexedSource {
    pub tokens: Vec<LexedToken>,
    pub diagnostics: Vec<LexError>,
}

impl LexedSource {
    pub fn cursor(&self) -> TokenCursor<'_> {
        TokenCursor::new(&self.tokens)
    }
}

#[derive(Clone, Copy, Debug)]
enum HiddenResume {
    Template,
    Jsx(JsxLexMode),
}

#[derive(Clone, Copy, Debug)]
struct HiddenBraceContext {
    brace_depth: usize,
    resume: HiddenResume,
}

#[derive(Clone, Copy, Debug)]
struct DigitScan {
    digits: usize,
    valid: bool,
}

#[derive(Clone)]
pub struct Lexer<'a> {
    source: &'a SourceText,
    text: &'a str,
    options: ParseOptions,
    offset: usize,
    diagnostics: Vec<LexError>,
    last_significant: Option<TokenKind>,
    saw_preceding_line_terminator: bool,
    hidden_brace_stack: Vec<HiddenBraceContext>,
    pending_template_resume: bool,
    jsx_mode: JsxLexMode,
}

#[derive(Clone, Debug)]
pub struct TokenCursor<'a> {
    tokens: &'a [LexedToken],
    raw_index: usize,
}

impl<'a> TokenCursor<'a> {
    pub fn new(tokens: &'a [LexedToken]) -> Self {
        let mut cursor = Self {
            tokens,
            raw_index: 0,
        };
        cursor.skip_trivia();
        cursor
    }

    pub fn current(&self) -> Option<LexedToken> {
        self.tokens.get(self.raw_index).copied()
    }

    pub fn current_kind(&self) -> Option<TokenKind> {
        self.current().map(|token| token.kind)
    }

    pub fn current_raw(&self) -> Option<LexedToken> {
        self.tokens.get(self.raw_index).copied()
    }

    pub fn raw_index(&self) -> usize {
        self.raw_index
    }

    pub fn advance(&mut self) {
        if self.raw_index < self.tokens.len() {
            self.raw_index += 1;
            self.skip_trivia();
        }
    }

    pub fn advance_raw(&mut self) {
        if self.raw_index < self.tokens.len() {
            self.raw_index += 1;
        }
    }

    fn skip_trivia(&mut self) {
        while matches!(self.tokens.get(self.raw_index), Some(token) if token.is_trivia()) {
            self.raw_index += 1;
        }
    }
}

pub fn lex_source(
    source: &SourceText,
    options: ParseOptions,
) -> Result<LexedSource, ParseOptionsError> {
    let mut lexer = Lexer::new(source, options)?;
    Ok(lexer.lex_all())
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a SourceText, options: ParseOptions) -> Result<Self, ParseOptionsError> {
        let options = options.validate()?;
        Ok(Self {
            source,
            text: source.text(),
            options,
            offset: 0,
            diagnostics: Vec::new(),
            last_significant: None,
            saw_preceding_line_terminator: false,
            hidden_brace_stack: Vec::new(),
            pending_template_resume: false,
            jsx_mode: JsxLexMode::Disabled,
        })
    }

    pub fn lex_all(&mut self) -> LexedSource {
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token();
            let is_eof = token.kind == TokenKind::EndOfFile;
            tokens.push(token);
            if is_eof {
                break;
            }
        }
        LexedSource {
            tokens,
            diagnostics: self.diagnostics.clone(),
        }
    }

    pub fn diagnostics(&self) -> &[LexError] {
        &self.diagnostics
    }

    pub fn into_diagnostics(self) -> Vec<LexError> {
        self.diagnostics
    }

    pub fn jsx_mode(&self) -> JsxLexMode {
        self.jsx_mode
    }

    pub fn enter_jsx_tag_mode(&mut self) -> Result<(), LexErrorKind> {
        if !self.options.supports_jsx() {
            return Err(LexErrorKind::JsxDisabled);
        }
        self.jsx_mode = JsxLexMode::Tag;
        Ok(())
    }

    pub fn enter_jsx_child_mode(&mut self) -> Result<(), LexErrorKind> {
        if !self.options.supports_jsx() {
            return Err(LexErrorKind::JsxDisabled);
        }
        self.jsx_mode = JsxLexMode::ChildText;
        Ok(())
    }

    pub fn leave_jsx_mode(&mut self) {
        self.jsx_mode = JsxLexMode::Disabled;
    }

    pub fn next_token(&mut self) -> LexedToken {
        let token = self.next_token_core();
        self.finalize_token(token)
    }

    fn next_token_core(&mut self) -> LexedToken {
        if self.pending_template_resume {
            self.pending_template_resume = false;
            return self.scan_template_continuation();
        }

        match self.jsx_mode {
            JsxLexMode::Tag => return self.scan_jsx_tag_token(),
            JsxLexMode::ChildText => return self.scan_jsx_child_text(),
            JsxLexMode::Disabled => {}
        }

        if self.offset >= self.text.len() {
            return self.token(TokenKind::EndOfFile, self.offset, self.offset);
        }

        if self.offset == 0 && self.starts_with("#!") {
            return self.scan_shebang();
        }

        let ch = self
            .peek_char()
            .expect("checked offset against text length");
        if is_line_terminator_char(ch) {
            return self.scan_line_terminator();
        }
        if is_js_whitespace(ch) {
            return self.scan_whitespace();
        }
        if self.starts_with("//") {
            return self.scan_line_comment();
        }
        if self.starts_with("/*") {
            return self.scan_block_comment();
        }
        if ch == '"' || ch == '\'' {
            return self.scan_string_literal(ch);
        }
        if ch == '`' {
            return self.scan_template_start();
        }
        if ch == '.'
            && self
                .peek_nth_char(1)
                .is_some_and(|next| next.is_ascii_digit())
        {
            return self.scan_numeric_literal(true);
        }
        if ch.is_ascii_digit() {
            return self.scan_numeric_literal(false);
        }
        if ch == '#' {
            if matches!(self.peek_nth_char(1), Some(next) if is_identifier_start_candidate(next) || next == '\\')
            {
                return self.scan_private_identifier();
            }
            return self.scan_punctuator_or_error();
        }
        if is_identifier_start_candidate(ch) || ch == '\\' {
            let token = self.scan_identifier_or_keyword(false);
            if token.kind != TokenKind::Error {
                return token;
            }
        }
        if ch == '/' {
            return self.scan_slash_or_regular_expression();
        }

        self.scan_punctuator_or_error()
    }

    fn finalize_token(&mut self, mut token: LexedToken) -> LexedToken {
        if !token.is_trivia() {
            token.flags.preceded_by_line_terminator = self.saw_preceding_line_terminator;
        }

        match token.kind {
            TokenKind::LineTerminator => {
                self.saw_preceding_line_terminator = true;
            }
            TokenKind::BlockComment => {
                if token
                    .text(self.source)
                    .is_some_and(contains_line_terminator_text)
                {
                    self.saw_preceding_line_terminator = true;
                }
            }
            _ if token.is_trivia() => {}
            TokenKind::EndOfFile => {}
            _ => {
                self.saw_preceding_line_terminator = false;
                self.last_significant = Some(token.kind);
                self.apply_feature_gates(token.kind, token.span);
            }
        }

        token
    }

    fn apply_feature_gates(&mut self, kind: TokenKind, span: TextSpan) {
        match kind {
            TokenKind::At
                if matches!(
                    self.options.decorators,
                    super::syntax::DecoratorMode::Disabled
                ) =>
            {
                self.record_diagnostic(
                    LexErrorKind::DecoratorsDisabled,
                    span.start().raw(),
                    span.end().raw(),
                );
            }
            TokenKind::AccessorKeyword | TokenKind::UsingKeyword
                if matches!(
                    self.options.future_syntax,
                    super::syntax::FutureSyntaxPolicy::StableOnly
                ) =>
            {
                let feature = if kind == TokenKind::AccessorKeyword {
                    "accessor"
                } else {
                    "using"
                };
                self.record_diagnostic(
                    LexErrorKind::Stage3SyntaxRequired(feature),
                    span.start().raw(),
                    span.end().raw(),
                );
            }
            _ => {}
        }
    }

    fn scan_whitespace(&mut self) -> LexedToken {
        let start = self.offset;
        while matches!(self.peek_char(), Some(ch) if is_js_whitespace(ch)) {
            self.advance_char();
        }
        self.token(TokenKind::WhiteSpace, start, self.offset)
    }

    fn scan_line_terminator(&mut self) -> LexedToken {
        let start = self.offset;
        match self.peek_char() {
            Some('\r') => {
                self.advance_char();
                if self.peek_char() == Some('\n') {
                    self.advance_char();
                }
            }
            Some(_) => {
                self.advance_char();
            }
            None => {}
        }
        self.token(TokenKind::LineTerminator, start, self.offset)
    }

    fn scan_shebang(&mut self) -> LexedToken {
        let start = self.offset;
        self.offset += 2;
        while !matches!(
            self.peek_char(),
            None | Some('\n' | '\r' | '\u{2028}' | '\u{2029}')
        ) {
            self.advance_char();
        }
        self.token(TokenKind::Shebang, start, self.offset)
    }

    fn scan_line_comment(&mut self) -> LexedToken {
        let start = self.offset;
        self.offset += 2;
        while !matches!(
            self.peek_char(),
            None | Some('\n' | '\r' | '\u{2028}' | '\u{2029}')
        ) {
            self.advance_char();
        }
        self.token(TokenKind::LineComment, start, self.offset)
    }

    fn scan_block_comment(&mut self) -> LexedToken {
        let start = self.offset;
        self.offset += 2;
        let mut unterminated = true;
        while self.offset < self.text.len() {
            if self.starts_with("*/") {
                self.offset += 2;
                unterminated = false;
                break;
            }
            self.advance_char();
        }
        let mut token = self.token(TokenKind::BlockComment, start, self.offset);
        if unterminated {
            token.flags.unterminated = true;
            self.record_diagnostic(LexErrorKind::UnterminatedBlockComment, start, self.offset);
        }
        token
    }

    fn scan_string_literal(&mut self, quote: char) -> LexedToken {
        let start = self.offset;
        self.advance_char();
        let mut unterminated = true;
        while let Some(ch) = self.peek_char() {
            if ch == quote {
                self.advance_char();
                unterminated = false;
                break;
            }
            if is_line_terminator_char(ch) {
                break;
            }
            if ch == '\\' {
                self.advance_char();
                match self.peek_char() {
                    Some('\r') => {
                        self.advance_char();
                        if self.peek_char() == Some('\n') {
                            self.advance_char();
                        }
                    }
                    Some('\n' | '\u{2028}' | '\u{2029}') => {
                        self.advance_char();
                    }
                    Some('u') => {
                        let _ = self.consume_unicode_escape(false);
                    }
                    Some(_) => {
                        self.advance_char();
                    }
                    None => break,
                }
            } else {
                self.advance_char();
            }
        }

        let mut token = self.token(TokenKind::StringLiteral, start, self.offset);
        if unterminated {
            token.flags.unterminated = true;
            self.record_diagnostic(LexErrorKind::UnterminatedStringLiteral, start, self.offset);
        }
        token
    }

    fn scan_numeric_literal(&mut self, started_with_dot: bool) -> LexedToken {
        let start = self.offset;
        let mut valid = true;
        let mut kind = TokenKind::NumericLiteral;
        let mut has_fraction = started_with_dot;
        let mut has_exponent = false;

        if started_with_dot {
            self.advance_char();
            let digits = self.consume_digits(is_decimal_digit);
            valid &= digits.valid && digits.digits > 0;
        } else if self.starts_with("0x") || self.starts_with("0X") {
            self.offset += 2;
            let digits = self.consume_digits(is_hex_digit);
            valid &= digits.valid && digits.digits > 0;
            if self.peek_char() == Some('n') {
                self.advance_char();
                kind = TokenKind::BigIntLiteral;
            }
        } else if self.starts_with("0b") || self.starts_with("0B") {
            self.offset += 2;
            let digits = self.consume_digits(|ch| matches!(ch, '0' | '1'));
            valid &= digits.valid && digits.digits > 0;
            if self.peek_char() == Some('n') {
                self.advance_char();
                kind = TokenKind::BigIntLiteral;
            }
        } else if self.starts_with("0o") || self.starts_with("0O") {
            self.offset += 2;
            let digits = self.consume_digits(|ch| matches!(ch, '0'..='7'));
            valid &= digits.valid && digits.digits > 0;
            if self.peek_char() == Some('n') {
                self.advance_char();
                kind = TokenKind::BigIntLiteral;
            }
        } else {
            let integer_digits = self.consume_digits(is_decimal_digit);
            valid &= integer_digits.valid;
            if !started_with_dot
                && self.peek_char() == Some('.')
                && self.peek_nth_char(1) != Some('.')
            {
                has_fraction = true;
                self.advance_char();
                let fraction_digits = self.consume_digits(is_decimal_digit);
                valid &= fraction_digits.valid;
            }
            if matches!(self.peek_char(), Some('e' | 'E')) {
                has_exponent = true;
                self.advance_char();
                if matches!(self.peek_char(), Some('+' | '-')) {
                    self.advance_char();
                }
                let exponent_digits = self.consume_digits(is_decimal_digit);
                valid &= exponent_digits.valid && exponent_digits.digits > 0;
            }
            if !has_fraction && !has_exponent && self.peek_char() == Some('n') {
                self.advance_char();
                kind = TokenKind::BigIntLiteral;
            }
        }

        let token = self.token(kind, start, self.offset);
        if valid {
            token
        } else {
            self.record_diagnostic(LexErrorKind::InvalidNumericLiteral, start, self.offset);
            LexedToken {
                flags: TokenFlags {
                    unterminated: false,
                    ..token.flags
                },
                ..token
            }
        }
    }

    fn scan_private_identifier(&mut self) -> LexedToken {
        let start = self.offset;
        self.advance_char();
        let (decoded, escaped) = self.scan_identifier_body(false, false);
        if decoded.is_empty() {
            self.record_diagnostic(LexErrorKind::UnexpectedCharacter, start, self.offset);
            return self.token(TokenKind::Error, start, self.offset.max(start + 1));
        }
        let mut token = self.token(TokenKind::PrivateIdentifier, start, self.offset);
        token.flags.escaped_keyword = escaped;
        token
    }

    fn scan_identifier_or_keyword(&mut self, force_identifier: bool) -> LexedToken {
        let start = self.offset;
        let (decoded, escaped) = self.scan_identifier_body(force_identifier, false);
        if decoded.is_empty() {
            self.record_diagnostic(
                LexErrorKind::InvalidUnicodeEscape,
                start,
                self.offset.max(start + 1),
            );
            return self.token(TokenKind::Error, start, self.offset.max(start + 1));
        }
        let mut token = self.token(
            if force_identifier {
                TokenKind::Identifier
            } else {
                TokenKind::lookup_keyword(&decoded).unwrap_or(TokenKind::Identifier)
            },
            start,
            self.offset,
        );
        token.flags.escaped_keyword = escaped && token.kind.is_keyword();
        token
    }

    fn scan_jsx_identifier(&mut self) -> LexedToken {
        let start = self.offset;
        let (decoded, escaped) = self.scan_identifier_body(true, true);
        if decoded.is_empty() {
            self.record_diagnostic(
                LexErrorKind::InvalidUnicodeEscape,
                start,
                self.offset.max(start + 1),
            );
            return self.token(TokenKind::Error, start, self.offset.max(start + 1));
        }
        let mut token = self.token(TokenKind::Identifier, start, self.offset);
        token.flags.escaped_keyword = escaped;
        token
    }

    fn scan_identifier_body(
        &mut self,
        force_identifier: bool,
        allow_hyphen: bool,
    ) -> (String, bool) {
        let mut decoded = String::new();
        let mut escaped = false;
        let mut first = true;

        loop {
            if allow_hyphen && !first && self.peek_char() == Some('-') {
                self.advance_char();
                decoded.push('-');
                continue;
            }

            match self.peek_char() {
                Some('\\') => match self.consume_unicode_escape(true) {
                    Some(ch)
                        if if first {
                            is_identifier_start_char(ch)
                        } else {
                            is_identifier_part_char(ch)
                        } =>
                    {
                        decoded.push(ch);
                        escaped = true;
                        first = false;
                    }
                    Some(_) => {
                        self.record_diagnostic(
                            LexErrorKind::InvalidUnicodeEscape,
                            self.offset.saturating_sub(1),
                            self.offset,
                        );
                        break;
                    }
                    None => break,
                },
                Some(ch)
                    if if first {
                        is_identifier_start_char(ch) || (force_identifier && ch.is_ascii_digit())
                    } else {
                        is_identifier_part_char(ch)
                    } =>
                {
                    self.advance_char();
                    decoded.push(ch);
                    first = false;
                }
                _ => break,
            }
        }

        (decoded, escaped)
    }

    fn scan_slash_or_regular_expression(&mut self) -> LexedToken {
        if self.starts_with("/>") && self.jsx_mode == JsxLexMode::Tag {
            let token = self.token(TokenKind::SlashGreaterThan, self.offset, self.offset + 2);
            self.offset += 2;
            self.jsx_mode = JsxLexMode::ChildText;
            return token;
        }
        if self.can_start_regular_expression() {
            return self.scan_regular_expression_literal();
        }
        let start = self.offset;
        self.advance_char();
        if self.peek_char() == Some('=') {
            self.advance_char();
            self.token(TokenKind::SlashEquals, start, self.offset)
        } else {
            self.token(TokenKind::Slash, start, self.offset)
        }
    }

    fn scan_regular_expression_literal(&mut self) -> LexedToken {
        let start = self.offset;
        self.advance_char();
        let mut in_character_class = false;
        let mut unterminated = true;

        while let Some(ch) = self.peek_char() {
            if is_line_terminator_char(ch) {
                break;
            }
            if ch == '\\' {
                self.advance_char();
                if self.peek_char().is_some() {
                    self.advance_char();
                }
                continue;
            }
            if ch == '[' {
                in_character_class = true;
                self.advance_char();
                continue;
            }
            if ch == ']' {
                in_character_class = false;
                self.advance_char();
                continue;
            }
            if ch == '/' && !in_character_class {
                self.advance_char();
                unterminated = false;
                break;
            }
            self.advance_char();
        }

        if !unterminated {
            while matches!(self.peek_char(), Some(ch) if is_identifier_part_char(ch)) {
                self.advance_char();
            }
        }

        let mut token = self.token(TokenKind::RegularExpressionLiteral, start, self.offset);
        if unterminated {
            token.flags.unterminated = true;
            self.record_diagnostic(
                LexErrorKind::UnterminatedRegularExpression,
                start,
                self.offset,
            );
        }
        token
    }

    fn scan_template_start(&mut self) -> LexedToken {
        self.scan_template_chunk(true)
    }

    fn scan_template_continuation(&mut self) -> LexedToken {
        self.scan_template_chunk(false)
    }

    fn scan_template_chunk(&mut self, initial: bool) -> LexedToken {
        let start = self.offset;
        if initial {
            self.advance_char();
        }
        let mut unterminated = true;

        while let Some(ch) = self.peek_char() {
            match ch {
                '`' => {
                    self.advance_char();
                    let kind = if initial {
                        TokenKind::NoSubstitutionTemplate
                    } else {
                        TokenKind::TemplateTail
                    };
                    let mut token = self.token(kind, start, self.offset);
                    token.flags.unterminated = false;
                    return token;
                }
                '$' if self.peek_nth_char(1) == Some('{') => {
                    self.offset += 2;
                    self.hidden_brace_stack.push(HiddenBraceContext {
                        brace_depth: 0,
                        resume: HiddenResume::Template,
                    });
                    let kind = if initial {
                        TokenKind::TemplateHead
                    } else {
                        TokenKind::TemplateMiddle
                    };
                    return self.token(kind, start, self.offset);
                }
                '\\' => {
                    self.advance_char();
                    if self.peek_char().is_some() {
                        self.advance_char();
                    }
                }
                _ => {
                    self.advance_char();
                }
            }
            unterminated = false;
        }

        let kind = if initial {
            TokenKind::NoSubstitutionTemplate
        } else {
            TokenKind::TemplateTail
        };
        let mut token = self.token(kind, start, self.offset);
        if self.offset >= self.text.len() {
            token.flags.unterminated = true;
            self.record_diagnostic(
                LexErrorKind::UnterminatedTemplateLiteral,
                start,
                self.offset,
            );
        } else {
            token.flags.unterminated = unterminated;
        }
        token
    }

    fn scan_jsx_tag_token(&mut self) -> LexedToken {
        if self.offset >= self.text.len() {
            return self.token(TokenKind::EndOfFile, self.offset, self.offset);
        }

        let ch = self
            .peek_char()
            .expect("checked offset against text length");
        if is_line_terminator_char(ch) {
            return self.scan_line_terminator();
        }
        if is_js_whitespace(ch) {
            return self.scan_whitespace();
        }
        if ch == '"' || ch == '\'' {
            return self.scan_string_literal(ch);
        }
        if self.starts_with("/>") {
            let start = self.offset;
            self.offset += 2;
            self.jsx_mode = JsxLexMode::ChildText;
            return self.token(TokenKind::SlashGreaterThan, start, self.offset);
        }
        if ch == '>' {
            let start = self.offset;
            self.advance_char();
            self.jsx_mode = JsxLexMode::ChildText;
            return self.token(TokenKind::GreaterThan, start, self.offset);
        }
        if ch == '{' {
            let start = self.offset;
            self.advance_char();
            self.hidden_brace_stack.push(HiddenBraceContext {
                brace_depth: 0,
                resume: HiddenResume::Jsx(JsxLexMode::Tag),
            });
            self.jsx_mode = JsxLexMode::Disabled;
            return self.token(TokenKind::LBrace, start, self.offset);
        }
        if ch == '<' {
            let start = self.offset;
            self.advance_char();
            if self.peek_char() == Some('/') {
                self.advance_char();
                return self.token(TokenKind::LessThanSlash, start, self.offset);
            }
            return self.token(TokenKind::LessThan, start, self.offset);
        }
        if is_identifier_start_candidate(ch) || ch == '\\' {
            return self.scan_jsx_identifier();
        }
        if ch == '#' {
            if matches!(self.peek_nth_char(1), Some(next) if is_identifier_start_candidate(next) || next == '\\')
            {
                return self.scan_private_identifier();
            }
        }
        self.scan_punctuator_or_error()
    }

    fn scan_jsx_child_text(&mut self) -> LexedToken {
        if self.offset >= self.text.len() {
            return self.token(TokenKind::EndOfFile, self.offset, self.offset);
        }
        if self.starts_with("</") {
            let start = self.offset;
            self.offset += 2;
            self.jsx_mode = JsxLexMode::Tag;
            return self.token(TokenKind::LessThanSlash, start, self.offset);
        }
        if self.peek_char() == Some('<') {
            let start = self.offset;
            self.advance_char();
            self.jsx_mode = JsxLexMode::Tag;
            return self.token(TokenKind::LessThan, start, self.offset);
        }
        if self.peek_char() == Some('{') {
            let start = self.offset;
            self.advance_char();
            self.hidden_brace_stack.push(HiddenBraceContext {
                brace_depth: 0,
                resume: HiddenResume::Jsx(JsxLexMode::ChildText),
            });
            self.jsx_mode = JsxLexMode::Disabled;
            return self.token(TokenKind::LBrace, start, self.offset);
        }

        let start = self.offset;
        while let Some(ch) = self.peek_char() {
            if ch == '<' || ch == '{' {
                break;
            }
            self.advance_char();
        }
        self.token(TokenKind::JsxText, start, self.offset)
    }

    fn scan_punctuator_or_error(&mut self) -> LexedToken {
        if self.peek_char() == Some('}') {
            let start = self.offset;
            self.advance_char();
            if let Some(context) = self.hidden_brace_stack.last_mut() {
                if context.brace_depth > 0 {
                    context.brace_depth -= 1;
                } else {
                    let context = self.hidden_brace_stack.pop().expect("peeked a stack entry");
                    match context.resume {
                        HiddenResume::Template => {
                            self.pending_template_resume = true;
                        }
                        HiddenResume::Jsx(mode) => {
                            self.jsx_mode = mode;
                        }
                    }
                }
            }
            return self.token(TokenKind::RBrace, start, self.offset);
        }

        if self.peek_char() == Some('{') {
            let start = self.offset;
            self.advance_char();
            if let Some(context) = self.hidden_brace_stack.last_mut() {
                context.brace_depth += 1;
            }
            return self.token(TokenKind::LBrace, start, self.offset);
        }

        for len in [4usize, 3, 2, 1] {
            if self.offset + len > self.text.len() {
                continue;
            }
            let candidate = &self.text[self.offset..self.offset + len];
            if candidate == "?." && self.peek_nth_char(2).is_some_and(|ch| ch.is_ascii_digit()) {
                continue;
            }
            let Some(kind) = TokenKind::lookup_punctuator(candidate) else {
                continue;
            };
            if matches!(kind, TokenKind::LessThanSlash | TokenKind::SlashGreaterThan) {
                continue;
            }
            if kind == TokenKind::Backtick {
                continue;
            }
            let start = self.offset;
            self.offset += len;
            return self.token(kind, start, self.offset);
        }

        let start = self.offset;
        self.advance_char();
        self.record_diagnostic(LexErrorKind::UnexpectedCharacter, start, self.offset);
        self.token(TokenKind::Error, start, self.offset)
    }

    fn can_start_regular_expression(&self) -> bool {
        !matches!(
            self.last_significant,
            Some(
                TokenKind::Identifier
                    | TokenKind::PrivateIdentifier
                    | TokenKind::NumericLiteral
                    | TokenKind::BigIntLiteral
                    | TokenKind::StringLiteral
                    | TokenKind::RegularExpressionLiteral
                    | TokenKind::NoSubstitutionTemplate
                    | TokenKind::TemplateTail
                    | TokenKind::TrueKeyword
                    | TokenKind::FalseKeyword
                    | TokenKind::NullKeyword
                    | TokenKind::ThisKeyword
                    | TokenKind::SuperKeyword
                    | TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::PlusPlus
                    | TokenKind::MinusMinus
            )
        )
    }

    fn consume_digits<F>(&mut self, mut is_valid_digit: F) -> DigitScan
    where
        F: FnMut(char) -> bool,
    {
        let mut digits = 0usize;
        let mut valid = true;
        let mut last_was_separator = false;

        while let Some(ch) = self.peek_char() {
            if is_valid_digit(ch) {
                self.advance_char();
                digits += 1;
                last_was_separator = false;
            } else if ch == '_' {
                valid &= digits > 0 && !last_was_separator;
                last_was_separator = true;
                self.advance_char();
            } else {
                break;
            }
        }

        if last_was_separator {
            valid = false;
        }

        DigitScan { digits, valid }
    }

    fn consume_unicode_escape(&mut self, record_diagnostic: bool) -> Option<char> {
        let start = self.offset;
        if self.peek_char() != Some('\\') {
            return None;
        }
        self.advance_char();
        if self.peek_char() != Some('u') {
            if record_diagnostic {
                self.record_diagnostic(LexErrorKind::InvalidUnicodeEscape, start, self.offset);
            }
            return None;
        }
        self.advance_char();

        let value = if self.peek_char() == Some('{') {
            self.advance_char();
            let mut scalar = 0u32;
            let mut digits = 0usize;
            let mut closed = false;
            while let Some(ch) = self.peek_char() {
                if ch == '}' {
                    self.advance_char();
                    closed = true;
                    break;
                }
                let Some(digit) = ch.to_digit(16) else {
                    if record_diagnostic {
                        self.record_diagnostic(
                            LexErrorKind::InvalidUnicodeEscape,
                            start,
                            self.offset,
                        );
                    }
                    return None;
                };
                scalar = scalar.saturating_mul(16).saturating_add(digit);
                digits += 1;
                self.advance_char();
            }
            if digits == 0 || !closed {
                if record_diagnostic {
                    self.record_diagnostic(LexErrorKind::InvalidUnicodeEscape, start, self.offset);
                }
                return None;
            }
            scalar
        } else {
            let mut scalar = 0u32;
            for _ in 0..4 {
                let Some(ch) = self.peek_char() else {
                    if record_diagnostic {
                        self.record_diagnostic(
                            LexErrorKind::InvalidUnicodeEscape,
                            start,
                            self.offset,
                        );
                    }
                    return None;
                };
                let Some(digit) = ch.to_digit(16) else {
                    if record_diagnostic {
                        self.record_diagnostic(
                            LexErrorKind::InvalidUnicodeEscape,
                            start,
                            self.offset,
                        );
                    }
                    return None;
                };
                scalar = scalar * 16 + digit;
                self.advance_char();
            }
            scalar
        };

        let decoded = char::from_u32(value);
        if decoded.is_none() && record_diagnostic {
            self.record_diagnostic(LexErrorKind::InvalidUnicodeEscape, start, self.offset);
        }
        decoded
    }

    fn token(&self, kind: TokenKind, start: usize, end: usize) -> LexedToken {
        LexedToken::new(kind, span(start, end))
    }

    fn record_diagnostic(&mut self, kind: LexErrorKind, start: usize, end: usize) {
        self.diagnostics.push(LexError {
            kind,
            span: span(start, end),
        });
    }

    fn starts_with(&self, text: &str) -> bool {
        self.text[self.offset..].starts_with(text)
    }

    fn peek_char(&self) -> Option<char> {
        self.text[self.offset..].chars().next()
    }

    fn peek_nth_char(&self, index: usize) -> Option<char> {
        self.text[self.offset..].chars().nth(index)
    }

    fn advance_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.offset += ch.len_utf8();
        Some(ch)
    }
}

fn span(start: usize, end: usize) -> TextSpan {
    TextSpan::new(TextOffset::new(start), TextOffset::new(end))
        .expect("lexer spans always advance forward")
}

fn contains_line_terminator_text(text: &str) -> bool {
    text.chars().any(is_line_terminator_char)
}

fn is_line_terminator_char(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_js_whitespace(ch: char) -> bool {
    !is_line_terminator_char(ch)
        && (matches!(
            ch,
            '\u{0009}' | '\u{000B}' | '\u{000C}' | '\u{0020}' | '\u{00A0}' | '\u{FEFF}'
        ) || ch.is_whitespace())
}

fn is_identifier_start_candidate(ch: char) -> bool {
    ch == '$' || ch == '_' || is_xid_start(ch)
}

fn is_identifier_start_char(ch: char) -> bool {
    ch == '$' || ch == '_' || is_xid_start(ch)
}

fn is_identifier_part_char(ch: char) -> bool {
    ch == '$'
        || ch == '_'
        || matches!(ch, '\u{200C}' | '\u{200D}')
        || ch.is_ascii_digit()
        || is_xid_continue(ch)
}

fn is_decimal_digit(ch: char) -> bool {
    ch.is_ascii_digit()
}

fn is_hex_digit(ch: char) -> bool {
    ch.is_ascii_hexdigit()
}

#[cfg(test)]
mod tests {
    use super::{JsxLexMode, LexErrorKind, Lexer, TokenKind, lex_source};
    use crate::frontend::{FileId, ParseGoal, ParseOptions, SourceText};

    fn kinds(source: &str) -> Vec<TokenKind> {
        let source = SourceText::new(FileId::new(1), source);
        lex_source(&source, ParseOptions::default())
            .unwrap()
            .tokens
            .into_iter()
            .map(|token| token.kind)
            .collect()
    }

    #[test]
    fn lexes_trivia_keywords_and_line_terminator_flags() {
        let source = SourceText::new(FileId::new(1), "let value\n  = 1");
        let lexed = lex_source(&source, ParseOptions::default()).unwrap();
        assert_eq!(
            lexed
                .tokens
                .iter()
                .map(|token| token.kind)
                .collect::<Vec<_>>(),
            vec![
                TokenKind::LetKeyword,
                TokenKind::WhiteSpace,
                TokenKind::Identifier,
                TokenKind::LineTerminator,
                TokenKind::WhiteSpace,
                TokenKind::Equals,
                TokenKind::WhiteSpace,
                TokenKind::NumericLiteral,
                TokenKind::EndOfFile,
            ]
        );
        assert!(lexed.tokens[5].flags.preceded_by_line_terminator);
    }

    #[test]
    fn lexes_regex_and_division_by_context() {
        let source = SourceText::new(FileId::new(1), "return /foo/g; a / b;");
        let kinds = lex_source(&source, ParseOptions::default())
            .unwrap()
            .tokens
            .into_iter()
            .map(|token| token.kind)
            .collect::<Vec<_>>();
        assert!(kinds.contains(&TokenKind::RegularExpressionLiteral));
        assert!(kinds.contains(&TokenKind::Slash));
    }

    #[test]
    fn lexes_template_continuations_across_hidden_braces() {
        let source = SourceText::new(FileId::new(1), "`a${foo({bar: 1})}b${baz}`");
        assert_eq!(
            kinds(source.text()),
            vec![
                TokenKind::TemplateHead,
                TokenKind::Identifier,
                TokenKind::LParen,
                TokenKind::LBrace,
                TokenKind::Identifier,
                TokenKind::Colon,
                TokenKind::WhiteSpace,
                TokenKind::NumericLiteral,
                TokenKind::RBrace,
                TokenKind::RParen,
                TokenKind::RBrace,
                TokenKind::TemplateMiddle,
                TokenKind::Identifier,
                TokenKind::RBrace,
                TokenKind::TemplateTail,
                TokenKind::EndOfFile,
            ]
        );
    }

    #[test]
    fn lexes_unicode_identifiers_and_private_names() {
        let source = SourceText::new(FileId::new(1), "caf\u{00E9} #\u{540D}");
        let lexed = lex_source(&source, ParseOptions::default()).unwrap();
        assert_eq!(lexed.tokens[0].kind, TokenKind::Identifier);
        assert_eq!(lexed.tokens[2].kind, TokenKind::PrivateIdentifier);
    }

    #[test]
    fn jsx_mode_switches_between_tags_text_and_embedded_expression() {
        let source = SourceText::new(FileId::new(1), "<div>{value}</div>");
        let mut lexer = Lexer::new(
            &source,
            ParseOptions::typescript(ParseGoal::Script, super::super::syntax::JsxMode::Enabled),
        )
        .unwrap();
        lexer.enter_jsx_tag_mode().unwrap();

        let mut kinds = Vec::new();
        loop {
            let token = lexer.next_token();
            kinds.push(token.kind);
            if token.kind == TokenKind::EndOfFile {
                break;
            }
        }

        assert_eq!(
            kinds,
            vec![
                TokenKind::LessThan,
                TokenKind::Identifier,
                TokenKind::GreaterThan,
                TokenKind::LBrace,
                TokenKind::Identifier,
                TokenKind::RBrace,
                TokenKind::LessThanSlash,
                TokenKind::Identifier,
                TokenKind::GreaterThan,
                TokenKind::EndOfFile,
            ]
        );
        assert_eq!(lexer.jsx_mode(), JsxLexMode::ChildText);
    }

    #[test]
    fn emits_feature_gate_diagnostics() {
        let source = SourceText::new(FileId::new(1), "@dec accessor using");
        let options = ParseOptions::default();
        let lexed = lex_source(&source, options).unwrap();
        assert!(
            lexed
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.kind == LexErrorKind::DecoratorsDisabled)
        );
        assert!(lexed.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == LexErrorKind::Stage3SyntaxRequired("accessor")
        }));
    }

    #[test]
    fn token_cursor_skips_trivia() {
        let source = SourceText::new(FileId::new(1), "let value = 1");
        let lexed = lex_source(&source, ParseOptions::default()).unwrap();
        let mut cursor = lexed.cursor();
        assert_eq!(cursor.current_kind(), Some(TokenKind::LetKeyword));
        cursor.advance();
        assert_eq!(cursor.current_kind(), Some(TokenKind::Identifier));
        cursor.advance();
        assert_eq!(cursor.current_kind(), Some(TokenKind::Equals));
    }
}
