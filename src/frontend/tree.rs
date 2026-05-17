use std::fmt::Write as _;
use std::sync::Arc;

use super::source::{SourceText, TextOffset, TextSpan};
use super::syntax::{LexedToken, TokenFlags, TokenKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SyntaxNodeKind {
    Script,
    Module,
    FunctionConstructorBody,
    Error,
    EmptyStatement,
    BlockStatement,
    ExpressionStatement,
    VariableStatement,
    UsingDeclaration,
    VariableDeclarationList,
    VariableDeclaration,
    BindingIdentifier,
    BindingPattern,
    ArrayBindingPattern,
    ObjectBindingPattern,
    BindingElement,
    BindingProperty,
    RestBindingElement,
    FunctionDeclaration,
    FunctionExpression,
    ParameterList,
    Parameter,
    Decorator,
    ArgumentList,
    TypeAnnotation,
    TypeParameterList,
    TypeArgumentList,
    UnionType,
    IntersectionType,
    ParenthesizedType,
    FunctionType,
    ConstructorType,
    TypeReference,
    TypeQuery,
    TypePredicate,
    TypeOperator,
    ConditionalType,
    IndexedAccessType,
    ArrayType,
    TupleType,
    TupleTypeElement,
    TypeLiteral,
    PropertySignature,
    MethodSignature,
    CallSignature,
    ConstructSignature,
    IndexSignature,
    MappedType,
    MappedTypeParameter,
    LiteralType,
    ReturnStatement,
    IfStatement,
    ElseClause,
    WhileStatement,
    DoWhileStatement,
    ForStatement,
    ForInStatement,
    ForOfStatement,
    SwitchStatement,
    CaseClause,
    DefaultClause,
    BreakStatement,
    ContinueStatement,
    ThrowStatement,
    TryStatement,
    CatchClause,
    FinallyClause,
    DebuggerStatement,
    LabeledStatement,
    WithStatement,
    ImportDeclaration,
    ImportEqualsDeclaration,
    ImportClause,
    ImportSpecifierList,
    ImportSpecifier,
    NamespaceImport,
    ExternalModuleReference,
    ExportDeclaration,
    ExportAssignment,
    ExportSpecifierList,
    ExportSpecifier,
    ExportNamespaceClause,
    ExportAsNamespaceClause,
    ImportAttributes,
    ImportAttribute,
    InterfaceDeclaration,
    InterfaceBody,
    TypeAliasDeclaration,
    ClassDeclaration,
    ClassExpression,
    HeritageClause,
    ClassBody,
    ClassMember,
    ConstructorDeclaration,
    MethodDeclaration,
    PropertyDeclaration,
    AccessorDeclaration,
    ClassStaticBlock,
    EnumDeclaration,
    EnumBody,
    EnumMember,
    NamespaceDeclaration,
    NamespaceBody,
    JsxElement,
    JsxSelfClosingElement,
    JsxFragment,
    JsxOpeningElement,
    JsxClosingElement,
    JsxOpeningFragment,
    JsxClosingFragment,
    JsxAttribute,
    JsxSpreadAttribute,
    JsxExpression,
    JsxText,
    IdentifierExpression,
    LiteralExpression,
    TemplateExpression,
    ParenthesizedExpression,
    ArrayExpression,
    ObjectExpression,
    ObjectProperty,
    SpreadElement,
    UnaryExpression,
    UpdateExpression,
    BinaryExpression,
    ConditionalExpression,
    AssignmentExpression,
    SequenceExpression,
    MemberExpression,
    CallExpression,
    NewExpression,
    MetaPropertyExpression,
    AwaitExpression,
    YieldExpression,
    ArrowFunctionExpression,
    TaggedTemplateExpression,
    NonNullExpression,
    AsExpression,
    SatisfiesExpression,
    QualifiedName,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenToken {
    pub kind: TokenKind,
    pub span: TextSpan,
    pub flags: TokenFlags,
    pub missing: bool,
}

impl GreenToken {
    pub const fn from_lexed(token: LexedToken) -> Self {
        Self {
            kind: token.kind,
            span: token.span,
            flags: token.flags,
            missing: false,
        }
    }

    pub const fn missing(kind: TokenKind, offset: TextOffset) -> Self {
        Self {
            kind,
            span: TextSpan::empty(offset),
            flags: TokenFlags {
                escaped_keyword: false,
                preceded_by_line_terminator: false,
                unterminated: false,
            },
            missing: true,
        }
    }

    pub fn text<'a>(&self, source: &'a SourceText) -> Option<&'a str> {
        source.text_for_span(self.span)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GreenElement {
    Node(Arc<GreenNode>),
    Token(GreenToken),
}

impl GreenElement {
    pub fn span(&self) -> TextSpan {
        match self {
            Self::Node(node) => node.span(),
            Self::Token(token) => token.span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GreenNode {
    kind: SyntaxNodeKind,
    span: TextSpan,
    children: Arc<[GreenElement]>,
}

impl GreenNode {
    pub fn new(kind: SyntaxNodeKind, children: Vec<GreenElement>, fallback: TextOffset) -> Self {
        let span = match (children.first(), children.last()) {
            (Some(first), Some(last)) => first.span().cover(last.span()),
            _ => TextSpan::empty(fallback),
        };
        Self {
            kind,
            span,
            children: Arc::from(children),
        }
    }

    pub const fn kind(&self) -> SyntaxNodeKind {
        self.kind
    }

    pub const fn span(&self) -> TextSpan {
        self.span
    }

    pub fn children(&self) -> &[GreenElement] {
        &self.children
    }

    pub(crate) fn with_leading(self, leading: Vec<GreenElement>, fallback: TextOffset) -> Self {
        if leading.is_empty() {
            return self;
        }
        let mut children = leading;
        children.extend(self.children.iter().cloned());
        Self::new(self.kind, children, fallback)
    }

    pub fn event_stream(&self) -> Vec<ParseEvent> {
        let mut events = Vec::new();
        self.push_events(&mut events);
        events
    }

    fn push_events(&self, events: &mut Vec<ParseEvent>) {
        events.push(ParseEvent::Enter(self.kind));
        for child in self.children() {
            match child {
                GreenElement::Node(node) => node.push_events(events),
                GreenElement::Token(token) => events.push(ParseEvent::Token(token.clone())),
            }
        }
        events.push(ParseEvent::Exit);
    }

    pub fn debug_dump(&self, source: &SourceText) -> String {
        let mut out = String::new();
        self.write_debug_dump(source, 0, &mut out);
        out
    }

    fn write_debug_dump(&self, source: &SourceText, indent: usize, out: &mut String) {
        let _ = writeln!(
            out,
            "{}{:?} [{}..{}]",
            "  ".repeat(indent),
            self.kind,
            self.span.start().raw(),
            self.span.end().raw()
        );
        for child in self.children() {
            match child {
                GreenElement::Node(node) => node.write_debug_dump(source, indent + 1, out),
                GreenElement::Token(token) => {
                    let text = if token.missing {
                        "<missing>".to_string()
                    } else {
                        token.text(source).unwrap_or("").escape_debug().to_string()
                    };
                    let suffix = if token.missing { " missing" } else { "" };
                    let _ = writeln!(
                        out,
                        "{}{:?} [{}..{}] \"{}\"{}",
                        "  ".repeat(indent + 1),
                        token.kind,
                        token.span.start().raw(),
                        token.span.end().raw(),
                        text,
                        suffix
                    );
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseEvent {
    Enter(SyntaxNodeKind),
    Token(GreenToken),
    Exit,
}
