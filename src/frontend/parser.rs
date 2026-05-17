use std::sync::Arc;

use super::lexer::{LexError, Lexer};
use super::source::{SourceText, TextOffset, TextSpan};
use super::syntax::{
    FutureSyntaxPolicy, KeywordClass, LexedToken, ParseGoal, ParseOptions, ParseOptionsError,
    TokenKind, TokenSet,
};
use super::tree::{GreenElement, GreenNode, GreenToken, ParseEvent, SyntaxNodeKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseDiagnostic {
    pub span: TextSpan,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct ParsedSource {
    pub root: Arc<GreenNode>,
    pub lex_diagnostics: Vec<LexError>,
    pub parse_diagnostics: Vec<ParseDiagnostic>,
    pub events: Vec<ParseEvent>,
}

impl ParsedSource {
    pub fn has_errors(&self) -> bool {
        !self.lex_diagnostics.is_empty() || !self.parse_diagnostics.is_empty()
    }

    pub fn debug_dump(&self, source: &SourceText) -> String {
        self.root.debug_dump(source)
    }
}

pub fn parse_source(
    source: &SourceText,
    options: ParseOptions,
) -> Result<ParsedSource, ParseOptionsError> {
    let mut parser = Parser::new(source, options)?;
    let root = parser.parse_root();
    let events = root.event_stream();
    Ok(ParsedSource {
        root: Arc::new(root),
        lex_diagnostics: parser.lexer.diagnostics().to_vec(),
        parse_diagnostics: parser.diagnostics,
        events,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Associativity {
    Left,
    Right,
}

struct Parser<'a> {
    source: &'a SourceText,
    lexer: Lexer<'a>,
    tokens: Vec<LexedToken>,
    options: ParseOptions,
    raw_index: usize,
    jsx_depth: usize,
    ambient_context_depth: usize,
    diagnostics: Vec<ParseDiagnostic>,
}

#[derive(Clone, Debug)]
struct NodeBuilder {
    kind: SyntaxNodeKind,
    fallback: TextOffset,
    children: Vec<GreenElement>,
}

impl NodeBuilder {
    fn new(kind: SyntaxNodeKind, fallback: TextOffset) -> Self {
        Self {
            kind,
            fallback,
            children: Vec::new(),
        }
    }

    fn push_element(&mut self, element: GreenElement) {
        self.children.push(element);
    }

    fn push_elements<I>(&mut self, elements: I)
    where
        I: IntoIterator<Item = GreenElement>,
    {
        self.children.extend(elements);
    }

    fn push_token(&mut self, token: GreenToken) {
        self.push_element(GreenElement::Token(token));
    }

    fn push_node(&mut self, node: GreenNode) {
        self.push_element(GreenElement::Node(Arc::new(node)));
    }

    fn set_kind(&mut self, kind: SyntaxNodeKind) {
        self.kind = kind;
    }

    fn finish(self) -> GreenNode {
        GreenNode::new(self.kind, self.children, self.fallback)
    }
}

struct JsxOpeningTag {
    node: GreenNode,
    name: String,
    self_closing: bool,
}

impl<'a> Parser<'a> {
    fn new(source: &'a SourceText, options: ParseOptions) -> Result<Self, ParseOptionsError> {
        let options = options.validate()?;
        Ok(Self {
            source,
            lexer: Lexer::new(source, options)?,
            tokens: Vec::new(),
            options,
            raw_index: 0,
            jsx_depth: 0,
            ambient_context_depth: 0,
            diagnostics: Vec::new(),
        })
    }

    fn parse_root(&mut self) -> GreenNode {
        let root_kind = match self.options.goal {
            ParseGoal::Script => SyntaxNodeKind::Script,
            ParseGoal::Module => SyntaxNodeKind::Module,
            ParseGoal::FunctionConstructor => SyntaxNodeKind::FunctionConstructorBody,
        };
        let mut builder = NodeBuilder::new(root_kind, self.current_offset());
        while !self.at(TokenKind::EndOfFile) {
            builder.push_node(self.parse_module_item_or_statement());
        }
        builder.push_elements(self.consume_remaining_raw_tokens());
        builder.finish()
    }

    fn parse_module_item_or_statement(&mut self) -> GreenNode {
        if self.at(TokenKind::At) {
            return self.parse_decorated_module_item_or_statement();
        }
        self.parse_module_item_or_statement_core()
    }

    fn parse_decorated_module_item_or_statement(&mut self) -> GreenNode {
        let fallback = self.current_offset();
        let decorators = self.collect_leading_decorator_elements();
        self.parse_module_item_or_statement_core()
            .with_leading(decorators, fallback)
    }

    fn parse_module_item_or_statement_core(&mut self) -> GreenNode {
        if self.options.supports_type_syntax() && self.at(TokenKind::DeclareKeyword) {
            return self.parse_declare_declaration();
        }
        if self.is_await_using_declaration_start() {
            return self.parse_using_declaration();
        }
        if self.is_async_function_declaration() {
            return self.parse_function_like(
                true,
                SyntaxNodeKind::FunctionDeclaration,
                false,
                self.in_ambient_context(),
            );
        }
        if self.options.supports_type_syntax() && self.is_abstract_class_declaration() {
            let fallback = self.current_offset();
            return self.parse_class_declaration_with_modifiers(false, Vec::new(), fallback);
        }

        match self.current_kind() {
            TokenKind::ClassKeyword => {
                self.parse_class_like(SyntaxNodeKind::ClassDeclaration, false)
            }
            TokenKind::FunctionKeyword => self.parse_function_like(
                false,
                SyntaxNodeKind::FunctionDeclaration,
                false,
                self.in_ambient_context(),
            ),
            TokenKind::ConstKeyword
                if self.options.supports_type_syntax() && self.is_const_enum_declaration() =>
            {
                let fallback = self.current_offset();
                self.parse_const_enum_declaration(Vec::new(), fallback)
            }
            TokenKind::ConstKeyword | TokenKind::LetKeyword | TokenKind::VarKeyword => {
                self.parse_variable_statement()
            }
            TokenKind::UsingKeyword if self.is_using_declaration_start() => {
                self.parse_using_declaration()
            }
            TokenKind::ReturnKeyword => self.parse_return_statement(),
            TokenKind::IfKeyword => self.parse_if_statement(),
            TokenKind::WhileKeyword => self.parse_while_statement(),
            TokenKind::DoKeyword => self.parse_do_while_statement(),
            TokenKind::ForKeyword => self.parse_for_statement(),
            TokenKind::SwitchKeyword => self.parse_switch_statement(),
            TokenKind::BreakKeyword => self.parse_break_statement(),
            TokenKind::ContinueKeyword => self.parse_continue_statement(),
            TokenKind::ThrowKeyword => self.parse_throw_statement(),
            TokenKind::TryKeyword => self.parse_try_statement(),
            TokenKind::DebuggerKeyword => self.parse_debugger_statement(),
            TokenKind::WithKeyword => self.parse_with_statement(),
            TokenKind::LBrace => self.parse_block_statement(),
            TokenKind::Semicolon => self.parse_empty_statement(),
            TokenKind::ImportKeyword if self.is_import_declaration_start() => {
                self.parse_import_declaration()
            }
            TokenKind::ImportKeyword => self.parse_expression_statement_or_error(),
            TokenKind::ExportKeyword => self.parse_export_declaration(),
            TokenKind::EnumKeyword if self.options.supports_type_syntax() => {
                self.parse_enum_declaration()
            }
            TokenKind::InterfaceKeyword if self.options.supports_type_syntax() => {
                self.parse_interface_declaration()
            }
            TokenKind::NamespaceKeyword | TokenKind::ModuleKeyword
                if self.options.supports_type_syntax() =>
            {
                self.parse_namespace_declaration()
            }
            TokenKind::TypeKeyword if self.options.supports_type_syntax() => {
                self.parse_type_alias_declaration()
            }
            TokenKind::Identifier if self.is_labeled_statement_start() => {
                self.parse_labeled_statement()
            }
            _ => self.parse_expression_statement_or_error(),
        }
    }

    fn collect_leading_decorator_elements(&mut self) -> Vec<GreenElement> {
        let mut decorators = Vec::new();
        while self.at(TokenKind::At) {
            decorators.push(GreenElement::Node(Arc::new(self.parse_decorator())));
        }
        decorators
    }

    fn parse_decorator(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::Decorator, self.current_offset());
        self.expect_into(&mut builder, TokenKind::At, "expected `@`");
        let current_kind = self.current_kind();
        if self.can_start_expression(current_kind) {
            builder.push_node(self.parse_left_hand_side_expression());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::Identifier,
                "expected decorator expression",
            );
        }
        builder.finish()
    }

    fn parse_empty_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::EmptyStatement, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.finish()
    }

    fn parse_block_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::BlockStatement, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start block",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_module_item_or_statement());
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close block",
        );
        builder.finish()
    }

    fn parse_if_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::IfStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::IfKeyword, "expected `if`");
        self.expect_into(&mut builder, TokenKind::LParen, "expected `(` after `if`");
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after if condition",
        );
        builder.push_node(self.parse_module_item_or_statement());
        if self.at(TokenKind::ElseKeyword) {
            let mut else_builder =
                NodeBuilder::new(SyntaxNodeKind::ElseClause, self.current_offset());
            else_builder.push_elements(self.bump_significant());
            else_builder.push_node(self.parse_module_item_or_statement());
            builder.push_node(else_builder.finish());
        }
        builder.finish()
    }

    fn parse_while_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::WhileStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::WhileKeyword, "expected `while`");
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` after `while`",
        );
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after while condition",
        );
        builder.push_node(self.parse_module_item_or_statement());
        builder.finish()
    }

    fn parse_do_while_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::DoWhileStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::DoKeyword, "expected `do`");
        builder.push_node(self.parse_module_item_or_statement());
        self.expect_into(
            &mut builder,
            TokenKind::WhileKeyword,
            "expected `while` after do-while body",
        );
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` after `while` in do-while statement",
        );
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after do-while condition",
        );
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_for_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ForStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::ForKeyword, "expected `for`");
        let saw_await = if self.at(TokenKind::AwaitKeyword)
            && self
                .current_token()
                .is_some_and(|token| !token.flags.preceded_by_line_terminator)
        {
            builder.push_elements(self.bump_significant());
            true
        } else {
            false
        };
        self.expect_into(&mut builder, TokenKind::LParen, "expected `(` after `for`");

        if self.at(TokenKind::Semicolon) {
            if saw_await {
                self.report_current("`for await` requires an `of` loop header");
            }
            builder.push_elements(self.bump_significant());
            if !self.at(TokenKind::Semicolon) {
                builder.push_node(self.parse_expression());
            }
            self.expect_into(
                &mut builder,
                TokenKind::Semicolon,
                "expected `;` after for condition",
            );
            if !self.at(TokenKind::RParen) {
                builder.push_node(self.parse_expression());
            }
        } else if matches!(
            self.current_kind(),
            TokenKind::ConstKeyword | TokenKind::LetKeyword | TokenKind::VarKeyword
        ) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_variable_declaration_list(false));
            match self.current_kind() {
                TokenKind::InKeyword => {
                    if saw_await {
                        self.report_current("`for await` requires `of`, not `in`");
                    }
                    builder.kind = SyntaxNodeKind::ForInStatement;
                    builder.push_elements(self.bump_significant());
                    builder.push_node(self.parse_expression());
                    self.expect_into(
                        &mut builder,
                        TokenKind::RParen,
                        "expected `)` after for-in header",
                    );
                    builder.push_node(self.parse_module_item_or_statement());
                    return builder.finish();
                }
                TokenKind::OfKeyword => {
                    builder.kind = SyntaxNodeKind::ForOfStatement;
                    builder.push_elements(self.bump_significant());
                    builder.push_node(self.parse_expression());
                    self.expect_into(
                        &mut builder,
                        TokenKind::RParen,
                        "expected `)` after for-of header",
                    );
                    builder.push_node(self.parse_module_item_or_statement());
                    return builder.finish();
                }
                _ => {
                    if saw_await {
                        self.report_current("`for await` requires an `of` loop header");
                    }
                    self.expect_into(
                        &mut builder,
                        TokenKind::Semicolon,
                        "expected `;` after for initializer",
                    );
                    if !self.at(TokenKind::Semicolon) {
                        builder.push_node(self.parse_expression());
                    }
                    self.expect_into(
                        &mut builder,
                        TokenKind::Semicolon,
                        "expected `;` after for condition",
                    );
                    if !self.at(TokenKind::RParen) {
                        builder.push_node(self.parse_expression());
                    }
                }
            }
        } else {
            builder.push_node(self.parse_expression_with_in(false));
            match self.current_kind() {
                TokenKind::InKeyword => {
                    if saw_await {
                        self.report_current("`for await` requires `of`, not `in`");
                    }
                    builder.kind = SyntaxNodeKind::ForInStatement;
                    builder.push_elements(self.bump_significant());
                    builder.push_node(self.parse_expression());
                    self.expect_into(
                        &mut builder,
                        TokenKind::RParen,
                        "expected `)` after for-in header",
                    );
                    builder.push_node(self.parse_module_item_or_statement());
                    return builder.finish();
                }
                TokenKind::OfKeyword => {
                    builder.kind = SyntaxNodeKind::ForOfStatement;
                    builder.push_elements(self.bump_significant());
                    builder.push_node(self.parse_expression());
                    self.expect_into(
                        &mut builder,
                        TokenKind::RParen,
                        "expected `)` after for-of header",
                    );
                    builder.push_node(self.parse_module_item_or_statement());
                    return builder.finish();
                }
                _ => {
                    if saw_await {
                        self.report_current("`for await` requires an `of` loop header");
                    }
                    self.expect_into(
                        &mut builder,
                        TokenKind::Semicolon,
                        "expected `;` after for initializer",
                    );
                    if !self.at(TokenKind::Semicolon) {
                        builder.push_node(self.parse_expression());
                    }
                    self.expect_into(
                        &mut builder,
                        TokenKind::Semicolon,
                        "expected `;` after for condition",
                    );
                    if !self.at(TokenKind::RParen) {
                        builder.push_node(self.parse_expression());
                    }
                }
            }
        }

        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after for header",
        );
        builder.push_node(self.parse_module_item_or_statement());
        builder.finish()
    }

    fn parse_switch_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::SwitchStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::SwitchKeyword, "expected `switch`");
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` after `switch`",
        );
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after switch discriminant",
        );
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start switch body",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            match self.current_kind() {
                TokenKind::CaseKeyword => builder.push_node(self.parse_case_clause()),
                TokenKind::DefaultKeyword => builder.push_node(self.parse_default_clause()),
                _ => {
                    self.report_current("expected `case` or `default` in switch body");
                    builder.push_node(self.parse_switch_clause_error());
                }
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close switch body",
        );
        builder.finish()
    }

    fn parse_case_clause(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::CaseClause, self.current_offset());
        self.expect_into(&mut builder, TokenKind::CaseKeyword, "expected `case`");
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::Colon,
            "expected `:` after case expression",
        );
        while !self.at_any(&[
            TokenKind::CaseKeyword,
            TokenKind::DefaultKeyword,
            TokenKind::RBrace,
            TokenKind::EndOfFile,
        ]) {
            builder.push_node(self.parse_module_item_or_statement());
        }
        builder.finish()
    }

    fn parse_default_clause(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::DefaultClause, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::DefaultKeyword,
            "expected `default`",
        );
        self.expect_into(
            &mut builder,
            TokenKind::Colon,
            "expected `:` after `default`",
        );
        while !self.at_any(&[
            TokenKind::CaseKeyword,
            TokenKind::DefaultKeyword,
            TokenKind::RBrace,
            TokenKind::EndOfFile,
        ]) {
            builder.push_node(self.parse_module_item_or_statement());
        }
        builder.finish()
    }

    fn parse_switch_clause_error(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::Error, self.current_offset());
        builder.push_elements(self.collect_leading_trivia());
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut brace_depth = 0usize;
        while let Some(token) = self.current_raw_token() {
            if token.kind == TokenKind::EndOfFile {
                break;
            }
            if paren_depth == 0
                && bracket_depth == 0
                && brace_depth == 0
                && matches!(
                    token.kind,
                    TokenKind::CaseKeyword | TokenKind::DefaultKeyword | TokenKind::RBrace
                )
            {
                break;
            }
            match token.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
            builder.push_element(self.bump_raw());
        }
        builder.finish()
    }

    fn parse_break_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::BreakStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::BreakKeyword, "expected `break`");
        if self.can_continue_statement_with_identifier() && self.at(TokenKind::Identifier) {
            builder.push_node(self.parse_binding_identifier());
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_continue_statement(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ContinueStatement, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::ContinueKeyword,
            "expected `continue`",
        );
        if self.can_continue_statement_with_identifier() && self.at(TokenKind::Identifier) {
            builder.push_node(self.parse_binding_identifier());
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_throw_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ThrowStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::ThrowKeyword, "expected `throw`");
        let should_parse_expression = !matches!(
            self.current_kind(),
            TokenKind::Semicolon | TokenKind::RBrace | TokenKind::EndOfFile
        ) && self
            .current_token()
            .is_none_or(|token| !token.flags.preceded_by_line_terminator);
        if should_parse_expression {
            builder.push_node(self.parse_expression());
        } else {
            self.report_current("expected expression after `throw`");
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_try_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TryStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::TryKeyword, "expected `try`");
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_block_statement());
        } else {
            self.push_missing_token(&mut builder, TokenKind::LBrace, "expected try block");
        }
        let mut saw_handler = false;
        if self.at(TokenKind::CatchKeyword) {
            saw_handler = true;
            builder.push_node(self.parse_catch_clause());
        }
        if self.at(TokenKind::FinallyKeyword) {
            saw_handler = true;
            builder.push_node(self.parse_finally_clause());
        }
        if !saw_handler {
            self.push_missing_token(
                &mut builder,
                TokenKind::CatchKeyword,
                "expected `catch` or `finally` after try block",
            );
        }
        builder.finish()
    }

    fn parse_catch_clause(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::CatchClause, self.current_offset());
        self.expect_into(&mut builder, TokenKind::CatchKeyword, "expected `catch`");
        if self.at(TokenKind::LParen) {
            builder.push_elements(self.bump_significant());
            if !self.at(TokenKind::RParen) {
                builder.push_node(self.parse_binding_target(true));
                if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
                    builder.push_node(
                        self.parse_type_annotation(TokenSet::singleton(TokenKind::RParen)),
                    );
                }
            }
            self.expect_into(
                &mut builder,
                TokenKind::RParen,
                "expected `)` after catch binding",
            );
        }
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_block_statement());
        } else {
            self.push_missing_token(&mut builder, TokenKind::LBrace, "expected catch block");
        }
        builder.finish()
    }

    fn parse_finally_clause(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::FinallyClause, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::FinallyKeyword,
            "expected `finally`",
        );
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_block_statement());
        } else {
            self.push_missing_token(&mut builder, TokenKind::LBrace, "expected finally block");
        }
        builder.finish()
    }

    fn parse_debugger_statement(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::DebuggerStatement, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::DebuggerKeyword,
            "expected `debugger`",
        );
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_labeled_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::LabeledStatement, self.current_offset());
        builder.push_node(self.parse_binding_identifier());
        self.expect_into(&mut builder, TokenKind::Colon, "expected `:` after label");
        builder.push_node(self.parse_module_item_or_statement());
        builder.finish()
    }

    fn parse_with_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::WithStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::WithKeyword, "expected `with`");
        self.expect_into(&mut builder, TokenKind::LParen, "expected `(` after `with`");
        builder.push_node(self.parse_expression());
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after with object",
        );
        builder.push_node(self.parse_module_item_or_statement());
        builder.finish()
    }

    fn parse_variable_statement(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::VariableStatement, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.push_node(self.parse_variable_declaration_list(true));
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_using_declaration(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::UsingDeclaration, self.current_offset());
        if self.at(TokenKind::AwaitKeyword) {
            builder.push_elements(self.bump_significant());
        }
        self.expect_into(&mut builder, TokenKind::UsingKeyword, "expected `using`");
        builder.push_node(self.parse_variable_declaration_list(true));
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_variable_declaration_list(&mut self, allow_in: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::VariableDeclarationList,
            self.current_offset(),
        );
        loop {
            builder.push_node(self.parse_variable_declaration(allow_in));
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        builder.finish()
    }

    fn parse_variable_declaration(&mut self, allow_in: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::VariableDeclaration, self.current_offset());
        builder.push_node(self.parse_binding_target(allow_in));
        if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_annotation(TokenSet::from_slice(&[
                TokenKind::Equals,
                TokenKind::Comma,
                TokenKind::Semicolon,
                TokenKind::EndOfFile,
                TokenKind::RBrace,
            ])));
        }
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
        }
        builder.finish()
    }

    fn parse_binding_target(&mut self, allow_in: bool) -> GreenNode {
        match self.current_kind() {
            TokenKind::LBracket => self.parse_array_binding_pattern(allow_in),
            TokenKind::LBrace => self.parse_object_binding_pattern(allow_in),
            _ => self.parse_binding_identifier(),
        }
    }

    fn parse_array_binding_pattern(&mut self, allow_in: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ArrayBindingPattern, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBracket, "expected `[`");
        while !self.at_any(&[TokenKind::RBracket, TokenKind::EndOfFile]) {
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            if self.at(TokenKind::DotDotDot) {
                builder.push_node(self.parse_rest_binding_element(allow_in));
            } else {
                builder.push_node(self.parse_binding_element(allow_in));
            }
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(&mut builder, TokenKind::RBracket, "expected `]`");
        builder.finish()
    }

    fn parse_object_binding_pattern(&mut self, allow_in: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ObjectBindingPattern, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBrace, "expected `{`");
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            if self.at(TokenKind::DotDotDot) {
                builder.push_node(self.parse_rest_binding_element(allow_in));
            } else {
                builder.push_node(self.parse_object_binding_property(allow_in));
            }
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(&mut builder, TokenKind::RBrace, "expected `}`");
        builder.finish()
    }

    fn parse_binding_element(&mut self, allow_in: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::BindingElement, self.current_offset());
        builder.push_node(self.parse_binding_target(allow_in));
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
        }
        builder.finish()
    }

    fn parse_object_binding_property(&mut self, allow_in: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::BindingProperty, self.current_offset());
        self.parse_member_name_into(&mut builder, "expected binding property name");
        if self.at(TokenKind::Colon) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_binding_element(allow_in));
        } else if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
        }
        builder.finish()
    }

    fn parse_rest_binding_element(&mut self, allow_in: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::RestBindingElement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::DotDotDot, "expected `...`");
        builder.push_node(self.parse_binding_target(allow_in));
        builder.finish()
    }

    fn parse_binding_identifier(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::BindingIdentifier, self.current_offset());
        let current_kind = self.current_kind();
        if self.is_identifier_name(current_kind) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::Identifier,
                "expected binding identifier",
            );
        }
        builder.finish()
    }

    fn parse_function_like(
        &mut self,
        async_prefix: bool,
        kind: SyntaxNodeKind,
        allow_missing_name: bool,
        allow_declaration_signature: bool,
    ) -> GreenNode {
        let mut builder = NodeBuilder::new(kind, self.current_offset());
        if async_prefix {
            self.expect_into(
                &mut builder,
                TokenKind::AsyncKeyword,
                "expected `async` before function",
            );
        }
        self.expect_into(
            &mut builder,
            TokenKind::FunctionKeyword,
            "expected `function`",
        );
        if self.at(TokenKind::Star) {
            builder.push_elements(self.bump_significant());
        }
        let current_kind = self.current_kind();
        if self.is_identifier_name(current_kind) {
            builder.push_node(self.parse_binding_identifier());
        } else if !allow_missing_name {
            self.push_missing_token(
                &mut builder,
                TokenKind::Identifier,
                "expected function name",
            );
        }
        if self.at(TokenKind::LessThan) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_parameter_list());
        }
        builder.push_node(self.parse_parameter_list());
        if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
            let stop_tokens = if allow_declaration_signature {
                TokenSet::from_slice(&[
                    TokenKind::LBrace,
                    TokenKind::Semicolon,
                    TokenKind::RBrace,
                    TokenKind::EndOfFile,
                ])
            } else {
                TokenSet::singleton(TokenKind::LBrace)
            };
            builder.push_node(self.parse_type_annotation(stop_tokens));
        }
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_block_statement());
        } else if allow_declaration_signature {
            self.consume_statement_terminator(&mut builder);
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::LBrace,
                "expected function body block",
            );
        }
        builder.finish()
    }

    fn parse_class_declaration_with_modifiers(
        &mut self,
        allow_missing_name: bool,
        mut leading: Vec<GreenElement>,
        fallback: TextOffset,
    ) -> GreenNode {
        while self.at(TokenKind::AbstractKeyword) {
            leading.extend(self.bump_significant());
        }
        self.parse_class_like(SyntaxNodeKind::ClassDeclaration, allow_missing_name)
            .with_leading(leading, fallback)
    }

    fn parse_const_enum_declaration(
        &mut self,
        mut leading: Vec<GreenElement>,
        fallback: TextOffset,
    ) -> GreenNode {
        leading.extend(self.bump_significant());
        self.parse_enum_declaration()
            .with_leading(leading, fallback)
    }

    fn parse_declare_declaration(&mut self) -> GreenNode {
        let fallback = self.current_offset();
        let leading = self.bump_significant();
        let node = if self.is_async_function_declaration() {
            self.parse_function_like(true, SyntaxNodeKind::FunctionDeclaration, false, true)
        } else if self.is_abstract_class_declaration() {
            return self.parse_class_declaration_with_modifiers(false, leading, fallback);
        } else {
            match self.current_kind() {
                TokenKind::ClassKeyword => {
                    self.parse_class_like(SyntaxNodeKind::ClassDeclaration, false)
                }
                TokenKind::FunctionKeyword => self.parse_function_like(
                    false,
                    SyntaxNodeKind::FunctionDeclaration,
                    false,
                    true,
                ),
                TokenKind::ConstKeyword if self.is_const_enum_declaration() => {
                    return self.parse_const_enum_declaration(leading, fallback);
                }
                TokenKind::ConstKeyword | TokenKind::LetKeyword | TokenKind::VarKeyword => {
                    self.parse_variable_statement()
                }
                TokenKind::EnumKeyword => self.parse_enum_declaration(),
                TokenKind::InterfaceKeyword => self.parse_interface_declaration(),
                TokenKind::NamespaceKeyword | TokenKind::ModuleKeyword => {
                    self.parse_namespace_declaration_with_ambient(true)
                }
                TokenKind::GlobalKeyword => self.parse_global_augmentation(true),
                TokenKind::TypeKeyword => self.parse_type_alias_declaration(),
                _ => {
                    self.report_current("unsupported `declare` form in current parser slice");
                    self.parse_error_statement()
                }
            }
        };
        node.with_leading(leading, fallback)
    }

    fn parse_global_augmentation(&mut self, ambient: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::NamespaceDeclaration, self.current_offset());
        builder.push_node(self.parse_binding_identifier());
        builder.push_node(self.parse_namespace_body(ambient));
        builder.finish()
    }

    fn parse_class_like(&mut self, kind: SyntaxNodeKind, allow_missing_name: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(kind, self.current_offset());
        self.expect_into(&mut builder, TokenKind::ClassKeyword, "expected `class`");
        let current_kind = self.current_kind();
        if self.is_identifier_name(current_kind) {
            builder.push_node(self.parse_binding_identifier());
        } else if !allow_missing_name {
            self.push_missing_token(&mut builder, TokenKind::Identifier, "expected class name");
        }
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_parameter_list());
        }
        if self.at(TokenKind::ExtendsKeyword) {
            builder.push_node(
                self.parse_heritage_clause(&[TokenKind::ImplementsKeyword, TokenKind::LBrace]),
            );
        }
        if self.at(TokenKind::ImplementsKeyword) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_heritage_clause(&[TokenKind::LBrace]));
        }
        builder.push_node(self.parse_class_body());
        builder.finish()
    }

    fn parse_class_body(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ClassBody, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start class body",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_class_member());
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close class body",
        );
        builder.finish()
    }

    fn parse_class_member(&mut self) -> GreenNode {
        if self.at(TokenKind::At) {
            let fallback = self.current_offset();
            let decorators = self.collect_leading_decorator_elements();
            return self
                .parse_class_member_core()
                .with_leading(decorators, fallback);
        }
        self.parse_class_member_core()
    }

    fn parse_class_member_core(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ClassMember, self.current_offset());
        if self.at(TokenKind::Semicolon) {
            builder.push_elements(self.bump_significant());
            return builder.finish();
        }

        if self.at(TokenKind::StaticKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::LBrace)
        {
            builder.set_kind(SyntaxNodeKind::ClassStaticBlock);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_block_statement());
            return builder.finish();
        }

        while {
            let current_kind = self.current_kind();
            self.is_class_member_modifier(current_kind)
        } {
            builder.push_elements(self.bump_significant());
        }

        if self.at(TokenKind::Semicolon) {
            builder.push_elements(self.bump_significant());
            return builder.finish();
        }

        if self.is_accessor_member_start() {
            builder.set_kind(SyntaxNodeKind::AccessorDeclaration);
            builder.push_elements(self.bump_significant());
            self.parse_member_name_into(&mut builder, "expected accessor name");
        } else {
            if self.is_async_method_start() {
                builder.push_elements(self.bump_significant());
            }
            if self.at(TokenKind::Star) {
                builder.set_kind(SyntaxNodeKind::MethodDeclaration);
                builder.push_elements(self.bump_significant());
            }
            if self.at(TokenKind::ConstructorKeyword)
                && self.nth_significant_kind(1) == Some(TokenKind::LParen)
            {
                builder.set_kind(SyntaxNodeKind::ConstructorDeclaration);
                builder.push_elements(self.bump_significant());
            } else {
                self.parse_member_name_into(&mut builder, "expected class member name");
            }
        }

        if self.at_any(&[TokenKind::Question, TokenKind::Bang]) {
            builder.push_elements(self.bump_significant());
        }

        if self.at(TokenKind::LessThan) {
            builder.set_kind(SyntaxNodeKind::MethodDeclaration);
            builder.push_node(self.parse_type_parameter_list());
        }

        if self.at(TokenKind::LParen) {
            if builder.kind == SyntaxNodeKind::ClassMember {
                builder.set_kind(SyntaxNodeKind::MethodDeclaration);
            }
            builder.push_node(self.parse_parameter_list());
            if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
                builder.push_node(self.parse_type_annotation(TokenSet::from_slice(&[
                    TokenKind::LBrace,
                    TokenKind::Semicolon,
                    TokenKind::RBrace,
                ])));
            }
            if self.at(TokenKind::LBrace) {
                builder.push_node(self.parse_block_statement());
            } else {
                self.consume_class_member_terminator(&mut builder);
            }
            return builder.finish();
        }

        builder.set_kind(SyntaxNodeKind::PropertyDeclaration);
        if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_annotation(TokenSet::from_slice(&[
                TokenKind::Equals,
                TokenKind::Semicolon,
                TokenKind::RBrace,
            ])));
        }
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression());
        }
        self.consume_class_member_terminator(&mut builder);
        builder.finish()
    }

    fn parse_heritage_clause(&mut self, stop_tokens: &[TokenKind]) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::HeritageClause, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.push_node(self.parse_type_annotation(TokenSet::from_slice(stop_tokens)));
        builder.finish()
    }

    fn parse_parameter_list(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ParameterList, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` to start parameter list",
        );
        while !self.at_any(&[TokenKind::RParen, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_parameter());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` to finish parameter list",
        );
        builder.finish()
    }

    fn parse_parameter(&mut self) -> GreenNode {
        if self.at(TokenKind::At) {
            let fallback = self.current_offset();
            let decorators = self.collect_leading_decorator_elements();
            return self
                .parse_parameter_core()
                .with_leading(decorators, fallback);
        }
        self.parse_parameter_core()
    }

    fn parse_parameter_core(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::Parameter, self.current_offset());
        if self.at(TokenKind::DotDotDot) {
            builder.push_elements(self.bump_significant());
        }
        builder.push_node(self.parse_binding_target(true));
        if self.at(TokenKind::Question) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_annotation(TokenSet::from_slice(&[
                TokenKind::Comma,
                TokenKind::RParen,
                TokenKind::Equals,
            ])));
        }
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression());
        }
        builder.finish()
    }

    fn parse_return_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ReturnStatement, self.current_offset());
        self.expect_into(&mut builder, TokenKind::ReturnKeyword, "expected `return`");
        let should_parse_expression = !matches!(
            self.current_kind(),
            TokenKind::Semicolon | TokenKind::RBrace | TokenKind::EndOfFile
        ) && self
            .current_token()
            .is_none_or(|token| !token.flags.preceded_by_line_terminator);
        if should_parse_expression {
            builder.push_node(self.parse_expression());
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_import_declaration(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ImportDeclaration, self.current_offset());
        if self.options.goal != ParseGoal::Module {
            self.report_current("`import` declarations require the Module parse goal");
        }
        self.expect_into(&mut builder, TokenKind::ImportKeyword, "expected `import`");
        if self.options.supports_type_syntax() && self.is_type_only_import_prefix() {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::StringLiteral) {
            builder.push_elements(self.bump_significant());
            self.parse_import_attributes_if_present(&mut builder);
            self.consume_statement_terminator(&mut builder);
            return builder.finish();
        }
        if self.is_import_equals_declaration() {
            builder.set_kind(SyntaxNodeKind::ImportEqualsDeclaration);
            builder.push_node(self.parse_binding_identifier());
            self.expect_into(
                &mut builder,
                TokenKind::Equals,
                "expected `=` in import-equals declaration",
            );
            if self.is_external_module_reference_start() {
                builder.push_node(self.parse_external_module_reference());
            } else {
                builder.push_node(self.parse_qualified_name());
            }
            self.consume_statement_terminator(&mut builder);
            return builder.finish();
        }

        let mut clause = NodeBuilder::new(SyntaxNodeKind::ImportClause, self.current_offset());
        let current_kind = self.current_kind();
        if self.is_identifier_name(current_kind) {
            clause.push_node(self.parse_binding_identifier());
            if self.at(TokenKind::Comma) {
                clause.push_elements(self.bump_significant());
            }
        }

        match self.current_kind() {
            TokenKind::Star => clause.push_node(self.parse_namespace_import()),
            TokenKind::LBrace => clause.push_node(self.parse_import_specifier_list()),
            _ if clause.children.is_empty() => self.push_missing_token(
                &mut clause,
                TokenKind::Identifier,
                "expected import clause or module specifier",
            ),
            _ => {}
        }

        if !clause.children.is_empty() {
            builder.push_node(clause.finish());
            if self.at(TokenKind::FromKeyword) {
                builder.push_elements(self.bump_significant());
            } else {
                self.push_missing_token(
                    &mut builder,
                    TokenKind::FromKeyword,
                    "expected `from` in import declaration",
                );
            }
        }

        if self.at(TokenKind::StringLiteral) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::StringLiteral,
                "expected import module specifier",
            );
        }
        self.parse_import_attributes_if_present(&mut builder);
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_namespace_import(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::NamespaceImport, self.current_offset());
        self.expect_into(&mut builder, TokenKind::Star, "expected `*`");
        if self.at(TokenKind::AsKeyword) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(&mut builder, TokenKind::AsKeyword, "expected `as`");
        }
        builder.push_node(self.parse_binding_identifier());
        builder.finish()
    }

    fn parse_import_specifier_list(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ImportSpecifierList, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` in import clause",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            let mut spec = NodeBuilder::new(SyntaxNodeKind::ImportSpecifier, self.current_offset());
            if self.options.supports_type_syntax()
                && self.at(TokenKind::TypeKeyword)
                && self
                    .nth_significant_kind(1)
                    .is_some_and(|kind| self.is_identifier_name(kind))
            {
                spec.push_elements(self.bump_significant());
            }
            spec.push_node(self.parse_binding_identifier());
            if self.at(TokenKind::AsKeyword) {
                spec.push_elements(self.bump_significant());
                spec.push_node(self.parse_binding_identifier());
            }
            builder.push_node(spec.finish());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` in import clause",
        );
        builder.finish()
    }

    fn parse_export_declaration(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ExportDeclaration, self.current_offset());
        if self.options.goal != ParseGoal::Module {
            self.report_current("`export` declarations require the Module parse goal");
        }
        self.expect_into(&mut builder, TokenKind::ExportKeyword, "expected `export`");
        if self.at(TokenKind::Equals) {
            builder.set_kind(SyntaxNodeKind::ExportAssignment);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression());
            self.consume_statement_terminator(&mut builder);
            return builder.finish();
        }
        if self.options.supports_type_syntax() && self.is_export_as_namespace_clause() {
            builder.push_node(self.parse_export_as_namespace_clause());
            self.consume_statement_terminator(&mut builder);
            return builder.finish();
        }
        if self.options.supports_type_syntax() && self.is_type_only_export_prefix() {
            builder.push_elements(self.bump_significant());
            match self.current_kind() {
                TokenKind::Star => {
                    if self.nth_significant_kind(1) == Some(TokenKind::AsKeyword) {
                        builder.push_node(self.parse_export_namespace_clause());
                    } else {
                        builder.push_elements(self.bump_significant());
                    }
                    self.parse_export_from_clause(
                        &mut builder,
                        "expected `from` after `export type *`",
                        "expected export module specifier",
                    );
                    self.consume_statement_terminator(&mut builder);
                    return builder.finish();
                }
                TokenKind::LBrace => {
                    builder.push_node(self.parse_export_specifier_list());
                    if self.at(TokenKind::FromKeyword) {
                        builder.push_elements(self.bump_significant());
                        if self.at(TokenKind::StringLiteral) {
                            builder.push_elements(self.bump_significant());
                        } else {
                            self.push_missing_token(
                                &mut builder,
                                TokenKind::StringLiteral,
                                "expected re-export module specifier",
                            );
                        }
                        self.parse_import_attributes_if_present(&mut builder);
                    }
                    self.consume_statement_terminator(&mut builder);
                    return builder.finish();
                }
                _ => {}
            }
        }
        match self.current_kind() {
            TokenKind::DefaultKeyword => {
                builder.push_elements(self.bump_significant());
                if self.is_async_function_declaration() {
                    builder.push_node(self.parse_function_like(
                        true,
                        SyntaxNodeKind::FunctionDeclaration,
                        true,
                        self.in_ambient_context(),
                    ));
                } else if self.at(TokenKind::FunctionKeyword) {
                    builder.push_node(self.parse_function_like(
                        false,
                        SyntaxNodeKind::FunctionDeclaration,
                        true,
                        self.in_ambient_context(),
                    ));
                } else if self.options.supports_type_syntax()
                    && self.is_abstract_class_declaration()
                {
                    let fallback = self.current_offset();
                    builder.push_node(self.parse_class_declaration_with_modifiers(
                        true,
                        Vec::new(),
                        fallback,
                    ));
                } else if self.options.supports_type_syntax()
                    && self.at(TokenKind::InterfaceKeyword)
                {
                    builder.push_node(self.parse_interface_declaration());
                } else if self.at(TokenKind::ClassKeyword) {
                    builder
                        .push_node(self.parse_class_like(SyntaxNodeKind::ClassDeclaration, true));
                } else {
                    builder.push_node(self.parse_expression());
                    self.consume_statement_terminator(&mut builder);
                }
            }
            TokenKind::ClassKeyword => {
                builder.push_node(self.parse_class_like(SyntaxNodeKind::ClassDeclaration, false));
            }
            TokenKind::ConstKeyword
                if self.options.supports_type_syntax() && self.is_const_enum_declaration() =>
            {
                let fallback = self.current_offset();
                builder.push_node(self.parse_const_enum_declaration(Vec::new(), fallback));
            }
            TokenKind::ConstKeyword | TokenKind::LetKeyword | TokenKind::VarKeyword => {
                builder.push_node(self.parse_variable_statement());
            }
            TokenKind::EnumKeyword if self.options.supports_type_syntax() => {
                builder.push_node(self.parse_enum_declaration());
            }
            TokenKind::FunctionKeyword => {
                builder.push_node(self.parse_function_like(
                    false,
                    SyntaxNodeKind::FunctionDeclaration,
                    false,
                    self.in_ambient_context(),
                ));
            }
            TokenKind::AsyncKeyword if self.is_async_function_declaration() => {
                builder.push_node(self.parse_function_like(
                    true,
                    SyntaxNodeKind::FunctionDeclaration,
                    false,
                    self.in_ambient_context(),
                ));
            }
            TokenKind::AbstractKeyword
                if self.options.supports_type_syntax() && self.is_abstract_class_declaration() =>
            {
                let fallback = self.current_offset();
                builder.push_node(self.parse_class_declaration_with_modifiers(
                    false,
                    Vec::new(),
                    fallback,
                ));
            }
            TokenKind::DeclareKeyword if self.options.supports_type_syntax() => {
                builder.push_node(self.parse_declare_declaration());
            }
            TokenKind::ImportKeyword
                if self.options.supports_type_syntax()
                    && self.is_export_import_equals_declaration() =>
            {
                builder.push_node(self.parse_import_declaration());
            }
            TokenKind::InterfaceKeyword if self.options.supports_type_syntax() => {
                builder.push_node(self.parse_interface_declaration());
            }
            TokenKind::NamespaceKeyword | TokenKind::ModuleKeyword
                if self.options.supports_type_syntax() =>
            {
                builder.push_node(self.parse_namespace_declaration());
            }
            TokenKind::Star => {
                if self.nth_significant_kind(1) == Some(TokenKind::AsKeyword) {
                    builder.push_node(self.parse_export_namespace_clause());
                } else {
                    builder.push_elements(self.bump_significant());
                }
                self.parse_export_from_clause(
                    &mut builder,
                    "expected `from` after `export *`",
                    "expected export module specifier",
                );
                self.consume_statement_terminator(&mut builder);
            }
            TokenKind::TypeKeyword if self.options.supports_type_syntax() => {
                builder.push_node(self.parse_type_alias_declaration());
            }
            TokenKind::LBrace => {
                builder.push_node(self.parse_export_specifier_list());
                if self.at(TokenKind::FromKeyword) {
                    builder.push_elements(self.bump_significant());
                    if self.at(TokenKind::StringLiteral) {
                        builder.push_elements(self.bump_significant());
                        self.parse_import_attributes_if_present(&mut builder);
                    } else {
                        self.push_missing_token(
                            &mut builder,
                            TokenKind::StringLiteral,
                            "expected re-export module specifier",
                        );
                    }
                }
                self.consume_statement_terminator(&mut builder);
            }
            _ => {
                self.report_current("unsupported `export` form in current parser slice");
                builder.push_node(self.parse_error_statement());
            }
        }
        builder.finish()
    }

    fn parse_export_namespace_clause(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ExportNamespaceClause, self.current_offset());
        self.expect_into(&mut builder, TokenKind::Star, "expected `*`");
        if self.at(TokenKind::AsKeyword) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(&mut builder, TokenKind::AsKeyword, "expected `as`");
        }
        builder.push_node(self.parse_binding_identifier());
        builder.finish()
    }

    fn parse_export_as_namespace_clause(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::ExportAsNamespaceClause,
            self.current_offset(),
        );
        self.expect_into(&mut builder, TokenKind::AsKeyword, "expected `as`");
        self.expect_into(
            &mut builder,
            TokenKind::NamespaceKeyword,
            "expected `namespace` after `export as`",
        );
        builder.push_node(self.parse_binding_identifier());
        builder.finish()
    }

    fn parse_export_specifier_list(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ExportSpecifierList, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` after `export`",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            let mut spec = NodeBuilder::new(SyntaxNodeKind::ExportSpecifier, self.current_offset());
            if self.options.supports_type_syntax()
                && self.at(TokenKind::TypeKeyword)
                && self
                    .nth_significant_kind(1)
                    .is_some_and(|kind| self.is_identifier_name(kind))
            {
                spec.push_elements(self.bump_significant());
            }
            spec.push_node(self.parse_binding_identifier());
            if self.at(TokenKind::AsKeyword) {
                spec.push_elements(self.bump_significant());
                spec.push_node(self.parse_binding_identifier());
            }
            builder.push_node(spec.finish());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` after export specifiers",
        );
        builder.finish()
    }

    fn parse_export_from_clause(
        &mut self,
        builder: &mut NodeBuilder,
        from_message: &str,
        module_message: &str,
    ) {
        if self.at(TokenKind::FromKeyword) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(builder, TokenKind::FromKeyword, from_message);
        }
        if self.at(TokenKind::StringLiteral) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(builder, TokenKind::StringLiteral, module_message);
        }
        self.parse_import_attributes_if_present(builder);
    }

    fn parse_interface_declaration(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::InterfaceDeclaration, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::InterfaceKeyword,
            "expected `interface`",
        );
        builder.push_node(self.parse_binding_identifier());
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_parameter_list());
        }
        if self.at(TokenKind::ExtendsKeyword) {
            builder.push_node(self.parse_heritage_clause(&[TokenKind::LBrace]));
        }
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_interface_body());
        } else {
            self.push_missing_token(&mut builder, TokenKind::LBrace, "expected interface body");
        }
        builder.finish()
    }

    fn parse_type_alias_declaration(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::TypeAliasDeclaration, self.current_offset());
        self.expect_into(&mut builder, TokenKind::TypeKeyword, "expected `type`");
        builder.push_node(self.parse_binding_identifier());
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_parameter_list());
        }
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_type_annotation(TokenSet::from_slice(&[
                TokenKind::Semicolon,
                TokenKind::EndOfFile,
                TokenKind::RBrace,
            ])));
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::Equals,
                "expected `=` in type alias declaration",
            );
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_enum_declaration(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::EnumDeclaration, self.current_offset());
        self.expect_into(&mut builder, TokenKind::EnumKeyword, "expected `enum`");
        builder.push_node(self.parse_binding_identifier());
        builder.push_node(self.parse_enum_body());
        builder.finish()
    }

    fn parse_enum_body(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::EnumBody, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start enum body",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            let mut member = NodeBuilder::new(SyntaxNodeKind::EnumMember, self.current_offset());
            let current_kind = self.current_kind();
            if self.is_property_name(current_kind) {
                member.push_elements(self.bump_significant());
            } else {
                self.push_missing_token(
                    &mut member,
                    TokenKind::Identifier,
                    "expected enum member name",
                );
            }
            if self.at(TokenKind::Equals) {
                member.push_elements(self.bump_significant());
                member.push_node(self.parse_assignment_expression());
            }
            builder.push_node(member.finish());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close enum body",
        );
        builder.finish()
    }

    fn parse_namespace_declaration(&mut self) -> GreenNode {
        self.parse_namespace_declaration_with_ambient(self.in_ambient_context())
    }

    fn parse_namespace_declaration_with_ambient(&mut self, ambient: bool) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::NamespaceDeclaration, self.current_offset());
        if self.at(TokenKind::NamespaceKeyword) {
            self.expect_into(
                &mut builder,
                TokenKind::NamespaceKeyword,
                "expected `namespace`",
            );
        } else {
            self.expect_into(&mut builder, TokenKind::ModuleKeyword, "expected `module`");
        }
        self.parse_namespace_name_into(&mut builder);
        builder.push_node(self.parse_namespace_body(ambient));
        builder.finish()
    }

    fn parse_namespace_body(&mut self, ambient: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::NamespaceBody, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start namespace body",
        );
        if ambient {
            self.ambient_context_depth += 1;
        }
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_module_item_or_statement());
        }
        if ambient {
            self.ambient_context_depth = self.ambient_context_depth.saturating_sub(1);
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close namespace body",
        );
        builder.finish()
    }

    fn parse_expression_statement_or_error(&mut self) -> GreenNode {
        let current_kind = self.current_kind();
        if self.can_start_expression(current_kind) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::ExpressionStatement, self.current_offset());
            builder.push_node(self.parse_expression());
            self.consume_statement_terminator(&mut builder);
            builder.finish()
        } else {
            self.report_current("unsupported statement in current parser slice");
            self.parse_error_statement()
        }
    }

    fn parse_error_statement(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::Error, self.current_offset());
        builder.push_elements(self.collect_leading_trivia());
        let recovery_start = self.raw_index;
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut brace_depth = 0usize;
        while let Some(token) = self.current_raw_token() {
            if token.kind == TokenKind::EndOfFile {
                break;
            }
            if paren_depth == 0
                && bracket_depth == 0
                && brace_depth == 0
                && matches!(token.kind, TokenKind::Semicolon | TokenKind::RBrace)
            {
                break;
            }
            match token.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                _ => {}
            }
            builder.push_element(self.bump_raw());
        }
        if self.raw_index == recovery_start
            && self
                .current_raw_token()
                .is_some_and(|token| token.kind != TokenKind::EndOfFile)
        {
            builder.push_element(self.bump_raw());
        }
        self.consume_statement_terminator(&mut builder);
        builder.finish()
    }

    fn parse_expression(&mut self) -> GreenNode {
        self.parse_expression_with_in(true)
    }

    fn parse_expression_with_in(&mut self, allow_in: bool) -> GreenNode {
        let mut expr = self.parse_assignment_expression_with_in(allow_in);
        while self.at(TokenKind::Comma) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::SequenceExpression, expr.span().start());
            builder.push_node(expr);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
            expr = builder.finish();
        }
        expr
    }

    fn parse_assignment_expression(&mut self) -> GreenNode {
        self.parse_assignment_expression_with_in(true)
    }

    fn parse_assignment_expression_with_in(&mut self, allow_in: bool) -> GreenNode {
        if self.is_arrow_function_start() {
            return self.parse_arrow_function_expression();
        }

        if self.at(TokenKind::YieldKeyword) {
            return self.parse_yield_expression(allow_in);
        }

        let mut lhs = self.parse_conditional_expression(allow_in);
        if self.options.supports_type_syntax() {
            lhs = self.parse_typescript_expression_suffixes(lhs, allow_in);
        }
        if self.current_kind().is_assignment_operator() {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::AssignmentExpression, lhs.span().start());
            builder.push_node(lhs);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
            lhs = builder.finish();
        }
        lhs
    }

    fn parse_conditional_expression(&mut self, allow_in: bool) -> GreenNode {
        let mut expr = self.parse_binary_expression(1, allow_in);
        if self.at(TokenKind::Question) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::ConditionalExpression, expr.span().start());
            builder.push_node(expr);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
            self.expect_into(
                &mut builder,
                TokenKind::Colon,
                "expected `:` in conditional expression",
            );
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
            expr = builder.finish();
        }
        expr
    }

    fn parse_binary_expression(&mut self, min_precedence: u8, allow_in: bool) -> GreenNode {
        let mut lhs = self.parse_unary_expression();
        while let Some((precedence, associativity)) = {
            let current_kind = self.current_kind();
            self.binary_precedence(current_kind, allow_in)
        } {
            if precedence < min_precedence {
                break;
            }
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::BinaryExpression, lhs.span().start());
            builder.push_node(lhs);
            builder.push_elements(self.bump_significant());
            let next_min = if associativity == Associativity::Right {
                precedence
            } else {
                precedence + 1
            };
            builder.push_node(self.parse_binary_expression(next_min, allow_in));
            lhs = builder.finish();
        }
        lhs
    }

    fn parse_unary_expression(&mut self) -> GreenNode {
        match self.current_kind() {
            TokenKind::AwaitKeyword => {
                let mut builder =
                    NodeBuilder::new(SyntaxNodeKind::AwaitExpression, self.current_offset());
                builder.push_elements(self.bump_significant());
                builder.push_node(self.parse_unary_expression());
                builder.finish()
            }
            TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Bang
            | TokenKind::Tilde
            | TokenKind::DeleteKeyword
            | TokenKind::TypeofKeyword
            | TokenKind::VoidKeyword
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus => {
                let node_kind = if matches!(
                    self.current_kind(),
                    TokenKind::PlusPlus | TokenKind::MinusMinus
                ) {
                    SyntaxNodeKind::UpdateExpression
                } else {
                    SyntaxNodeKind::UnaryExpression
                };
                let mut builder = NodeBuilder::new(node_kind, self.current_offset());
                builder.push_elements(self.bump_significant());
                builder.push_node(self.parse_unary_expression());
                builder.finish()
            }
            _ => self.parse_postfix_expression(),
        }
    }

    fn parse_yield_expression(&mut self, allow_in: bool) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::YieldExpression, self.current_offset());
        self.expect_into(&mut builder, TokenKind::YieldKeyword, "expected `yield`");
        let delegated = self.at(TokenKind::Star);
        if delegated {
            builder.push_elements(self.bump_significant());
        }
        let should_parse_expression = delegated
            || (!matches!(
                self.current_kind(),
                TokenKind::Semicolon
                    | TokenKind::Comma
                    | TokenKind::Colon
                    | TokenKind::RParen
                    | TokenKind::RBracket
                    | TokenKind::RBrace
                    | TokenKind::EndOfFile
            ) && self
                .current_token()
                .is_none_or(|token| !token.flags.preceded_by_line_terminator));
        if should_parse_expression {
            builder.push_node(self.parse_assignment_expression_with_in(allow_in));
        }
        builder.finish()
    }

    fn parse_postfix_expression(&mut self) -> GreenNode {
        let mut expr = self.parse_left_hand_side_expression();
        if matches!(
            self.current_kind(),
            TokenKind::PlusPlus | TokenKind::MinusMinus
        ) && self
            .current_token()
            .is_some_and(|token| !token.flags.preceded_by_line_terminator)
        {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::UpdateExpression, expr.span().start());
            builder.push_node(expr);
            builder.push_elements(self.bump_significant());
            expr = builder.finish();
        }
        expr
    }

    fn parse_left_hand_side_expression(&mut self) -> GreenNode {
        let mut expr = if self.is_async_function_expression() {
            self.parse_function_like(true, SyntaxNodeKind::FunctionExpression, true, false)
        } else if self.at(TokenKind::FunctionKeyword) {
            self.parse_function_like(false, SyntaxNodeKind::FunctionExpression, true, false)
        } else if self.at(TokenKind::NewKeyword) {
            self.parse_new_expression()
        } else {
            self.parse_primary_expression()
        };

        loop {
            if self.options.supports_type_syntax() && self.at(TokenKind::Bang) {
                let mut builder =
                    NodeBuilder::new(SyntaxNodeKind::NonNullExpression, expr.span().start());
                builder.push_node(expr);
                builder.push_elements(self.bump_significant());
                expr = builder.finish();
                continue;
            }
            if self.options.supports_type_syntax()
                && self.at(TokenKind::LessThan)
                && self.looks_like_type_argument_call_suffix_from_current()
            {
                let mut builder =
                    NodeBuilder::new(SyntaxNodeKind::CallExpression, expr.span().start());
                builder.push_node(expr);
                builder.push_node(self.parse_type_argument_list());
                builder.push_node(self.parse_argument_list());
                expr = builder.finish();
                continue;
            }
            match self.current_kind() {
                TokenKind::Dot => {
                    let mut builder =
                        NodeBuilder::new(SyntaxNodeKind::MemberExpression, expr.span().start());
                    builder.push_node(expr);
                    builder.push_elements(self.bump_significant());
                    let current_kind = self.current_kind();
                    if self.is_identifier_name(current_kind) {
                        builder.push_node(self.parse_identifier_expression());
                    } else {
                        self.push_missing_token(
                            &mut builder,
                            TokenKind::Identifier,
                            "expected property name after member access",
                        );
                    }
                    expr = builder.finish();
                }
                TokenKind::QuestionDot => {
                    let next_kind = self.nth_significant_kind(1);
                    match next_kind {
                        Some(TokenKind::LParen) => {
                            let mut builder = NodeBuilder::new(
                                SyntaxNodeKind::CallExpression,
                                expr.span().start(),
                            );
                            builder.push_node(expr);
                            builder.push_elements(self.bump_significant());
                            builder.push_node(self.parse_argument_list());
                            expr = builder.finish();
                        }
                        Some(TokenKind::LBracket) => {
                            let mut builder = NodeBuilder::new(
                                SyntaxNodeKind::MemberExpression,
                                expr.span().start(),
                            );
                            builder.push_node(expr);
                            builder.push_elements(self.bump_significant());
                            self.expect_into(
                                &mut builder,
                                TokenKind::LBracket,
                                "expected `[` after optional chain operator",
                            );
                            if !self.at(TokenKind::RBracket) {
                                builder.push_node(self.parse_expression());
                            }
                            self.expect_into(
                                &mut builder,
                                TokenKind::RBracket,
                                "expected `]` after computed member expression",
                            );
                            expr = builder.finish();
                        }
                        _ => {
                            let mut builder = NodeBuilder::new(
                                SyntaxNodeKind::MemberExpression,
                                expr.span().start(),
                            );
                            builder.push_node(expr);
                            builder.push_elements(self.bump_significant());
                            let current_kind = self.current_kind();
                            if self.is_identifier_name(current_kind) {
                                builder.push_node(self.parse_identifier_expression());
                            } else {
                                self.push_missing_token(
                                    &mut builder,
                                    TokenKind::Identifier,
                                    "expected property name after optional chain operator",
                                );
                            }
                            expr = builder.finish();
                        }
                    }
                }
                TokenKind::LBracket => {
                    let mut builder =
                        NodeBuilder::new(SyntaxNodeKind::MemberExpression, expr.span().start());
                    builder.push_node(expr);
                    builder.push_elements(self.bump_significant());
                    if !self.at(TokenKind::RBracket) {
                        builder.push_node(self.parse_expression());
                    }
                    self.expect_into(
                        &mut builder,
                        TokenKind::RBracket,
                        "expected `]` after computed member expression",
                    );
                    expr = builder.finish();
                }
                TokenKind::LParen => {
                    let mut builder =
                        NodeBuilder::new(SyntaxNodeKind::CallExpression, expr.span().start());
                    builder.push_node(expr);
                    builder.push_node(self.parse_argument_list());
                    expr = builder.finish();
                }
                TokenKind::NoSubstitutionTemplate | TokenKind::TemplateHead => {
                    let mut builder = NodeBuilder::new(
                        SyntaxNodeKind::TaggedTemplateExpression,
                        expr.span().start(),
                    );
                    builder.push_node(expr);
                    builder.push_node(self.parse_template_expression());
                    expr = builder.finish();
                }
                _ => break,
            }
        }
        expr
    }

    fn parse_new_expression(&mut self) -> GreenNode {
        if self.is_new_target_meta_property() {
            return self.parse_meta_property_expression(TokenKind::NewKeyword, "target", None);
        }
        let mut builder = NodeBuilder::new(SyntaxNodeKind::NewExpression, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.push_node(self.parse_left_hand_side_expression());
        if self.at(TokenKind::LParen) {
            builder.push_node(self.parse_argument_list());
        }
        builder.finish()
    }

    fn parse_argument_list(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ArgumentList, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` to start argument list",
        );
        while !self.at_any(&[TokenKind::RParen, TokenKind::EndOfFile]) {
            if self.at(TokenKind::DotDotDot) {
                let mut spread =
                    NodeBuilder::new(SyntaxNodeKind::SpreadElement, self.current_offset());
                spread.push_elements(self.bump_significant());
                spread.push_node(self.parse_assignment_expression());
                builder.push_node(spread.finish());
            } else {
                builder.push_node(self.parse_assignment_expression());
            }
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after argument list",
        );
        builder.finish()
    }

    fn parse_primary_expression(&mut self) -> GreenNode {
        match self.current_kind() {
            TokenKind::ClassKeyword => self.parse_class_like(SyntaxNodeKind::ClassExpression, true),
            TokenKind::ImportKeyword if self.is_import_meta_property() => self
                .parse_meta_property_expression(
                    TokenKind::ImportKeyword,
                    "meta",
                    Some("`import.meta` requires the Module parse goal"),
                ),
            kind if self.can_start_identifier_reference(kind) => self.parse_identifier_expression(),
            TokenKind::NumericLiteral
            | TokenKind::BigIntLiteral
            | TokenKind::StringLiteral
            | TokenKind::RegularExpressionLiteral
            | TokenKind::NoSubstitutionTemplate
            | TokenKind::TrueKeyword
            | TokenKind::FalseKeyword
            | TokenKind::NullKeyword => self.parse_literal_expression(),
            TokenKind::TemplateHead => self.parse_template_expression(),
            TokenKind::LParen => self.parse_parenthesized_expression(),
            TokenKind::LBracket => self.parse_array_expression(),
            TokenKind::LBrace => self.parse_object_expression(),
            TokenKind::LessThan if self.options.supports_jsx() => {
                self.parse_jsx_element_or_fragment()
            }
            _ => {
                self.report_current("expected expression");
                let mut builder = NodeBuilder::new(SyntaxNodeKind::Error, self.current_offset());
                builder.push_elements(self.bump_significant());
                builder.finish()
            }
        }
    }

    fn parse_identifier_expression(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::IdentifierExpression, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.finish()
    }

    fn parse_literal_expression(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::LiteralExpression, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.finish()
    }

    fn parse_template_expression(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::TemplateExpression, self.current_offset());
        let no_substitution = self.at(TokenKind::NoSubstitutionTemplate);
        builder.push_elements(self.bump_significant());
        if no_substitution {
            return builder.finish();
        }
        while !self.at(TokenKind::EndOfFile) {
            builder.push_node(self.parse_expression());
            self.expect_into(
                &mut builder,
                TokenKind::RBrace,
                "expected `}` to close template substitution",
            );
            match self.current_kind() {
                TokenKind::TemplateMiddle => builder.push_elements(self.bump_significant()),
                TokenKind::TemplateTail => {
                    builder.push_elements(self.bump_significant());
                    break;
                }
                _ => {
                    self.report_current("expected template continuation");
                    break;
                }
            }
        }
        builder.finish()
    }

    fn parse_parenthesized_expression(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::ParenthesizedExpression,
            self.current_offset(),
        );
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` to start parenthesized expression",
        );
        if !self.at(TokenKind::RParen) {
            builder.push_node(self.parse_expression());
        }
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` to close parenthesized expression",
        );
        builder.finish()
    }

    fn parse_array_expression(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ArrayExpression, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBracket, "expected `[`");
        while !self.at_any(&[TokenKind::RBracket, TokenKind::EndOfFile]) {
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            if self.at(TokenKind::DotDotDot) {
                let mut spread =
                    NodeBuilder::new(SyntaxNodeKind::SpreadElement, self.current_offset());
                spread.push_elements(self.bump_significant());
                spread.push_node(self.parse_assignment_expression());
                builder.push_node(spread.finish());
            } else {
                builder.push_node(self.parse_assignment_expression());
            }
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(&mut builder, TokenKind::RBracket, "expected `]`");
        builder.finish()
    }

    fn parse_object_expression(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ObjectExpression, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBrace, "expected `{`");
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            if self.at(TokenKind::DotDotDot) {
                let mut spread =
                    NodeBuilder::new(SyntaxNodeKind::SpreadElement, self.current_offset());
                spread.push_elements(self.bump_significant());
                spread.push_node(self.parse_assignment_expression());
                builder.push_node(spread.finish());
            } else {
                builder.push_node(self.parse_object_member());
            }
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(&mut builder, TokenKind::RBrace, "expected `}`");
        builder.finish()
    }

    fn parse_object_member(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ObjectProperty, self.current_offset());
        if self.is_accessor_member_start() {
            builder.set_kind(SyntaxNodeKind::AccessorDeclaration);
            builder.push_elements(self.bump_significant());
        } else {
            if self.is_async_method_start() {
                builder.set_kind(SyntaxNodeKind::MethodDeclaration);
                builder.push_elements(self.bump_significant());
            }
            if self.at(TokenKind::Star) {
                builder.set_kind(SyntaxNodeKind::MethodDeclaration);
                builder.push_elements(self.bump_significant());
            }
        }
        self.parse_member_name_into(&mut builder, "expected property name");

        if self.at(TokenKind::LessThan) {
            builder.set_kind(SyntaxNodeKind::MethodDeclaration);
            builder.push_node(self.parse_type_parameter_list());
        }

        if self.at(TokenKind::LParen) {
            if builder.kind == SyntaxNodeKind::ObjectProperty {
                builder.set_kind(SyntaxNodeKind::MethodDeclaration);
            }
            builder.push_node(self.parse_parameter_list());
            if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
                builder
                    .push_node(self.parse_type_annotation(TokenSet::singleton(TokenKind::LBrace)));
            }
            if self.at(TokenKind::LBrace) {
                builder.push_node(self.parse_block_statement());
            } else {
                self.push_missing_token(
                    &mut builder,
                    TokenKind::LBrace,
                    "expected `{` to start object member body",
                );
            }
            return builder.finish();
        }

        if self.at(TokenKind::Colon) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_assignment_expression());
        }
        builder.finish()
    }

    fn parse_jsx_element_or_fragment(&mut self) -> GreenNode {
        self.jsx_depth += 1;
        self.enter_jsx_tag_mode();
        let node = if self.nth_significant_kind(1) == Some(TokenKind::GreaterThan) {
            self.parse_jsx_fragment()
        } else {
            self.parse_jsx_element()
        };
        self.jsx_depth = self.jsx_depth.saturating_sub(1);
        if self.jsx_depth == 0 {
            self.lexer.leave_jsx_mode();
        }
        node
    }

    fn parse_jsx_element(&mut self) -> GreenNode {
        let opening = self.parse_jsx_opening_element();
        if opening.self_closing {
            return opening.node;
        }

        let mut builder = NodeBuilder::new(SyntaxNodeKind::JsxElement, opening.node.span().start());
        let opening_name = opening.name;
        builder.push_node(opening.node);
        while !self.at_any(&[TokenKind::LessThanSlash, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_jsx_child());
        }
        let (closing, closing_name) = self.parse_jsx_closing_element();
        if !opening_name.is_empty() && opening_name != closing_name {
            self.diagnostics.push(ParseDiagnostic {
                span: closing.span(),
                message: format!("expected JSX closing tag `</{opening_name}>`"),
            });
        }
        builder.push_node(closing);
        builder.finish()
    }

    fn parse_jsx_fragment(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::JsxFragment, self.current_offset());
        builder.push_node(self.parse_jsx_opening_fragment());
        while !self.at_any(&[TokenKind::LessThanSlash, TokenKind::EndOfFile]) {
            builder.push_node(self.parse_jsx_child());
        }
        builder.push_node(self.parse_jsx_closing_fragment());
        builder.finish()
    }

    fn parse_jsx_opening_element(&mut self) -> JsxOpeningTag {
        let mut opening =
            NodeBuilder::new(SyntaxNodeKind::JsxOpeningElement, self.current_offset());
        self.expect_into(
            &mut opening,
            TokenKind::LessThan,
            "expected `<` to start JSX element",
        );
        let name = self.parse_jsx_tag_name_into(&mut opening, "expected JSX tag name");
        while !self.at_any(&[
            TokenKind::GreaterThan,
            TokenKind::SlashGreaterThan,
            TokenKind::EndOfFile,
        ]) {
            opening.push_node(self.parse_jsx_attribute());
        }
        let self_closing = if self.at(TokenKind::SlashGreaterThan) {
            opening.set_kind(SyntaxNodeKind::JsxSelfClosingElement);
            opening.push_elements(self.bump_significant());
            true
        } else {
            self.expect_into(
                &mut opening,
                TokenKind::GreaterThan,
                "expected `>` after JSX tag",
            );
            false
        };
        JsxOpeningTag {
            node: opening.finish(),
            name,
            self_closing,
        }
    }

    fn parse_jsx_closing_element(&mut self) -> (GreenNode, String) {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::JsxClosingElement, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LessThanSlash,
            "expected `</` to start JSX closing tag",
        );
        let name = self.parse_jsx_tag_name_into(&mut builder, "expected JSX closing tag name");
        self.expect_into(
            &mut builder,
            TokenKind::GreaterThan,
            "expected `>` after JSX closing tag",
        );
        (builder.finish(), name)
    }

    fn parse_jsx_opening_fragment(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::JsxOpeningFragment, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LessThan,
            "expected `<` to start JSX fragment",
        );
        self.expect_into(
            &mut builder,
            TokenKind::GreaterThan,
            "expected `>` to start JSX fragment",
        );
        builder.finish()
    }

    fn parse_jsx_closing_fragment(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::JsxClosingFragment, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LessThanSlash,
            "expected `</` to close JSX fragment",
        );
        self.expect_into(
            &mut builder,
            TokenKind::GreaterThan,
            "expected `>` to close JSX fragment",
        );
        builder.finish()
    }

    fn parse_jsx_attribute(&mut self) -> GreenNode {
        if self.at(TokenKind::LBrace) {
            let mut clone = self.lexer.clone();
            if next_significant_kind(&mut clone) == Some(TokenKind::DotDotDot) {
                let mut builder =
                    NodeBuilder::new(SyntaxNodeKind::JsxSpreadAttribute, self.current_offset());
                builder.push_node(self.parse_jsx_expression());
                return builder.finish();
            }
        }

        let mut builder = NodeBuilder::new(SyntaxNodeKind::JsxAttribute, self.current_offset());
        let _ = self.parse_jsx_tag_name_into(&mut builder, "expected JSX attribute name");
        if self.at(TokenKind::Equals) {
            builder.push_elements(self.bump_significant());
            match self.current_kind() {
                TokenKind::StringLiteral => builder.push_elements(self.bump_significant()),
                TokenKind::LBrace => builder.push_node(self.parse_jsx_expression()),
                _ => self.push_missing_token(
                    &mut builder,
                    TokenKind::StringLiteral,
                    "expected JSX attribute value",
                ),
            }
        }
        builder.finish()
    }

    fn parse_jsx_child(&mut self) -> GreenNode {
        match self.current_kind() {
            TokenKind::JsxText => {
                let mut builder = NodeBuilder::new(SyntaxNodeKind::JsxText, self.current_offset());
                builder.push_elements(self.bump_significant());
                builder.finish()
            }
            TokenKind::LBrace => self.parse_jsx_expression(),
            TokenKind::LessThan => self.parse_jsx_element_or_fragment(),
            _ => {
                self.report_current("expected JSX child");
                let mut builder = NodeBuilder::new(SyntaxNodeKind::Error, self.current_offset());
                builder.push_elements(self.bump_significant());
                builder.finish()
            }
        }
    }

    fn parse_jsx_expression(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::JsxExpression, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start JSX expression",
        );
        if self.at(TokenKind::DotDotDot) {
            builder.push_elements(self.bump_significant());
        }
        if !self.at(TokenKind::RBrace) {
            builder.push_node(self.parse_expression());
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` to close JSX expression",
        );
        builder.finish()
    }

    fn parse_jsx_tag_name_into(&mut self, builder: &mut NodeBuilder, message: &str) -> String {
        let mut name = String::new();
        if self.at(TokenKind::Identifier) {
            if let Some(text) = self.current_token_text() {
                name.push_str(text);
            }
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(builder, TokenKind::Identifier, message);
            return name;
        }

        while self.at_any(&[TokenKind::Dot, TokenKind::Colon]) {
            if let Some(text) = self.current_token_text() {
                name.push_str(text);
            }
            builder.push_elements(self.bump_significant());
            if self.at(TokenKind::Identifier) {
                if let Some(text) = self.current_token_text() {
                    name.push_str(text);
                }
                builder.push_elements(self.bump_significant());
            } else {
                self.push_missing_token(
                    builder,
                    TokenKind::Identifier,
                    "expected JSX name segment",
                );
                break;
            }
        }

        name
    }

    fn parse_arrow_function_expression(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::ArrowFunctionExpression,
            self.current_offset(),
        );
        if self.at(TokenKind::AsyncKeyword) && self.is_async_arrow_function() {
            builder.push_elements(self.bump_significant());
        }

        if self.at(TokenKind::LessThan) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_parameter_list());
        }

        if self.at(TokenKind::LParen) {
            builder.push_node(self.parse_parameter_list());
        } else {
            let mut params = NodeBuilder::new(SyntaxNodeKind::ParameterList, self.current_offset());
            params.push_node(self.parse_parameter());
            builder.push_node(params.finish());
        }

        if self.at(TokenKind::Colon) && self.options.supports_type_syntax() {
            builder.push_node(self.parse_type_annotation(TokenSet::singleton(TokenKind::Arrow)));
        }

        self.expect_into(&mut builder, TokenKind::Arrow, "expected `=>`");
        if self.at(TokenKind::LBrace) {
            builder.push_node(self.parse_block_statement());
        } else {
            builder.push_node(self.parse_assignment_expression());
        }
        builder.finish()
    }

    fn parse_type_annotation(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeAnnotation, self.current_offset());
        if self.at(TokenKind::Colon) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::LessThan) && !self.is_function_type_start() {
            builder.push_node(self.parse_type_parameter_list());
            return builder.finish();
        }
        if self.at_type_stop(stop_tokens) {
            return builder.finish();
        }
        builder.push_node(self.parse_type(stop_tokens));
        while self.at(TokenKind::Comma) && !stop_tokens.contains(TokenKind::Comma) {
            builder.push_elements(self.bump_significant());
            if self.at_type_stop(stop_tokens) {
                break;
            }
            builder.push_node(self.parse_type(stop_tokens));
        }
        builder.finish()
    }

    fn parse_type_parameter_list(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::TypeParameterList, self.current_offset());
        self.consume_angle_delimited_type_tokens(
            &mut builder,
            "expected `>` to close type parameter list",
        );
        builder.finish()
    }

    fn parse_type_argument_list(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeArgumentList, self.current_offset());
        self.consume_angle_delimited_type_tokens(
            &mut builder,
            "expected `>` to close type argument list",
        );
        builder.finish()
    }

    fn parse_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        self.parse_conditional_type(stop_tokens)
    }

    fn parse_conditional_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let check = self.parse_union_type(stop_tokens);
        if self.at(TokenKind::ExtendsKeyword) && !stop_tokens.contains(TokenKind::ExtendsKeyword) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::ConditionalType, check.span().start());
            builder.push_node(check);
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::Question)));
            self.expect_into(
                &mut builder,
                TokenKind::Question,
                "expected `?` in conditional type",
            );
            builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::Colon)));
            self.expect_into(
                &mut builder,
                TokenKind::Colon,
                "expected `:` in conditional type",
            );
            builder.push_node(self.parse_type(stop_tokens));
            return builder.finish();
        }
        check
    }

    fn parse_union_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut ty = self.parse_intersection_type(stop_tokens);
        while self.at(TokenKind::Bar) && !stop_tokens.contains(TokenKind::Bar) {
            let mut builder = NodeBuilder::new(SyntaxNodeKind::UnionType, ty.span().start());
            builder.push_node(ty);
            while self.at(TokenKind::Bar) && !stop_tokens.contains(TokenKind::Bar) {
                builder.push_elements(self.bump_significant());
                builder.push_node(self.parse_intersection_type(stop_tokens));
            }
            ty = builder.finish();
        }
        ty
    }

    fn parse_intersection_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut ty = self.parse_postfix_type(stop_tokens);
        while self.at(TokenKind::Ampersand) && !stop_tokens.contains(TokenKind::Ampersand) {
            let mut builder = NodeBuilder::new(SyntaxNodeKind::IntersectionType, ty.span().start());
            builder.push_node(ty);
            while self.at(TokenKind::Ampersand) && !stop_tokens.contains(TokenKind::Ampersand) {
                builder.push_elements(self.bump_significant());
                builder.push_node(self.parse_postfix_type(stop_tokens));
            }
            ty = builder.finish();
        }
        ty
    }

    fn parse_postfix_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut ty = if self.is_constructor_type_start() {
            self.parse_constructor_type(stop_tokens)
        } else if self.is_function_type_start() {
            self.parse_function_type(stop_tokens)
        } else if self.is_type_predicate_start() {
            self.parse_type_predicate(stop_tokens)
        } else {
            match self.current_kind() {
                TokenKind::LParen => self.parse_parenthesized_type(),
                TokenKind::LBracket => self.parse_tuple_type(),
                TokenKind::LBrace => self.parse_type_literal_or_mapped_type(),
                TokenKind::StringLiteral
                | TokenKind::NumericLiteral
                | TokenKind::BigIntLiteral
                | TokenKind::TrueKeyword
                | TokenKind::FalseKeyword
                | TokenKind::NullKeyword
                | TokenKind::NoSubstitutionTemplate
                | TokenKind::TemplateHead => self.parse_literal_type(),
                TokenKind::TypeofKeyword => self.parse_type_query(),
                TokenKind::KeyofKeyword
                | TokenKind::ReadonlyKeyword
                | TokenKind::UniqueKeyword
                | TokenKind::InferKeyword => self.parse_type_operator(stop_tokens),
                kind if self.can_start_identifier_reference(kind)
                    || self.is_identifier_name(kind)
                    || self.is_primitive_type_keyword(kind) =>
                {
                    self.parse_type_reference()
                }
                _ => {
                    self.report_current("expected type");
                    let mut builder =
                        NodeBuilder::new(SyntaxNodeKind::Error, self.current_offset());
                    builder.push_elements(self.bump_significant());
                    builder.finish()
                }
            }
        };

        loop {
            if self.at(TokenKind::LBracket)
                && self.nth_significant_kind(1) == Some(TokenKind::RBracket)
            {
                let mut builder = NodeBuilder::new(SyntaxNodeKind::ArrayType, ty.span().start());
                builder.push_node(ty);
                builder.push_elements(self.bump_significant());
                builder.push_elements(self.bump_significant());
                ty = builder.finish();
                continue;
            }
            if self.at(TokenKind::LBracket) {
                let mut builder =
                    NodeBuilder::new(SyntaxNodeKind::IndexedAccessType, ty.span().start());
                builder.push_node(ty);
                self.expect_into(
                    &mut builder,
                    TokenKind::LBracket,
                    "expected `[` in indexed access type",
                );
                if !self.at(TokenKind::RBracket) {
                    builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::RBracket)));
                }
                self.expect_into(
                    &mut builder,
                    TokenKind::RBracket,
                    "expected `]` in indexed access type",
                );
                ty = builder.finish();
                continue;
            }
            break;
        }

        ty
    }

    fn parse_function_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::FunctionType, self.current_offset());
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_parameter_list());
        }
        builder.push_node(self.parse_parameter_list());
        self.expect_into(
            &mut builder,
            TokenKind::Arrow,
            "expected `=>` in function type",
        );
        builder.push_node(self.parse_type(stop_tokens));
        builder.finish()
    }

    fn parse_constructor_type(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ConstructorType, self.current_offset());
        self.expect_into(&mut builder, TokenKind::NewKeyword, "expected `new`");
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_parameter_list());
        }
        builder.push_node(self.parse_parameter_list());
        self.expect_into(
            &mut builder,
            TokenKind::Arrow,
            "expected `=>` in constructor type",
        );
        builder.push_node(self.parse_type(stop_tokens));
        builder.finish()
    }

    fn parse_parenthesized_type(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::ParenthesizedType, self.current_offset());
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` to start parenthesized type",
        );
        if !self.at(TokenKind::RParen) {
            builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::RParen)));
        }
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` to close parenthesized type",
        );
        builder.finish()
    }

    fn parse_tuple_type(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TupleType, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBracket, "expected `[`");
        while !self.at_any(&[TokenKind::RBracket, TokenKind::EndOfFile]) {
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            let mut element =
                NodeBuilder::new(SyntaxNodeKind::TupleTypeElement, self.current_offset());
            if self.at(TokenKind::DotDotDot) {
                element.push_elements(self.bump_significant());
            }
            if self.is_tuple_labeled_element_start() {
                element.push_node(self.parse_binding_identifier());
                if self.at(TokenKind::Question) {
                    element.push_elements(self.bump_significant());
                }
                self.expect_into(
                    &mut element,
                    TokenKind::Colon,
                    "expected `:` in tuple element label",
                );
            }
            element.push_node(self.parse_type(TokenSet::from_slice(&[
                TokenKind::Comma,
                TokenKind::RBracket,
                TokenKind::Question,
            ])));
            if self.at(TokenKind::Question) {
                element.push_elements(self.bump_significant());
            }
            builder.push_node(element.finish());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(&mut builder, TokenKind::RBracket, "expected `]`");
        builder.finish()
    }

    fn parse_type_literal_or_mapped_type(&mut self) -> GreenNode {
        if self.is_mapped_type_start() {
            return self.parse_mapped_type();
        }
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeLiteral, self.current_offset());
        self.parse_type_member_container(&mut builder, "expected `}`");
        builder.finish()
    }

    fn parse_interface_body(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::InterfaceBody, self.current_offset());
        self.parse_type_member_container(&mut builder, "expected `}` to close interface body");
        builder.finish()
    }

    fn parse_type_member_container(
        &mut self,
        builder: &mut NodeBuilder,
        missing_close_message: &str,
    ) {
        self.expect_into(builder, TokenKind::LBrace, "expected `{`");
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            if self.at_any(&[TokenKind::Semicolon, TokenKind::Comma]) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            let before = self.current_offset();
            builder.push_node(self.parse_type_member());
            if self.current_offset() == before {
                builder.push_elements(self.bump_significant());
            }
            if self.at_any(&[TokenKind::Semicolon, TokenKind::Comma]) {
                builder.push_elements(self.bump_significant());
            }
        }
        self.expect_into(builder, TokenKind::RBrace, missing_close_message);
    }

    fn parse_type_member(&mut self) -> GreenNode {
        let member_stop_tokens =
            TokenSet::from_slice(&[TokenKind::Semicolon, TokenKind::Comma, TokenKind::RBrace]);
        if self.at(TokenKind::NewKeyword) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::ConstructSignature, self.current_offset());
            builder.push_elements(self.bump_significant());
            if self.at(TokenKind::LessThan) {
                builder.push_node(self.parse_type_parameter_list());
            }
            builder.push_node(self.parse_parameter_list());
            if self.at(TokenKind::Colon) {
                builder.push_node(self.parse_type_annotation(member_stop_tokens));
            }
            return builder.finish();
        }
        if self.at(TokenKind::LessThan) || self.at(TokenKind::LParen) {
            let mut builder =
                NodeBuilder::new(SyntaxNodeKind::CallSignature, self.current_offset());
            if self.at(TokenKind::LessThan) {
                builder.push_node(self.parse_type_parameter_list());
            }
            builder.push_node(self.parse_parameter_list());
            if self.at(TokenKind::Colon) {
                builder.push_node(self.parse_type_annotation(member_stop_tokens));
            }
            return builder.finish();
        }

        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::PropertySignature, self.current_offset());
        if self.at(TokenKind::ReadonlyKeyword) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::LBracket) && self.is_index_signature_member_start() {
            builder.set_kind(SyntaxNodeKind::IndexSignature);
            self.expect_into(&mut builder, TokenKind::LBracket, "expected `[`");
            if !self.at(TokenKind::Colon) {
                builder.push_node(self.parse_binding_identifier());
            }
            self.expect_into(
                &mut builder,
                TokenKind::Colon,
                "expected `:` in index signature",
            );
            if !self.at(TokenKind::RBracket) {
                builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::RBracket)));
            }
            self.expect_into(
                &mut builder,
                TokenKind::RBracket,
                "expected `]` in index signature",
            );
            if self.at(TokenKind::Colon) {
                builder.push_node(self.parse_type_annotation(member_stop_tokens));
            }
            return builder.finish();
        }

        self.parse_member_name_into(&mut builder, "expected type member name");
        if self.at(TokenKind::Question) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::LessThan) {
            builder.set_kind(SyntaxNodeKind::MethodSignature);
            builder.push_node(self.parse_type_parameter_list());
        }
        if self.at(TokenKind::LParen) {
            builder.set_kind(SyntaxNodeKind::MethodSignature);
            builder.push_node(self.parse_parameter_list());
            if self.at(TokenKind::Colon) {
                builder.push_node(self.parse_type_annotation(member_stop_tokens));
            }
            return builder.finish();
        }
        if self.at(TokenKind::Colon) {
            builder.push_node(self.parse_type_annotation(member_stop_tokens));
        }
        builder.finish()
    }

    fn parse_mapped_type(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::MappedType, self.current_offset());
        self.expect_into(&mut builder, TokenKind::LBrace, "expected `{`");
        if self.at(TokenKind::Plus) || self.at(TokenKind::Minus) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::ReadonlyKeyword) {
            builder.push_elements(self.bump_significant());
        }
        self.expect_into(
            &mut builder,
            TokenKind::LBracket,
            "expected `[` in mapped type",
        );
        let mut parameter =
            NodeBuilder::new(SyntaxNodeKind::MappedTypeParameter, self.current_offset());
        parameter.push_node(self.parse_binding_identifier());
        self.expect_into(
            &mut parameter,
            TokenKind::InKeyword,
            "expected `in` in mapped type",
        );
        parameter.push_node(self.parse_type(TokenSet::from_slice(&[
            TokenKind::AsKeyword,
            TokenKind::RBracket,
        ])));
        if self.at(TokenKind::AsKeyword) {
            parameter.push_elements(self.bump_significant());
            parameter.push_node(self.parse_type(TokenSet::singleton(TokenKind::RBracket)));
        }
        builder.push_node(parameter.finish());
        self.expect_into(
            &mut builder,
            TokenKind::RBracket,
            "expected `]` in mapped type",
        );
        if self.at(TokenKind::Plus) || self.at(TokenKind::Minus) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::Question) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::Colon) {
            builder.push_node(self.parse_type_annotation(TokenSet::singleton(TokenKind::RBrace)));
        }
        while self.at_any(&[TokenKind::Semicolon, TokenKind::Comma]) {
            builder.push_elements(self.bump_significant());
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` in mapped type",
        );
        builder.finish()
    }

    fn parse_literal_type(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::LiteralType, self.current_offset());
        let template_literal = self.at(TokenKind::TemplateHead);
        builder.push_elements(self.bump_significant());
        if template_literal {
            while !self.at(TokenKind::EndOfFile) {
                builder.push_node(self.parse_type(TokenSet::singleton(TokenKind::RBrace)));
                self.expect_into(
                    &mut builder,
                    TokenKind::RBrace,
                    "expected `}` to close template literal type span",
                );
                match self.current_kind() {
                    TokenKind::TemplateMiddle => {
                        builder.push_elements(self.bump_significant());
                    }
                    TokenKind::TemplateTail => {
                        builder.push_elements(self.bump_significant());
                        break;
                    }
                    _ => {
                        self.report_current("expected template literal type continuation");
                        break;
                    }
                }
            }
        }
        builder.finish()
    }

    fn parse_type_query(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeQuery, self.current_offset());
        self.expect_into(&mut builder, TokenKind::TypeofKeyword, "expected `typeof`");
        if self.at(TokenKind::ImportKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::LParen)
        {
            builder.push_elements(self.bump_significant());
            self.consume_balanced_into(
                &mut builder,
                TokenKind::LParen,
                TokenKind::RParen,
                Some("expected `)` to close import type query"),
            );
        } else {
            builder.push_node(self.parse_type_name());
        }
        while self.at(TokenKind::Dot) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_type_name_segment());
        }
        builder.finish()
    }

    fn parse_type_predicate(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypePredicate, self.current_offset());
        if self.at(TokenKind::AssertsKeyword) {
            builder.push_elements(self.bump_significant());
        }
        if self.at(TokenKind::ThisKeyword) {
            builder.push_elements(self.bump_significant());
        } else {
            builder.push_node(self.parse_binding_identifier());
        }
        if self.at(TokenKind::IsKeyword) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_type(stop_tokens));
        }
        builder.finish()
    }

    fn parse_type_operator(&mut self, stop_tokens: TokenSet) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeOperator, self.current_offset());
        builder.push_elements(self.bump_significant());
        builder.push_node(self.parse_postfix_type(stop_tokens));
        builder.finish()
    }

    fn parse_type_reference(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::TypeReference, self.current_offset());
        if self.at(TokenKind::ImportKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::LParen)
        {
            builder.push_elements(self.bump_significant());
            self.consume_balanced_into(
                &mut builder,
                TokenKind::LParen,
                TokenKind::RParen,
                Some("expected `)` to close import type"),
            );
        } else {
            let current_kind = self.current_kind();
            if self.can_start_identifier_reference(current_kind)
                || self.is_identifier_name(current_kind)
                || self.is_primitive_type_keyword(current_kind)
            {
                builder.push_node(self.parse_type_name());
            } else {
                self.push_missing_token(&mut builder, TokenKind::Identifier, "expected type name");
            }
        }
        if self.at(TokenKind::LessThan) {
            builder.push_node(self.parse_type_argument_list());
        }
        builder.finish()
    }

    fn parse_type_name(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::QualifiedName, self.current_offset());
        builder.push_node(self.parse_type_name_segment());
        while self.at(TokenKind::Dot) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_type_name_segment());
        }
        builder.finish()
    }

    fn parse_type_name_segment(&mut self) -> GreenNode {
        let mut builder =
            NodeBuilder::new(SyntaxNodeKind::BindingIdentifier, self.current_offset());
        let current_kind = self.current_kind();
        if self.can_start_identifier_reference(current_kind)
            || self.is_identifier_name(current_kind)
            || self.is_primitive_type_keyword(current_kind)
        {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::Identifier,
                "expected type name segment",
            );
        }
        builder.finish()
    }

    fn parse_external_module_reference(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::ExternalModuleReference,
            self.current_offset(),
        );
        self.expect_into(
            &mut builder,
            TokenKind::RequireKeyword,
            "expected `require` in external module reference",
        );
        self.expect_into(
            &mut builder,
            TokenKind::LParen,
            "expected `(` after `require`",
        );
        if self.at(TokenKind::StringLiteral) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::StringLiteral,
                "expected module specifier in external module reference",
            );
        }
        self.expect_into(
            &mut builder,
            TokenKind::RParen,
            "expected `)` after external module reference",
        );
        builder.finish()
    }

    fn parse_qualified_name(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::QualifiedName, self.current_offset());
        builder.push_node(self.parse_binding_identifier());
        while self.at(TokenKind::Dot) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_binding_identifier());
        }
        builder.finish()
    }

    fn parse_typescript_expression_suffixes(
        &mut self,
        mut expr: GreenNode,
        allow_in: bool,
    ) -> GreenNode {
        loop {
            let kind = match self.current_kind() {
                TokenKind::AsKeyword => SyntaxNodeKind::AsExpression,
                TokenKind::SatisfiesKeyword => SyntaxNodeKind::SatisfiesExpression,
                _ => break,
            };
            let mut builder = NodeBuilder::new(kind, expr.span().start());
            builder.push_node(expr);
            builder.push_elements(self.bump_significant());
            builder.push_node(
                self.parse_type_annotation(self.typescript_expression_type_stop_tokens(allow_in)),
            );
            expr = builder.finish();
        }
        expr
    }

    fn parse_meta_property_expression(
        &mut self,
        base_kind: TokenKind,
        property_name: &str,
        outside_goal_message: Option<&str>,
    ) -> GreenNode {
        let mut builder = NodeBuilder::new(
            SyntaxNodeKind::MetaPropertyExpression,
            self.current_offset(),
        );
        if base_kind == TokenKind::ImportKeyword && self.options.goal != ParseGoal::Module {
            self.report_current(
                outside_goal_message.unwrap_or("meta-property requires Module goal"),
            );
        }
        self.expect_into(&mut builder, base_kind, "expected meta-property base token");
        self.expect_into(
            &mut builder,
            TokenKind::Dot,
            "expected `.` in meta-property expression",
        );
        let current_text = self.current_token_text();
        let current_kind = self.current_kind();
        if current_text == Some(property_name) && self.is_identifier_name(current_kind) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(
                &mut builder,
                TokenKind::Identifier,
                "expected meta-property name",
            );
        }
        builder.finish()
    }

    fn parse_import_attributes_if_present(&mut self, builder: &mut NodeBuilder) {
        if self.is_import_attributes_start() {
            if matches!(self.options.future_syntax, FutureSyntaxPolicy::StableOnly) {
                self.report_current("import attributes require Stage 3 syntax mode");
            }
            builder.push_node(self.parse_import_attributes());
        }
    }

    fn parse_import_attributes(&mut self) -> GreenNode {
        let mut builder = NodeBuilder::new(SyntaxNodeKind::ImportAttributes, self.current_offset());
        self.expect_into(&mut builder, TokenKind::WithKeyword, "expected `with`");
        self.expect_into(
            &mut builder,
            TokenKind::LBrace,
            "expected `{` to start import attributes",
        );
        while !self.at_any(&[TokenKind::RBrace, TokenKind::EndOfFile]) {
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
                continue;
            }
            let mut attribute =
                NodeBuilder::new(SyntaxNodeKind::ImportAttribute, self.current_offset());
            let current_kind = self.current_kind();
            if self.is_property_name(current_kind) {
                attribute.push_elements(self.bump_significant());
            } else {
                self.push_missing_token(
                    &mut attribute,
                    TokenKind::Identifier,
                    "expected import attribute name",
                );
            }
            self.expect_into(
                &mut attribute,
                TokenKind::Colon,
                "expected `:` in import attribute",
            );
            if !self.at_any(&[TokenKind::Comma, TokenKind::RBrace, TokenKind::EndOfFile]) {
                attribute.push_node(self.parse_assignment_expression());
            } else {
                self.push_missing_token(
                    &mut attribute,
                    TokenKind::StringLiteral,
                    "expected import attribute value",
                );
            }
            builder.push_node(attribute.finish());
            if self.at(TokenKind::Comma) {
                builder.push_elements(self.bump_significant());
            } else {
                break;
            }
        }
        self.expect_into(
            &mut builder,
            TokenKind::RBrace,
            "expected `}` after import attributes",
        );
        builder.finish()
    }

    fn parse_member_name_into(&mut self, builder: &mut NodeBuilder, message: &str) {
        if self.at(TokenKind::LBracket) {
            self.expect_into(builder, TokenKind::LBracket, "expected `[`");
            if !self.at(TokenKind::RBracket) {
                builder.push_node(self.parse_expression());
            }
            self.expect_into(
                builder,
                TokenKind::RBracket,
                "expected `]` after member name",
            );
        } else {
            let current_kind = self.current_kind();
            if self.is_property_name(current_kind) {
                builder.push_elements(self.bump_significant());
            } else {
                self.push_missing_token(builder, TokenKind::Identifier, message);
            }
        }
    }

    fn parse_namespace_name_into(&mut self, builder: &mut NodeBuilder) {
        if self.at(TokenKind::StringLiteral) {
            builder.push_elements(self.bump_significant());
            return;
        }
        builder.push_node(self.parse_binding_identifier());
        while self.at(TokenKind::Dot) {
            builder.push_elements(self.bump_significant());
            builder.push_node(self.parse_binding_identifier());
        }
    }

    fn consume_angle_delimited_type_tokens(
        &mut self,
        builder: &mut NodeBuilder,
        missing_close_message: &str,
    ) {
        let mut angle_depth = 0usize;
        let mut started = false;
        while let Some(token) = self.current_raw_token() {
            if token.kind == TokenKind::EndOfFile {
                break;
            }
            match token.kind {
                TokenKind::LessThan => {
                    angle_depth += 1;
                    started = true;
                }
                TokenKind::GreaterThan if started => angle_depth = angle_depth.saturating_sub(1),
                TokenKind::ShiftRight if started => angle_depth = angle_depth.saturating_sub(2),
                TokenKind::UnsignedShiftRight if started => {
                    angle_depth = angle_depth.saturating_sub(3)
                }
                _ => {}
            }
            builder.push_element(self.bump_raw());
            if started && angle_depth == 0 {
                return;
            }
        }
        self.push_missing_token(builder, TokenKind::GreaterThan, missing_close_message);
    }

    fn consume_balanced_into(
        &mut self,
        builder: &mut NodeBuilder,
        open: TokenKind,
        close: TokenKind,
        missing_close_message: Option<&str>,
    ) {
        let mut depth = 0usize;
        while let Some(token) = self.current_raw_token() {
            if token.kind == TokenKind::EndOfFile {
                break;
            }
            match token.kind {
                kind if kind == open => depth += 1,
                kind if kind == close => depth = depth.saturating_sub(1),
                _ => {}
            }
            builder.push_element(self.bump_raw());
            if depth == 0 {
                return;
            }
        }
        if depth != 0 {
            self.push_missing_token(
                builder,
                close,
                missing_close_message.unwrap_or("expected closing delimiter"),
            );
        }
    }

    fn consume_statement_terminator(&mut self, builder: &mut NodeBuilder) {
        if self.at(TokenKind::Semicolon) {
            builder.push_elements(self.bump_significant());
            return;
        }
        if matches!(
            self.current_kind(),
            TokenKind::EndOfFile | TokenKind::RBrace
        ) {
            return;
        }
        if self
            .current_token()
            .is_some_and(|token| token.flags.preceded_by_line_terminator)
        {
            return;
        }
        self.push_missing_token(
            builder,
            TokenKind::Semicolon,
            "expected statement terminator",
        );
    }

    fn consume_class_member_terminator(&mut self, builder: &mut NodeBuilder) {
        if self.at(TokenKind::Semicolon) {
            builder.push_elements(self.bump_significant());
            return;
        }
        if matches!(
            self.current_kind(),
            TokenKind::EndOfFile | TokenKind::RBrace
        ) {
            return;
        }
        if self
            .current_token()
            .is_some_and(|token| token.flags.preceded_by_line_terminator)
        {
            return;
        }
        self.push_missing_token(
            builder,
            TokenKind::Semicolon,
            "expected class member terminator",
        );
    }

    fn expect_into(&mut self, builder: &mut NodeBuilder, kind: TokenKind, message: &str) {
        if self.at(kind) {
            builder.push_elements(self.bump_significant());
        } else {
            self.push_missing_token(builder, kind, message);
        }
    }

    fn push_missing_token(&mut self, builder: &mut NodeBuilder, kind: TokenKind, message: &str) {
        let offset = self.current_offset();
        self.diagnostics.push(ParseDiagnostic {
            span: TextSpan::empty(offset),
            message: message.to_string(),
        });
        builder.push_token(GreenToken::missing(kind, offset));
    }

    fn report_current(&mut self, message: &str) {
        let span = self
            .current_token()
            .map(|token| token.span)
            .unwrap_or_else(|| TextSpan::empty(self.current_offset()));
        self.diagnostics.push(ParseDiagnostic {
            span,
            message: message.to_string(),
        });
    }

    fn at(&mut self, kind: TokenKind) -> bool {
        self.current_kind() == kind
    }

    fn at_any(&mut self, kinds: &[TokenKind]) -> bool {
        kinds.iter().any(|kind| self.at(*kind))
    }

    fn current_kind(&mut self) -> TokenKind {
        self.current_token()
            .map(|token| token.kind)
            .unwrap_or(TokenKind::EndOfFile)
    }

    fn current_token(&mut self) -> Option<LexedToken> {
        self.nth_significant_token(0)
    }

    fn nth_significant_kind(&mut self, nth: usize) -> Option<TokenKind> {
        self.nth_significant_token(nth).map(|token| token.kind)
    }

    fn nth_significant_token(&mut self, nth: usize) -> Option<LexedToken> {
        let mut index = self.raw_index;
        let mut remaining = nth;
        loop {
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            if !token.kind.is_trivia() {
                if remaining == 0 {
                    return Some(token);
                }
                remaining -= 1;
            }
            if token.kind == TokenKind::EndOfFile {
                return None;
            }
            index += 1;
        }
    }

    fn nth_significant_raw_index(&mut self, nth: usize) -> Option<usize> {
        let mut index = self.raw_index;
        let mut remaining = nth;
        loop {
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            if !token.kind.is_trivia() {
                if remaining == 0 {
                    return Some(index);
                }
                remaining -= 1;
            }
            if token.kind == TokenKind::EndOfFile {
                return None;
            }
            index += 1;
        }
    }

    fn next_significant_raw_index_after_raw(&mut self, mut index: usize) -> Option<usize> {
        loop {
            index += 1;
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            if !token.kind.is_trivia() {
                return (token.kind != TokenKind::EndOfFile).then_some(index);
            }
            if token.kind == TokenKind::EndOfFile {
                return None;
            }
        }
    }

    fn significant_kind_after_member_name(&mut self, name_raw_index: usize) -> Option<TokenKind> {
        let after_name_raw_index = self.raw_index_after_member_name(name_raw_index)?;
        let next_raw_index =
            self.next_significant_raw_index_after_raw(after_name_raw_index.saturating_sub(1))?;
        self.tokens.get(next_raw_index).map(|token| token.kind)
    }

    fn raw_index_after_member_name(&mut self, start_raw_index: usize) -> Option<usize> {
        self.ensure_raw_index(start_raw_index);
        let token = self.tokens.get(start_raw_index).copied()?;
        if self.is_property_name(token.kind) {
            return Some(start_raw_index.saturating_add(1));
        }
        if token.kind != TokenKind::LBracket {
            return None;
        }
        let mut index = start_raw_index;
        let mut bracket_depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            match token.kind {
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    if bracket_depth == 0 {
                        return Some(index.saturating_add(1));
                    }
                }
                TokenKind::EndOfFile => return None,
                _ => {}
            }
            index += 1;
        }
    }

    fn current_raw_token(&mut self) -> Option<LexedToken> {
        self.ensure_raw_index(self.raw_index);
        self.tokens.get(self.raw_index).copied()
    }

    fn current_offset(&mut self) -> TextOffset {
        self.current_raw_token()
            .map(|token| token.span.start())
            .unwrap_or_else(|| TextOffset::new(self.source.len()))
    }

    fn ensure_raw_index(&mut self, index: usize) {
        while self.tokens.len() <= index {
            if self
                .tokens
                .last()
                .is_some_and(|token| token.kind == TokenKind::EndOfFile)
            {
                break;
            }
            let token = self.lexer.next_token();
            let is_eof = token.kind == TokenKind::EndOfFile;
            self.tokens.push(token);
            if is_eof {
                break;
            }
        }
    }

    fn collect_leading_trivia(&mut self) -> Vec<GreenElement> {
        let mut elements = Vec::new();
        while self
            .current_raw_token()
            .is_some_and(|token| token.kind.is_trivia())
        {
            elements.push(self.bump_raw());
        }
        elements
    }

    fn bump_raw(&mut self) -> GreenElement {
        let token = self.current_raw_token().unwrap_or_else(|| LexedToken {
            kind: TokenKind::EndOfFile,
            span: TextSpan::empty(TextOffset::new(self.source.len())),
            flags: Default::default(),
        });
        self.raw_index = self.raw_index.saturating_add(1);
        GreenElement::Token(GreenToken::from_lexed(token))
    }

    fn bump_significant(&mut self) -> Vec<GreenElement> {
        let mut elements = self.collect_leading_trivia();
        if self
            .current_raw_token()
            .is_some_and(|token| !token.kind.is_trivia())
        {
            elements.push(self.bump_raw());
        }
        elements
    }

    fn consume_remaining_raw_tokens(&mut self) -> Vec<GreenElement> {
        let mut elements = Vec::new();
        while self.raw_index < self.tokens.len() {
            elements.push(self.bump_raw());
        }
        elements
    }

    fn is_async_function_declaration(&mut self) -> bool {
        self.at(TokenKind::AsyncKeyword)
            && self
                .nth_significant_token(1)
                .is_some_and(|token| token.kind == TokenKind::FunctionKeyword)
            && self
                .nth_significant_token(1)
                .is_some_and(|token| !token.flags.preceded_by_line_terminator)
    }

    fn is_async_function_expression(&mut self) -> bool {
        self.is_async_function_declaration()
    }

    fn is_async_arrow_function(&mut self) -> bool {
        if !self.at(TokenKind::AsyncKeyword)
            || self
                .nth_significant_token(1)
                .is_none_or(|token| token.flags.preceded_by_line_terminator)
        {
            return false;
        }

        matches!(
            self.nth_significant_token(1).map(|token| token.kind),
            Some(TokenKind::Identifier | TokenKind::LParen)
        ) || (self.options.supports_type_syntax()
            && self.options.supports_jsx()
            && self.nth_significant_kind(1) == Some(TokenKind::LessThan)
            && self.looks_like_tsx_generic_arrow_after_async())
    }

    fn is_arrow_function_start(&mut self) -> bool {
        if self.is_async_arrow_function() {
            return true;
        }
        if self.options.supports_type_syntax()
            && self.options.supports_jsx()
            && self.at(TokenKind::LessThan)
            && self.looks_like_tsx_generic_arrow_from_current()
        {
            return true;
        }
        let current_kind = self.current_kind();
        if self.is_identifier_name(current_kind) {
            return self
                .nth_significant_token(1)
                .is_some_and(|token| token.kind == TokenKind::Arrow);
        }
        if !self.at(TokenKind::LParen) {
            return false;
        }

        let mut index = self.raw_index;
        let mut paren_depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let Some(token) = self.tokens.get(index).copied() else {
                return false;
            };
            match token.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => {
                    paren_depth = paren_depth.saturating_sub(1);
                    if paren_depth == 0 {
                        let mut lookahead = index + 1;
                        loop {
                            self.ensure_raw_index(lookahead);
                            let Some(next) = self.tokens.get(lookahead).copied() else {
                                return false;
                            };
                            if next.kind.is_trivia() {
                                lookahead += 1;
                                continue;
                            }
                            return next.kind == TokenKind::Arrow;
                        }
                    }
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
            index += 1;
        }
    }

    fn is_labeled_statement_start(&mut self) -> bool {
        self.at(TokenKind::Identifier)
            && self
                .nth_significant_token(1)
                .is_some_and(|token| token.kind == TokenKind::Colon)
    }

    fn is_using_declaration_start(&mut self) -> bool {
        self.looks_like_using_declaration_after(0)
    }

    fn is_await_using_declaration_start(&mut self) -> bool {
        self.at(TokenKind::AwaitKeyword)
            && self
                .nth_significant_token(1)
                .is_some_and(|token| token.kind == TokenKind::UsingKeyword)
            && self
                .nth_significant_token(1)
                .is_some_and(|token| !token.flags.preceded_by_line_terminator)
            && self.looks_like_using_declaration_after(1)
    }

    fn is_import_declaration_start(&mut self) -> bool {
        self.at(TokenKind::ImportKeyword)
            && !matches!(
                self.nth_significant_kind(1),
                Some(TokenKind::LParen | TokenKind::Dot)
            )
    }

    fn is_import_attributes_start(&mut self) -> bool {
        self.at(TokenKind::WithKeyword)
            && self
                .current_token()
                .is_some_and(|token| !token.flags.preceded_by_line_terminator)
            && self.nth_significant_kind(1) == Some(TokenKind::LBrace)
    }

    fn is_import_equals_declaration(&mut self) -> bool {
        let current_kind = self.current_kind();
        self.is_identifier_name(current_kind)
            && self.nth_significant_kind(1) == Some(TokenKind::Equals)
    }

    fn is_export_import_equals_declaration(&mut self) -> bool {
        self.at(TokenKind::ImportKeyword)
            && self
                .nth_significant_kind(1)
                .is_some_and(|kind| self.is_identifier_name(kind))
            && self.nth_significant_kind(2) == Some(TokenKind::Equals)
    }

    fn is_type_only_import_prefix(&mut self) -> bool {
        self.at(TokenKind::TypeKeyword)
            && self.options.supports_type_syntax()
            && matches!(
                self.nth_significant_kind(1),
                Some(TokenKind::Identifier | TokenKind::Star | TokenKind::LBrace)
            )
    }

    fn is_type_only_export_prefix(&mut self) -> bool {
        self.at(TokenKind::TypeKeyword)
            && self.options.supports_type_syntax()
            && matches!(
                self.nth_significant_kind(1),
                Some(TokenKind::Star | TokenKind::LBrace)
            )
    }

    fn is_export_as_namespace_clause(&mut self) -> bool {
        self.at(TokenKind::AsKeyword)
            && self.options.supports_type_syntax()
            && self.nth_significant_kind(1) == Some(TokenKind::NamespaceKeyword)
    }

    fn is_external_module_reference_start(&mut self) -> bool {
        self.at(TokenKind::RequireKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::LParen)
    }

    fn is_import_meta_property(&mut self) -> bool {
        self.at(TokenKind::ImportKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::Dot)
            && self.nth_significant_token_text(2) == Some("meta")
    }

    fn looks_like_using_declaration_after(&mut self, using_nth: usize) -> bool {
        if self.nth_significant_kind(using_nth) != Some(TokenKind::UsingKeyword) {
            return false;
        }
        match self.nth_significant_kind(using_nth + 1) {
            Some(TokenKind::Identifier | TokenKind::PrivateIdentifier) => matches!(
                self.nth_significant_kind(using_nth + 2),
                Some(
                    TokenKind::Question
                        | TokenKind::Bang
                        | TokenKind::Colon
                        | TokenKind::Equals
                        | TokenKind::Comma
                        | TokenKind::Semicolon
                        | TokenKind::EndOfFile
                        | TokenKind::RBrace
                )
            ),
            Some(TokenKind::LBracket) => self
                .lookahead_after_balanced_significant(
                    using_nth + 1,
                    TokenKind::LBracket,
                    TokenKind::RBracket,
                )
                .is_some_and(|token| {
                    matches!(
                        token.kind,
                        TokenKind::Question
                            | TokenKind::Bang
                            | TokenKind::Colon
                            | TokenKind::Equals
                            | TokenKind::Comma
                            | TokenKind::Semicolon
                            | TokenKind::EndOfFile
                            | TokenKind::RBrace
                    )
                }),
            Some(TokenKind::LBrace) => self
                .lookahead_after_balanced_significant(
                    using_nth + 1,
                    TokenKind::LBrace,
                    TokenKind::RBrace,
                )
                .is_some_and(|token| {
                    matches!(
                        token.kind,
                        TokenKind::Question
                            | TokenKind::Bang
                            | TokenKind::Colon
                            | TokenKind::Equals
                            | TokenKind::Comma
                            | TokenKind::Semicolon
                            | TokenKind::EndOfFile
                            | TokenKind::RBrace
                    )
                }),
            _ => false,
        }
    }

    fn lookahead_after_balanced_significant(
        &mut self,
        nth: usize,
        open: TokenKind,
        close: TokenKind,
    ) -> Option<LexedToken> {
        let mut index = self.nth_significant_raw_index(nth)?;
        let mut depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            if token.kind.is_trivia() {
                index += 1;
                continue;
            }
            match token.kind {
                kind if kind == open => depth += 1,
                kind if kind == close => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                TokenKind::EndOfFile => return Some(token),
                _ => {}
            }
            index += 1;
        }
        self.next_significant_token_after_raw_index(index)
    }

    fn next_significant_token_after_raw_index(&mut self, mut index: usize) -> Option<LexedToken> {
        index += 1;
        loop {
            self.ensure_raw_index(index);
            let token = self.tokens.get(index).copied()?;
            if !token.kind.is_trivia() || token.kind == TokenKind::EndOfFile {
                return Some(token);
            }
            index += 1;
        }
    }

    fn in_ambient_context(&self) -> bool {
        self.ambient_context_depth != 0
    }

    fn is_abstract_class_declaration(&mut self) -> bool {
        self.options.supports_type_syntax()
            && self.at(TokenKind::AbstractKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::ClassKeyword)
    }

    fn is_const_enum_declaration(&mut self) -> bool {
        self.options.supports_type_syntax()
            && self.at(TokenKind::ConstKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::EnumKeyword)
    }

    fn is_new_target_meta_property(&mut self) -> bool {
        self.at(TokenKind::NewKeyword)
            && self.nth_significant_kind(1) == Some(TokenKind::Dot)
            && self.nth_significant_token_text(2) == Some("target")
    }

    fn can_continue_statement_with_identifier(&mut self) -> bool {
        !matches!(
            self.current_kind(),
            TokenKind::Semicolon | TokenKind::RBrace | TokenKind::EndOfFile
        ) && self
            .current_token()
            .is_none_or(|token| !token.flags.preceded_by_line_terminator)
    }

    fn can_start_expression(&mut self, kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::Identifier
                | TokenKind::ClassKeyword
                | TokenKind::ImportKeyword
                | TokenKind::NumericLiteral
                | TokenKind::BigIntLiteral
                | TokenKind::StringLiteral
                | TokenKind::RegularExpressionLiteral
                | TokenKind::NoSubstitutionTemplate
                | TokenKind::TemplateHead
                | TokenKind::TrueKeyword
                | TokenKind::FalseKeyword
                | TokenKind::NullKeyword
                | TokenKind::ThisKeyword
                | TokenKind::SuperKeyword
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LBrace
                | TokenKind::FunctionKeyword
                | TokenKind::AsyncKeyword
                | TokenKind::NewKeyword
                | TokenKind::AwaitKeyword
                | TokenKind::YieldKeyword
                | TokenKind::Plus
                | TokenKind::Minus
                | TokenKind::Bang
                | TokenKind::Tilde
                | TokenKind::DeleteKeyword
                | TokenKind::TypeofKeyword
                | TokenKind::VoidKeyword
                | TokenKind::PlusPlus
                | TokenKind::MinusMinus
        ) || self.can_start_identifier_reference(kind)
            || (kind == TokenKind::LessThan && self.options.supports_jsx())
    }

    fn is_class_member_modifier(&self, kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::AbstractKeyword
                | TokenKind::AccessorKeyword
                | TokenKind::DeclareKeyword
                | TokenKind::OverrideKeyword
                | TokenKind::PrivateKeyword
                | TokenKind::ProtectedKeyword
                | TokenKind::PublicKeyword
                | TokenKind::ReadonlyKeyword
                | TokenKind::StaticKeyword
        )
    }

    fn is_accessor_member_start(&mut self) -> bool {
        let Some(current_raw_index) = self.nth_significant_raw_index(0) else {
            return false;
        };
        matches!(
            self.current_kind(),
            TokenKind::GetKeyword | TokenKind::SetKeyword
        ) && self
            .next_significant_raw_index_after_raw(current_raw_index)
            .is_some_and(|name_raw_index| {
                self.tokens
                    .get(name_raw_index)
                    .is_some_and(|token| self.is_member_name_start(token.kind))
                    && matches!(
                        self.significant_kind_after_member_name(name_raw_index),
                        Some(TokenKind::LParen)
                    )
            })
    }

    fn is_async_method_start(&mut self) -> bool {
        if !self.at(TokenKind::AsyncKeyword)
            || self
                .nth_significant_token(1)
                .is_none_or(|token| token.flags.preceded_by_line_terminator)
        {
            return false;
        }
        let Some(current_raw_index) = self.nth_significant_raw_index(0) else {
            return false;
        };
        let Some(next_raw_index) = self.next_significant_raw_index_after_raw(current_raw_index)
        else {
            return false;
        };
        let Some(next_token) = self.tokens.get(next_raw_index).copied() else {
            return false;
        };
        let name_raw_index = if next_token.kind == TokenKind::Star {
            let Some(name_raw_index) = self.next_significant_raw_index_after_raw(next_raw_index)
            else {
                return false;
            };
            name_raw_index
        } else {
            next_raw_index
        };
        self.tokens
            .get(name_raw_index)
            .is_some_and(|token| self.is_member_name_start(token.kind))
            && matches!(
                self.significant_kind_after_member_name(name_raw_index),
                Some(TokenKind::LParen | TokenKind::LessThan)
            )
    }

    fn can_start_identifier_reference(&self, kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::Identifier
                | TokenKind::ThisKeyword
                | TokenKind::SuperKeyword
                | TokenKind::ImportKeyword
        ) || matches!(kind.keyword_class(), Some(KeywordClass::Contextual))
    }

    fn is_identifier_name(&self, kind: TokenKind) -> bool {
        matches!(kind, TokenKind::Identifier | TokenKind::PrivateIdentifier) || kind.is_keyword()
    }

    fn is_property_name(&self, kind: TokenKind) -> bool {
        self.is_identifier_name(kind)
            || matches!(
                kind,
                TokenKind::StringLiteral | TokenKind::NumericLiteral | TokenKind::BigIntLiteral
            )
    }

    fn is_member_name_start(&self, kind: TokenKind) -> bool {
        self.is_property_name(kind) || kind == TokenKind::LBracket
    }

    fn at_type_stop(&mut self, stop_tokens: TokenSet) -> bool {
        let kind = self.current_kind();
        kind == TokenKind::EndOfFile || stop_tokens.contains(kind)
    }

    fn is_primitive_type_keyword(&self, kind: TokenKind) -> bool {
        matches!(
            kind,
            TokenKind::AnyKeyword
                | TokenKind::BigIntKeyword
                | TokenKind::BooleanKeyword
                | TokenKind::IntrinsicKeyword
                | TokenKind::NeverKeyword
                | TokenKind::NumberKeyword
                | TokenKind::ObjectKeyword
                | TokenKind::StringKeyword
                | TokenKind::SymbolKeyword
                | TokenKind::UndefinedKeyword
                | TokenKind::UnknownKeyword
                | TokenKind::VoidKeyword
        )
    }

    fn is_tuple_labeled_element_start(&mut self) -> bool {
        let current = self.current_kind();
        (self.can_start_identifier_reference(current) || self.is_identifier_name(current))
            && matches!(
                (self.nth_significant_kind(1), self.nth_significant_kind(2)),
                (Some(TokenKind::Colon), _) | (Some(TokenKind::Question), Some(TokenKind::Colon))
            )
    }

    fn is_function_type_start(&mut self) -> bool {
        matches!(self.current_kind(), TokenKind::LessThan | TokenKind::LParen)
            && self.type_lookahead_has_arrow(self.raw_index)
    }

    fn is_constructor_type_start(&mut self) -> bool {
        self.current_kind() == TokenKind::NewKeyword
            && self.type_lookahead_has_arrow(self.raw_index)
    }

    fn is_type_predicate_start(&mut self) -> bool {
        self.current_kind() == TokenKind::AssertsKeyword
            || matches!(
                self.current_kind(),
                TokenKind::Identifier | TokenKind::ThisKeyword
            ) && self.nth_significant_kind(1) == Some(TokenKind::IsKeyword)
    }

    fn is_mapped_type_start(&mut self) -> bool {
        if self.current_kind() != TokenKind::LBrace {
            return false;
        }
        let Some(brace_index) = self.nth_significant_raw_index(0) else {
            return false;
        };
        let mut index = match self.next_significant_raw_index_after_raw(brace_index) {
            Some(index) => index,
            None => return false,
        };
        self.ensure_raw_index(index);
        match self.tokens.get(index).map(|token| token.kind) {
            Some(TokenKind::Plus | TokenKind::Minus) => {
                index = match self.next_significant_raw_index_after_raw(index) {
                    Some(index) => index,
                    None => return false,
                };
                self.ensure_raw_index(index);
            }
            _ => {}
        }
        if self.tokens.get(index).map(|token| token.kind) == Some(TokenKind::ReadonlyKeyword) {
            index = match self.next_significant_raw_index_after_raw(index) {
                Some(index) => index,
                None => return false,
            };
            self.ensure_raw_index(index);
        }
        if self.tokens.get(index).map(|token| token.kind) != Some(TokenKind::LBracket) {
            return false;
        }
        let mut bracket_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut brace_depth = 0usize;
        let mut angle_depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let token = match self.tokens.get(index).copied() {
                Some(token) => token,
                None => return false,
            };
            if token.kind.is_trivia() {
                index += 1;
                continue;
            }
            match token.kind {
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    if bracket_depth == 0 {
                        return false;
                    }
                }
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                TokenKind::LessThan => angle_depth += 1,
                TokenKind::GreaterThan => angle_depth = angle_depth.saturating_sub(1),
                TokenKind::ShiftRight => angle_depth = angle_depth.saturating_sub(2),
                TokenKind::UnsignedShiftRight => angle_depth = angle_depth.saturating_sub(3),
                TokenKind::InKeyword
                    if bracket_depth == 1
                        && paren_depth == 0
                        && brace_depth == 0
                        && angle_depth == 0 =>
                {
                    return true;
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
            index += 1;
        }
    }

    fn is_index_signature_member_start(&mut self) -> bool {
        if self.current_kind() != TokenKind::LBracket {
            return false;
        }
        let mut index = self.raw_index;
        let mut bracket_depth = 0usize;
        let mut paren_depth = 0usize;
        let mut brace_depth = 0usize;
        let mut angle_depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let token = match self.tokens.get(index).copied() {
                Some(token) => token,
                None => return false,
            };
            if token.kind.is_trivia() {
                index += 1;
                continue;
            }
            match token.kind {
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => {
                    bracket_depth = bracket_depth.saturating_sub(1);
                    if bracket_depth == 0 {
                        return false;
                    }
                }
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                TokenKind::LessThan => angle_depth += 1,
                TokenKind::GreaterThan => angle_depth = angle_depth.saturating_sub(1),
                TokenKind::ShiftRight => angle_depth = angle_depth.saturating_sub(2),
                TokenKind::UnsignedShiftRight => angle_depth = angle_depth.saturating_sub(3),
                TokenKind::InKeyword
                    if bracket_depth == 1
                        && paren_depth == 0
                        && brace_depth == 0
                        && angle_depth == 0 =>
                {
                    return false;
                }
                TokenKind::Colon
                    if bracket_depth == 1
                        && paren_depth == 0
                        && brace_depth == 0
                        && angle_depth == 0 =>
                {
                    return true;
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
            index += 1;
        }
    }

    fn type_lookahead_has_arrow(&mut self, mut index: usize) -> bool {
        let mut paren_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut brace_depth = 0usize;
        let mut angle_depth = 0usize;
        loop {
            self.ensure_raw_index(index);
            let token = match self.tokens.get(index).copied() {
                Some(token) => token,
                None => return false,
            };
            if token.kind.is_trivia() {
                index += 1;
                continue;
            }
            match token.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                TokenKind::LBracket => bracket_depth += 1,
                TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                TokenKind::LBrace => brace_depth += 1,
                TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                TokenKind::LessThan => angle_depth += 1,
                TokenKind::GreaterThan => angle_depth = angle_depth.saturating_sub(1),
                TokenKind::ShiftRight => angle_depth = angle_depth.saturating_sub(2),
                TokenKind::UnsignedShiftRight => angle_depth = angle_depth.saturating_sub(3),
                _ => {}
            }
            if paren_depth == 0 && bracket_depth == 0 && brace_depth == 0 && angle_depth == 0 {
                match token.kind {
                    TokenKind::Arrow => return true,
                    TokenKind::Bar
                    | TokenKind::Ampersand
                    | TokenKind::Question
                    | TokenKind::Comma
                    | TokenKind::Semicolon
                    | TokenKind::Equals
                    | TokenKind::RBrace
                    | TokenKind::RBracket
                    | TokenKind::EndOfFile => return false,
                    _ => {}
                }
            }
            index += 1;
        }
    }

    fn binary_precedence(&self, kind: TokenKind, allow_in: bool) -> Option<(u8, Associativity)> {
        if !allow_in && kind == TokenKind::InKeyword {
            return None;
        }
        let precedence = match kind {
            TokenKind::BarBar | TokenKind::QuestionQuestion => (1, Associativity::Left),
            TokenKind::AmpersandAmpersand => (2, Associativity::Left),
            TokenKind::Bar => (3, Associativity::Left),
            TokenKind::Caret => (4, Associativity::Left),
            TokenKind::Ampersand => (5, Associativity::Left),
            TokenKind::EqualsEquals
            | TokenKind::BangEquals
            | TokenKind::EqualsEqualsEquals
            | TokenKind::BangEqualsEquals => (6, Associativity::Left),
            TokenKind::LessThan
            | TokenKind::LessThanEquals
            | TokenKind::GreaterThan
            | TokenKind::GreaterThanEquals
            | TokenKind::InstanceofKeyword
            | TokenKind::InKeyword => (7, Associativity::Left),
            TokenKind::ShiftLeft | TokenKind::ShiftRight | TokenKind::UnsignedShiftRight => {
                (8, Associativity::Left)
            }
            TokenKind::Plus | TokenKind::Minus => (9, Associativity::Left),
            TokenKind::Star | TokenKind::Slash | TokenKind::Percent => (10, Associativity::Left),
            TokenKind::StarStar => (11, Associativity::Right),
            _ => return None,
        };
        Some(precedence)
    }

    fn typescript_expression_type_stop_tokens(&self, allow_in: bool) -> TokenSet {
        let mut set = TokenSet::from_slice(&[
            TokenKind::AsKeyword,
            TokenKind::SatisfiesKeyword,
            TokenKind::Comma,
            TokenKind::Semicolon,
            TokenKind::RParen,
            TokenKind::RBracket,
            TokenKind::RBrace,
            TokenKind::Arrow,
            TokenKind::Plus,
            TokenKind::Minus,
            TokenKind::Star,
            TokenKind::Slash,
            TokenKind::Percent,
            TokenKind::StarStar,
            TokenKind::ShiftLeft,
            TokenKind::ShiftRight,
            TokenKind::UnsignedShiftRight,
            TokenKind::LessThanEquals,
            TokenKind::GreaterThanEquals,
            TokenKind::EqualsEquals,
            TokenKind::BangEquals,
            TokenKind::EqualsEqualsEquals,
            TokenKind::BangEqualsEquals,
            TokenKind::AmpersandAmpersand,
            TokenKind::BarBar,
            TokenKind::QuestionQuestion,
            TokenKind::InstanceofKeyword,
        ]);
        if !allow_in {
            set.insert(TokenKind::InKeyword);
        }
        set
    }

    fn enter_jsx_tag_mode(&mut self) {
        if self.options.supports_jsx() {
            let _ = self.lexer.enter_jsx_tag_mode();
        }
    }

    fn looks_like_tsx_generic_arrow_from_current(&mut self) -> bool {
        let Some(first) = self.current_token() else {
            return false;
        };
        if first.kind != TokenKind::LessThan {
            return false;
        }
        let lexer = self.lexer.clone();
        self.looks_like_tsx_generic_arrow(first, lexer)
    }

    fn looks_like_tsx_generic_arrow_after_async(&mut self) -> bool {
        let Some(async_token) = self.current_token() else {
            return false;
        };
        if async_token.kind != TokenKind::AsyncKeyword {
            return false;
        }
        let Some(first) = self.nth_significant_token(1) else {
            return false;
        };
        if first.kind != TokenKind::LessThan {
            return false;
        }
        let lexer = self.lexer.clone();
        self.looks_like_tsx_generic_arrow(first, lexer)
    }

    fn looks_like_tsx_generic_arrow(&self, _first: LexedToken, mut lexer: Lexer<'a>) -> bool {
        let mut angle_depth = 1usize;
        while let Some(token) = next_significant_token(&mut lexer) {
            match token.kind {
                TokenKind::LessThan => angle_depth += 1,
                TokenKind::GreaterThan => {
                    angle_depth = angle_depth.saturating_sub(1);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::ShiftRight => {
                    angle_depth = angle_depth.saturating_sub(2);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::UnsignedShiftRight => {
                    angle_depth = angle_depth.saturating_sub(3);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
        }

        if next_significant_kind(&mut lexer) != Some(TokenKind::LParen) {
            return false;
        }

        let mut paren_depth = 0usize;
        while let Some(token) = next_significant_token(&mut lexer) {
            match token.kind {
                TokenKind::LParen => paren_depth += 1,
                TokenKind::RParen => {
                    paren_depth = paren_depth.saturating_sub(1);
                    if paren_depth == 0 {
                        break;
                    }
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
        }

        let Some(next) = next_significant_token(&mut lexer) else {
            return false;
        };
        if next.kind == TokenKind::Colon {
            let mut paren_depth = 0usize;
            let mut bracket_depth = 0usize;
            let mut brace_depth = 0usize;
            let mut angle_depth = 0usize;
            while let Some(token) = next_significant_token(&mut lexer) {
                if paren_depth == 0
                    && bracket_depth == 0
                    && brace_depth == 0
                    && angle_depth == 0
                    && token.kind == TokenKind::Arrow
                {
                    return true;
                }
                match token.kind {
                    TokenKind::LParen => paren_depth += 1,
                    TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
                    TokenKind::LBracket => bracket_depth += 1,
                    TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
                    TokenKind::LBrace => brace_depth += 1,
                    TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
                    TokenKind::LessThan => angle_depth += 1,
                    TokenKind::GreaterThan => angle_depth = angle_depth.saturating_sub(1),
                    TokenKind::ShiftRight => angle_depth = angle_depth.saturating_sub(2),
                    TokenKind::UnsignedShiftRight => angle_depth = angle_depth.saturating_sub(3),
                    TokenKind::EndOfFile => return false,
                    _ => {}
                }
            }
            return false;
        }

        next.kind == TokenKind::Arrow
    }

    fn looks_like_type_argument_call_suffix_from_current(&mut self) -> bool {
        let Some(first) = self.current_token() else {
            return false;
        };
        if first.kind != TokenKind::LessThan {
            return false;
        }
        let mut lexer = self.lexer.clone();
        let mut angle_depth = 1usize;
        while let Some(token) = next_significant_token(&mut lexer) {
            match token.kind {
                TokenKind::LessThan => angle_depth += 1,
                TokenKind::GreaterThan => {
                    angle_depth = angle_depth.saturating_sub(1);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::ShiftRight => {
                    angle_depth = angle_depth.saturating_sub(2);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::UnsignedShiftRight => {
                    angle_depth = angle_depth.saturating_sub(3);
                    if angle_depth == 0 {
                        break;
                    }
                }
                TokenKind::EndOfFile => return false,
                _ => {}
            }
        }
        next_significant_kind(&mut lexer) == Some(TokenKind::LParen)
    }

    fn nth_significant_token_text(&mut self, nth: usize) -> Option<&'a str> {
        self.nth_significant_token(nth)
            .and_then(|token| self.source.text_for_span(token.span))
    }

    fn current_token_text(&mut self) -> Option<&'a str> {
        self.current_token()
            .and_then(|token| self.source.text_for_span(token.span))
    }
}

fn next_significant_token(lexer: &mut Lexer<'_>) -> Option<LexedToken> {
    loop {
        let token = lexer.next_token();
        if !token.kind.is_trivia() {
            return Some(token);
        }
        if token.kind == TokenKind::EndOfFile {
            return Some(token);
        }
    }
}

fn next_significant_kind(lexer: &mut Lexer<'_>) -> Option<TokenKind> {
    next_significant_token(lexer).map(|token| token.kind)
}
