use ts4::frontend::{
    FileId, JsxMode, LexErrorKind, Lexer, ParseGoal, ParseOptions, SourceText, TokenKind,
    lex_source,
};

#[test]
fn lex_source_preserves_template_regex_and_keyword_flags() {
    let source = SourceText::new(FileId::new(99), "ret\\u{75}rn /foo/; `hi ${name}`");
    let lexed = lex_source(&source, ParseOptions::default()).unwrap();
    let tokens = lexed.tokens;

    assert_eq!(tokens[0].kind, TokenKind::ReturnKeyword);
    assert!(tokens[0].flags.escaped_keyword);
    assert!(
        tokens
            .iter()
            .any(|token| token.kind == TokenKind::RegularExpressionLiteral)
    );
    assert!(
        tokens
            .iter()
            .any(|token| token.kind == TokenKind::TemplateHead)
    );
    assert!(
        tokens
            .iter()
            .any(|token| token.kind == TokenKind::TemplateTail)
    );
}

#[test]
fn lexer_supports_parser_driven_jsx_entry_and_resume() {
    let source = SourceText::new(
        FileId::new(99),
        "<panel-item prop={value}>body</panel-item>",
    );
    let mut lexer = Lexer::new(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Enabled),
    )
    .unwrap();
    lexer.enter_jsx_tag_mode().unwrap();

    let kinds = std::iter::from_fn(|| {
        let token = lexer.next_token();
        (token.kind != TokenKind::EndOfFile).then_some(token.kind)
    })
    .chain(std::iter::once(TokenKind::EndOfFile))
    .collect::<Vec<_>>();

    assert_eq!(
        kinds,
        vec![
            TokenKind::LessThan,
            TokenKind::Identifier,
            TokenKind::WhiteSpace,
            TokenKind::Identifier,
            TokenKind::Equals,
            TokenKind::LBrace,
            TokenKind::Identifier,
            TokenKind::RBrace,
            TokenKind::GreaterThan,
            TokenKind::JsxText,
            TokenKind::LessThanSlash,
            TokenKind::Identifier,
            TokenKind::GreaterThan,
            TokenKind::EndOfFile,
        ]
    );
}

#[test]
fn lexer_reports_disabled_decorators_and_stage3_tokens() {
    let source = SourceText::new(FileId::new(99), "@dec accessor using");
    let lexed = lex_source(&source, ParseOptions::default()).unwrap();

    assert!(
        lexed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == LexErrorKind::DecoratorsDisabled)
    );
    assert!(
        lexed.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == LexErrorKind::Stage3SyntaxRequired("accessor")
        })
    );
    assert!(
        lexed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.kind == LexErrorKind::Stage3SyntaxRequired("using"))
    );
}
