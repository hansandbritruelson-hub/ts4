use super::source::{SourceText, TextSpan};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ParseGoal {
    Script,
    Module,
    FunctionConstructor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanguageMode {
    JavaScript,
    TypeScript,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsxMode {
    Disabled,
    Enabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecoratorMode {
    Disabled,
    EcmaStage3,
    TypeScriptLegacy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FutureSyntaxPolicy {
    StableOnly,
    Stage3,
    FeatureGated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseOptions {
    pub goal: ParseGoal,
    pub language: LanguageMode,
    pub jsx: JsxMode,
    pub decorators: DecoratorMode,
    pub future_syntax: FutureSyntaxPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParseOptionsError {
    FunctionConstructorRequiresJavaScript,
    FunctionConstructorDisallowsJsx,
    LegacyDecoratorsRequireTypeScript,
    EcmaDecoratorsRequireStage3Syntax,
}

impl ParseOptions {
    pub const fn new(
        goal: ParseGoal,
        language: LanguageMode,
        jsx: JsxMode,
        decorators: DecoratorMode,
        future_syntax: FutureSyntaxPolicy,
    ) -> Self {
        Self {
            goal,
            language,
            jsx,
            decorators,
            future_syntax,
        }
    }

    pub const fn javascript(goal: ParseGoal) -> Self {
        Self::new(
            goal,
            LanguageMode::JavaScript,
            JsxMode::Disabled,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::StableOnly,
        )
    }

    pub const fn typescript(goal: ParseGoal, jsx: JsxMode) -> Self {
        Self::new(
            goal,
            LanguageMode::TypeScript,
            jsx,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::StableOnly,
        )
    }

    pub const fn function_constructor() -> Self {
        Self::javascript(ParseGoal::FunctionConstructor)
    }

    pub fn validate(self) -> Result<Self, ParseOptionsError> {
        if self.goal == ParseGoal::FunctionConstructor && self.language != LanguageMode::JavaScript
        {
            return Err(ParseOptionsError::FunctionConstructorRequiresJavaScript);
        }
        if self.goal == ParseGoal::FunctionConstructor && self.jsx == JsxMode::Enabled {
            return Err(ParseOptionsError::FunctionConstructorDisallowsJsx);
        }
        if self.decorators == DecoratorMode::TypeScriptLegacy
            && self.language != LanguageMode::TypeScript
        {
            return Err(ParseOptionsError::LegacyDecoratorsRequireTypeScript);
        }
        if self.decorators == DecoratorMode::EcmaStage3
            && self.future_syntax == FutureSyntaxPolicy::StableOnly
        {
            return Err(ParseOptionsError::EcmaDecoratorsRequireStage3Syntax);
        }
        Ok(self)
    }

    pub const fn supports_type_syntax(self) -> bool {
        matches!(self.language, LanguageMode::TypeScript)
    }

    pub const fn supports_jsx(self) -> bool {
        matches!(self.jsx, JsxMode::Enabled)
    }

    pub const fn implies_strict_mode(self) -> bool {
        matches!(self.goal, ParseGoal::Module)
    }

    pub const fn allows_top_level_await(self) -> bool {
        matches!(self.goal, ParseGoal::Module)
    }

    pub const fn allows_import_meta(self) -> bool {
        matches!(self.goal, ParseGoal::Module)
    }

    pub const fn allows_ambient_context(self) -> bool {
        self.supports_type_syntax() && !matches!(self.goal, ParseGoal::FunctionConstructor)
    }
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self::javascript(ParseGoal::Script)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeywordClass {
    AlwaysReserved,
    StrictReserved,
    Contextual,
    Literal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum TokenKind {
    Error,
    EndOfFile,
    WhiteSpace,
    LineTerminator,
    LineComment,
    BlockComment,
    Shebang,
    Identifier,
    PrivateIdentifier,
    NumericLiteral,
    BigIntLiteral,
    StringLiteral,
    RegularExpressionLiteral,
    NoSubstitutionTemplate,
    TemplateHead,
    TemplateMiddle,
    TemplateTail,
    JsxText,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Dot,
    DotDotDot,
    Semicolon,
    Comma,
    LessThan,
    GreaterThan,
    LessThanEquals,
    GreaterThanEquals,
    ShiftLeft,
    ShiftRight,
    UnsignedShiftRight,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    Ampersand,
    Bar,
    Caret,
    Bang,
    Tilde,
    Question,
    QuestionDot,
    QuestionQuestion,
    Colon,
    Equals,
    EqualsEquals,
    BangEquals,
    EqualsEqualsEquals,
    BangEqualsEquals,
    PlusPlus,
    MinusMinus,
    Arrow,
    PlusEquals,
    MinusEquals,
    StarEquals,
    SlashEquals,
    PercentEquals,
    StarStarEquals,
    ShiftLeftEquals,
    ShiftRightEquals,
    UnsignedShiftRightEquals,
    AmpersandEquals,
    BarEquals,
    CaretEquals,
    AmpersandAmpersand,
    BarBar,
    AmpersandAmpersandEquals,
    BarBarEquals,
    QuestionQuestionEquals,
    At,
    Hash,
    Backtick,
    LessThanSlash,
    SlashGreaterThan,
    AbstractKeyword,
    AccessorKeyword,
    AnyKeyword,
    AsKeyword,
    AssertsKeyword,
    AsyncKeyword,
    AwaitKeyword,
    BigIntKeyword,
    BooleanKeyword,
    BreakKeyword,
    CaseKeyword,
    CatchKeyword,
    ClassKeyword,
    ConstKeyword,
    ConstructorKeyword,
    ContinueKeyword,
    DebuggerKeyword,
    DeclareKeyword,
    DefaultKeyword,
    DeleteKeyword,
    DoKeyword,
    ElseKeyword,
    EnumKeyword,
    ExportKeyword,
    ExtendsKeyword,
    FalseKeyword,
    FinallyKeyword,
    ForKeyword,
    FromKeyword,
    FunctionKeyword,
    GetKeyword,
    GlobalKeyword,
    IfKeyword,
    ImplementsKeyword,
    ImportKeyword,
    InKeyword,
    InferKeyword,
    InstanceofKeyword,
    InterfaceKeyword,
    IntrinsicKeyword,
    IsKeyword,
    KeyofKeyword,
    LetKeyword,
    ModuleKeyword,
    NamespaceKeyword,
    NeverKeyword,
    NewKeyword,
    NullKeyword,
    NumberKeyword,
    ObjectKeyword,
    OfKeyword,
    OutKeyword,
    OverrideKeyword,
    PackageKeyword,
    PrivateKeyword,
    ProtectedKeyword,
    PublicKeyword,
    ReadonlyKeyword,
    RequireKeyword,
    ReturnKeyword,
    SatisfiesKeyword,
    SetKeyword,
    StaticKeyword,
    StringKeyword,
    SuperKeyword,
    SwitchKeyword,
    SymbolKeyword,
    ThisKeyword,
    ThrowKeyword,
    TrueKeyword,
    TryKeyword,
    TypeKeyword,
    TypeofKeyword,
    UndefinedKeyword,
    UniqueKeyword,
    UnknownKeyword,
    UsingKeyword,
    VarKeyword,
    VoidKeyword,
    WhileKeyword,
    WithKeyword,
    YieldKeyword,
}

impl TokenKind {
    const FIRST_KEYWORD: Self = Self::AbstractKeyword;
    const LAST_KEYWORD: Self = Self::YieldKeyword;
    pub const COUNT: usize = Self::LAST_KEYWORD as usize + 1;

    pub const fn ordinal(self) -> usize {
        self as usize
    }

    pub const fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::WhiteSpace
                | Self::LineTerminator
                | Self::LineComment
                | Self::BlockComment
                | Self::Shebang
        )
    }

    pub const fn is_keyword(self) -> bool {
        self.ordinal() >= Self::FIRST_KEYWORD.ordinal()
            && self.ordinal() <= Self::LAST_KEYWORD.ordinal()
    }

    pub const fn is_literal(self) -> bool {
        matches!(
            self,
            Self::NumericLiteral
                | Self::BigIntLiteral
                | Self::StringLiteral
                | Self::RegularExpressionLiteral
                | Self::NoSubstitutionTemplate
                | Self::TrueKeyword
                | Self::FalseKeyword
                | Self::NullKeyword
        )
    }

    pub const fn has_textual_payload(self) -> bool {
        matches!(
            self,
            Self::Identifier
                | Self::PrivateIdentifier
                | Self::NumericLiteral
                | Self::BigIntLiteral
                | Self::StringLiteral
                | Self::RegularExpressionLiteral
                | Self::NoSubstitutionTemplate
                | Self::TemplateHead
                | Self::TemplateMiddle
                | Self::TemplateTail
                | Self::JsxText
                | Self::WhiteSpace
                | Self::LineTerminator
                | Self::LineComment
                | Self::BlockComment
                | Self::Shebang
        )
    }

    pub const fn is_assignment_operator(self) -> bool {
        matches!(
            self,
            Self::Equals
                | Self::PlusEquals
                | Self::MinusEquals
                | Self::StarEquals
                | Self::SlashEquals
                | Self::PercentEquals
                | Self::StarStarEquals
                | Self::ShiftLeftEquals
                | Self::ShiftRightEquals
                | Self::UnsignedShiftRightEquals
                | Self::AmpersandEquals
                | Self::BarEquals
                | Self::CaretEquals
                | Self::AmpersandAmpersandEquals
                | Self::BarBarEquals
                | Self::QuestionQuestionEquals
        )
    }

    pub const fn keyword_class(self) -> Option<KeywordClass> {
        match self {
            Self::FalseKeyword | Self::NullKeyword | Self::TrueKeyword => {
                Some(KeywordClass::Literal)
            }
            Self::ImplementsKeyword
            | Self::InterfaceKeyword
            | Self::LetKeyword
            | Self::PackageKeyword
            | Self::PrivateKeyword
            | Self::ProtectedKeyword
            | Self::PublicKeyword
            | Self::StaticKeyword
            | Self::YieldKeyword => Some(KeywordClass::StrictReserved),
            Self::AbstractKeyword
            | Self::AccessorKeyword
            | Self::AnyKeyword
            | Self::AsKeyword
            | Self::AssertsKeyword
            | Self::AsyncKeyword
            | Self::BigIntKeyword
            | Self::BooleanKeyword
            | Self::ConstructorKeyword
            | Self::DeclareKeyword
            | Self::FromKeyword
            | Self::GetKeyword
            | Self::GlobalKeyword
            | Self::InferKeyword
            | Self::IntrinsicKeyword
            | Self::IsKeyword
            | Self::KeyofKeyword
            | Self::ModuleKeyword
            | Self::NamespaceKeyword
            | Self::NeverKeyword
            | Self::NumberKeyword
            | Self::ObjectKeyword
            | Self::OfKeyword
            | Self::OutKeyword
            | Self::OverrideKeyword
            | Self::ReadonlyKeyword
            | Self::RequireKeyword
            | Self::SatisfiesKeyword
            | Self::SetKeyword
            | Self::StringKeyword
            | Self::SymbolKeyword
            | Self::TypeKeyword
            | Self::UndefinedKeyword
            | Self::UniqueKeyword
            | Self::UnknownKeyword
            | Self::UsingKeyword => Some(KeywordClass::Contextual),
            kind if kind.is_keyword() => Some(KeywordClass::AlwaysReserved),
            _ => None,
        }
    }

    pub const fn canonical_spelling(self) -> Option<&'static str> {
        match self {
            Self::LParen => Some("("),
            Self::RParen => Some(")"),
            Self::LBrace => Some("{"),
            Self::RBrace => Some("}"),
            Self::LBracket => Some("["),
            Self::RBracket => Some("]"),
            Self::Dot => Some("."),
            Self::DotDotDot => Some("..."),
            Self::Semicolon => Some(";"),
            Self::Comma => Some(","),
            Self::LessThan => Some("<"),
            Self::GreaterThan => Some(">"),
            Self::LessThanEquals => Some("<="),
            Self::GreaterThanEquals => Some(">="),
            Self::ShiftLeft => Some("<<"),
            Self::ShiftRight => Some(">>"),
            Self::UnsignedShiftRight => Some(">>>"),
            Self::Plus => Some("+"),
            Self::Minus => Some("-"),
            Self::Star => Some("*"),
            Self::Slash => Some("/"),
            Self::Percent => Some("%"),
            Self::StarStar => Some("**"),
            Self::Ampersand => Some("&"),
            Self::Bar => Some("|"),
            Self::Caret => Some("^"),
            Self::Bang => Some("!"),
            Self::Tilde => Some("~"),
            Self::Question => Some("?"),
            Self::QuestionDot => Some("?."),
            Self::QuestionQuestion => Some("??"),
            Self::Colon => Some(":"),
            Self::Equals => Some("="),
            Self::EqualsEquals => Some("=="),
            Self::BangEquals => Some("!="),
            Self::EqualsEqualsEquals => Some("==="),
            Self::BangEqualsEquals => Some("!=="),
            Self::PlusPlus => Some("++"),
            Self::MinusMinus => Some("--"),
            Self::Arrow => Some("=>"),
            Self::PlusEquals => Some("+="),
            Self::MinusEquals => Some("-="),
            Self::StarEquals => Some("*="),
            Self::SlashEquals => Some("/="),
            Self::PercentEquals => Some("%="),
            Self::StarStarEquals => Some("**="),
            Self::ShiftLeftEquals => Some("<<="),
            Self::ShiftRightEquals => Some(">>="),
            Self::UnsignedShiftRightEquals => Some(">>>="),
            Self::AmpersandEquals => Some("&="),
            Self::BarEquals => Some("|="),
            Self::CaretEquals => Some("^="),
            Self::AmpersandAmpersand => Some("&&"),
            Self::BarBar => Some("||"),
            Self::AmpersandAmpersandEquals => Some("&&="),
            Self::BarBarEquals => Some("||="),
            Self::QuestionQuestionEquals => Some("??="),
            Self::At => Some("@"),
            Self::Hash => Some("#"),
            Self::Backtick => Some("`"),
            Self::LessThanSlash => Some("</"),
            Self::SlashGreaterThan => Some("/>"),
            Self::AbstractKeyword => Some("abstract"),
            Self::AccessorKeyword => Some("accessor"),
            Self::AnyKeyword => Some("any"),
            Self::AsKeyword => Some("as"),
            Self::AssertsKeyword => Some("asserts"),
            Self::AsyncKeyword => Some("async"),
            Self::AwaitKeyword => Some("await"),
            Self::BigIntKeyword => Some("bigint"),
            Self::BooleanKeyword => Some("boolean"),
            Self::BreakKeyword => Some("break"),
            Self::CaseKeyword => Some("case"),
            Self::CatchKeyword => Some("catch"),
            Self::ClassKeyword => Some("class"),
            Self::ConstKeyword => Some("const"),
            Self::ConstructorKeyword => Some("constructor"),
            Self::ContinueKeyword => Some("continue"),
            Self::DebuggerKeyword => Some("debugger"),
            Self::DeclareKeyword => Some("declare"),
            Self::DefaultKeyword => Some("default"),
            Self::DeleteKeyword => Some("delete"),
            Self::DoKeyword => Some("do"),
            Self::ElseKeyword => Some("else"),
            Self::EnumKeyword => Some("enum"),
            Self::ExportKeyword => Some("export"),
            Self::ExtendsKeyword => Some("extends"),
            Self::FalseKeyword => Some("false"),
            Self::FinallyKeyword => Some("finally"),
            Self::ForKeyword => Some("for"),
            Self::FromKeyword => Some("from"),
            Self::FunctionKeyword => Some("function"),
            Self::GetKeyword => Some("get"),
            Self::GlobalKeyword => Some("global"),
            Self::IfKeyword => Some("if"),
            Self::ImplementsKeyword => Some("implements"),
            Self::ImportKeyword => Some("import"),
            Self::InKeyword => Some("in"),
            Self::InferKeyword => Some("infer"),
            Self::InstanceofKeyword => Some("instanceof"),
            Self::InterfaceKeyword => Some("interface"),
            Self::IntrinsicKeyword => Some("intrinsic"),
            Self::IsKeyword => Some("is"),
            Self::KeyofKeyword => Some("keyof"),
            Self::LetKeyword => Some("let"),
            Self::ModuleKeyword => Some("module"),
            Self::NamespaceKeyword => Some("namespace"),
            Self::NeverKeyword => Some("never"),
            Self::NewKeyword => Some("new"),
            Self::NullKeyword => Some("null"),
            Self::NumberKeyword => Some("number"),
            Self::ObjectKeyword => Some("object"),
            Self::OfKeyword => Some("of"),
            Self::OutKeyword => Some("out"),
            Self::OverrideKeyword => Some("override"),
            Self::PackageKeyword => Some("package"),
            Self::PrivateKeyword => Some("private"),
            Self::ProtectedKeyword => Some("protected"),
            Self::PublicKeyword => Some("public"),
            Self::ReadonlyKeyword => Some("readonly"),
            Self::RequireKeyword => Some("require"),
            Self::ReturnKeyword => Some("return"),
            Self::SatisfiesKeyword => Some("satisfies"),
            Self::SetKeyword => Some("set"),
            Self::StaticKeyword => Some("static"),
            Self::StringKeyword => Some("string"),
            Self::SuperKeyword => Some("super"),
            Self::SwitchKeyword => Some("switch"),
            Self::SymbolKeyword => Some("symbol"),
            Self::ThisKeyword => Some("this"),
            Self::ThrowKeyword => Some("throw"),
            Self::TrueKeyword => Some("true"),
            Self::TryKeyword => Some("try"),
            Self::TypeKeyword => Some("type"),
            Self::TypeofKeyword => Some("typeof"),
            Self::UndefinedKeyword => Some("undefined"),
            Self::UniqueKeyword => Some("unique"),
            Self::UnknownKeyword => Some("unknown"),
            Self::UsingKeyword => Some("using"),
            Self::VarKeyword => Some("var"),
            Self::VoidKeyword => Some("void"),
            Self::WhileKeyword => Some("while"),
            Self::WithKeyword => Some("with"),
            Self::YieldKeyword => Some("yield"),
            _ => None,
        }
    }

    pub fn lookup_keyword(text: &str) -> Option<Self> {
        match text {
            "abstract" => Some(Self::AbstractKeyword),
            "accessor" => Some(Self::AccessorKeyword),
            "any" => Some(Self::AnyKeyword),
            "as" => Some(Self::AsKeyword),
            "asserts" => Some(Self::AssertsKeyword),
            "async" => Some(Self::AsyncKeyword),
            "await" => Some(Self::AwaitKeyword),
            "bigint" => Some(Self::BigIntKeyword),
            "boolean" => Some(Self::BooleanKeyword),
            "break" => Some(Self::BreakKeyword),
            "case" => Some(Self::CaseKeyword),
            "catch" => Some(Self::CatchKeyword),
            "class" => Some(Self::ClassKeyword),
            "const" => Some(Self::ConstKeyword),
            "constructor" => Some(Self::ConstructorKeyword),
            "continue" => Some(Self::ContinueKeyword),
            "debugger" => Some(Self::DebuggerKeyword),
            "declare" => Some(Self::DeclareKeyword),
            "default" => Some(Self::DefaultKeyword),
            "delete" => Some(Self::DeleteKeyword),
            "do" => Some(Self::DoKeyword),
            "else" => Some(Self::ElseKeyword),
            "enum" => Some(Self::EnumKeyword),
            "export" => Some(Self::ExportKeyword),
            "extends" => Some(Self::ExtendsKeyword),
            "false" => Some(Self::FalseKeyword),
            "finally" => Some(Self::FinallyKeyword),
            "for" => Some(Self::ForKeyword),
            "from" => Some(Self::FromKeyword),
            "function" => Some(Self::FunctionKeyword),
            "get" => Some(Self::GetKeyword),
            "global" => Some(Self::GlobalKeyword),
            "if" => Some(Self::IfKeyword),
            "implements" => Some(Self::ImplementsKeyword),
            "import" => Some(Self::ImportKeyword),
            "in" => Some(Self::InKeyword),
            "infer" => Some(Self::InferKeyword),
            "instanceof" => Some(Self::InstanceofKeyword),
            "interface" => Some(Self::InterfaceKeyword),
            "intrinsic" => Some(Self::IntrinsicKeyword),
            "is" => Some(Self::IsKeyword),
            "keyof" => Some(Self::KeyofKeyword),
            "let" => Some(Self::LetKeyword),
            "module" => Some(Self::ModuleKeyword),
            "namespace" => Some(Self::NamespaceKeyword),
            "never" => Some(Self::NeverKeyword),
            "new" => Some(Self::NewKeyword),
            "null" => Some(Self::NullKeyword),
            "number" => Some(Self::NumberKeyword),
            "object" => Some(Self::ObjectKeyword),
            "of" => Some(Self::OfKeyword),
            "out" => Some(Self::OutKeyword),
            "override" => Some(Self::OverrideKeyword),
            "package" => Some(Self::PackageKeyword),
            "private" => Some(Self::PrivateKeyword),
            "protected" => Some(Self::ProtectedKeyword),
            "public" => Some(Self::PublicKeyword),
            "readonly" => Some(Self::ReadonlyKeyword),
            "require" => Some(Self::RequireKeyword),
            "return" => Some(Self::ReturnKeyword),
            "satisfies" => Some(Self::SatisfiesKeyword),
            "set" => Some(Self::SetKeyword),
            "static" => Some(Self::StaticKeyword),
            "string" => Some(Self::StringKeyword),
            "super" => Some(Self::SuperKeyword),
            "switch" => Some(Self::SwitchKeyword),
            "symbol" => Some(Self::SymbolKeyword),
            "this" => Some(Self::ThisKeyword),
            "throw" => Some(Self::ThrowKeyword),
            "true" => Some(Self::TrueKeyword),
            "try" => Some(Self::TryKeyword),
            "type" => Some(Self::TypeKeyword),
            "typeof" => Some(Self::TypeofKeyword),
            "undefined" => Some(Self::UndefinedKeyword),
            "unique" => Some(Self::UniqueKeyword),
            "unknown" => Some(Self::UnknownKeyword),
            "using" => Some(Self::UsingKeyword),
            "var" => Some(Self::VarKeyword),
            "void" => Some(Self::VoidKeyword),
            "while" => Some(Self::WhileKeyword),
            "with" => Some(Self::WithKeyword),
            "yield" => Some(Self::YieldKeyword),
            _ => None,
        }
    }

    pub fn lookup_punctuator(text: &str) -> Option<Self> {
        match text {
            "(" => Some(Self::LParen),
            ")" => Some(Self::RParen),
            "{" => Some(Self::LBrace),
            "}" => Some(Self::RBrace),
            "[" => Some(Self::LBracket),
            "]" => Some(Self::RBracket),
            "." => Some(Self::Dot),
            "..." => Some(Self::DotDotDot),
            ";" => Some(Self::Semicolon),
            "," => Some(Self::Comma),
            "<" => Some(Self::LessThan),
            ">" => Some(Self::GreaterThan),
            "<=" => Some(Self::LessThanEquals),
            ">=" => Some(Self::GreaterThanEquals),
            "<<" => Some(Self::ShiftLeft),
            ">>" => Some(Self::ShiftRight),
            ">>>" => Some(Self::UnsignedShiftRight),
            "+" => Some(Self::Plus),
            "-" => Some(Self::Minus),
            "*" => Some(Self::Star),
            "/" => Some(Self::Slash),
            "%" => Some(Self::Percent),
            "**" => Some(Self::StarStar),
            "&" => Some(Self::Ampersand),
            "|" => Some(Self::Bar),
            "^" => Some(Self::Caret),
            "!" => Some(Self::Bang),
            "~" => Some(Self::Tilde),
            "?" => Some(Self::Question),
            "?." => Some(Self::QuestionDot),
            "??" => Some(Self::QuestionQuestion),
            ":" => Some(Self::Colon),
            "=" => Some(Self::Equals),
            "==" => Some(Self::EqualsEquals),
            "!=" => Some(Self::BangEquals),
            "===" => Some(Self::EqualsEqualsEquals),
            "!==" => Some(Self::BangEqualsEquals),
            "++" => Some(Self::PlusPlus),
            "--" => Some(Self::MinusMinus),
            "=>" => Some(Self::Arrow),
            "+=" => Some(Self::PlusEquals),
            "-=" => Some(Self::MinusEquals),
            "*=" => Some(Self::StarEquals),
            "/=" => Some(Self::SlashEquals),
            "%=" => Some(Self::PercentEquals),
            "**=" => Some(Self::StarStarEquals),
            "<<=" => Some(Self::ShiftLeftEquals),
            ">>=" => Some(Self::ShiftRightEquals),
            ">>>=" => Some(Self::UnsignedShiftRightEquals),
            "&=" => Some(Self::AmpersandEquals),
            "|=" => Some(Self::BarEquals),
            "^=" => Some(Self::CaretEquals),
            "&&" => Some(Self::AmpersandAmpersand),
            "||" => Some(Self::BarBar),
            "&&=" => Some(Self::AmpersandAmpersandEquals),
            "||=" => Some(Self::BarBarEquals),
            "??=" => Some(Self::QuestionQuestionEquals),
            "@" => Some(Self::At),
            "#" => Some(Self::Hash),
            "`" => Some(Self::Backtick),
            "</" => Some(Self::LessThanSlash),
            "/>" => Some(Self::SlashGreaterThan),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenFlags {
    pub escaped_keyword: bool,
    pub preceded_by_line_terminator: bool,
    pub unterminated: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LexedToken {
    pub kind: TokenKind,
    pub span: TextSpan,
    pub flags: TokenFlags,
}

impl LexedToken {
    pub const fn new(kind: TokenKind, span: TextSpan) -> Self {
        Self {
            kind,
            span,
            flags: TokenFlags {
                escaped_keyword: false,
                preceded_by_line_terminator: false,
                unterminated: false,
            },
        }
    }

    pub const fn with_flags(mut self, flags: TokenFlags) -> Self {
        self.flags = flags;
        self
    }

    pub const fn is_trivia(self) -> bool {
        self.kind.is_trivia()
    }

    pub fn text<'a>(self, source: &'a SourceText) -> Option<&'a str> {
        source.text_for_span(self.span)
    }
}

const TOKEN_SET_WORDS: usize = TokenKind::COUNT.div_ceil(64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TokenSet {
    words: [u64; TOKEN_SET_WORDS],
}

impl TokenSet {
    pub const fn empty() -> Self {
        Self {
            words: [0; TOKEN_SET_WORDS],
        }
    }

    pub fn singleton(kind: TokenKind) -> Self {
        let mut set = Self::empty();
        set.insert(kind);
        set
    }

    pub fn from_slice(kinds: &[TokenKind]) -> Self {
        let mut set = Self::empty();
        for kind in kinds {
            set.insert(*kind);
        }
        set
    }

    pub fn insert(&mut self, kind: TokenKind) {
        let index = kind.ordinal() / 64;
        let bit = kind.ordinal() % 64;
        self.words[index] |= 1u64 << bit;
    }

    pub const fn contains(self, kind: TokenKind) -> bool {
        let index = kind.ordinal() / 64;
        let bit = kind.ordinal() % 64;
        (self.words[index] & (1u64 << bit)) != 0
    }

    pub fn union(mut self, other: Self) -> Self {
        let mut index = 0;
        while index < TOKEN_SET_WORDS {
            self.words[index] |= other.words[index];
            index += 1;
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DecoratorMode, FutureSyntaxPolicy, JsxMode, KeywordClass, LanguageMode, ParseGoal,
        ParseOptions, ParseOptionsError, TokenKind, TokenSet,
    };
    use crate::frontend::{FileId, LexedToken, SourceText, TextOffset};

    #[test]
    fn function_constructor_parse_goal_rejects_typescript_and_jsx() {
        let ts = ParseOptions::new(
            ParseGoal::FunctionConstructor,
            LanguageMode::TypeScript,
            JsxMode::Disabled,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::StableOnly,
        );
        assert_eq!(
            ts.validate().unwrap_err(),
            ParseOptionsError::FunctionConstructorRequiresJavaScript
        );

        let jsx = ParseOptions::new(
            ParseGoal::FunctionConstructor,
            LanguageMode::JavaScript,
            JsxMode::Enabled,
            DecoratorMode::Disabled,
            FutureSyntaxPolicy::StableOnly,
        );
        assert_eq!(
            jsx.validate().unwrap_err(),
            ParseOptionsError::FunctionConstructorDisallowsJsx
        );
    }

    #[test]
    fn module_options_enable_module_only_semantics() {
        let options = ParseOptions::typescript(ParseGoal::Module, JsxMode::Enabled)
            .validate()
            .unwrap();

        assert!(options.supports_type_syntax());
        assert!(options.supports_jsx());
        assert!(options.implies_strict_mode());
        assert!(options.allows_top_level_await());
        assert!(options.allows_import_meta());
        assert!(options.allows_ambient_context());
    }

    #[test]
    fn decorator_modes_enforce_language_and_future_syntax_policy() {
        let legacy = ParseOptions::new(
            ParseGoal::Script,
            LanguageMode::JavaScript,
            JsxMode::Disabled,
            DecoratorMode::TypeScriptLegacy,
            FutureSyntaxPolicy::StableOnly,
        );
        assert_eq!(
            legacy.validate().unwrap_err(),
            ParseOptionsError::LegacyDecoratorsRequireTypeScript
        );

        let stage3 = ParseOptions::new(
            ParseGoal::Module,
            LanguageMode::JavaScript,
            JsxMode::Disabled,
            DecoratorMode::EcmaStage3,
            FutureSyntaxPolicy::StableOnly,
        );
        assert_eq!(
            stage3.validate().unwrap_err(),
            ParseOptionsError::EcmaDecoratorsRequireStage3Syntax
        );
    }

    #[test]
    fn keyword_lookup_distinguishes_reserved_and_contextual_sets() {
        assert_eq!(
            TokenKind::lookup_keyword("class"),
            Some(TokenKind::ClassKeyword)
        );
        assert_eq!(
            TokenKind::ClassKeyword.keyword_class(),
            Some(KeywordClass::AlwaysReserved)
        );
        assert_eq!(
            TokenKind::lookup_keyword("readonly"),
            Some(TokenKind::ReadonlyKeyword)
        );
        assert_eq!(
            TokenKind::ReadonlyKeyword.keyword_class(),
            Some(KeywordClass::Contextual)
        );
        assert_eq!(
            TokenKind::lookup_keyword("yield"),
            Some(TokenKind::YieldKeyword)
        );
        assert_eq!(
            TokenKind::YieldKeyword.keyword_class(),
            Some(KeywordClass::StrictReserved)
        );
        assert_eq!(TokenKind::lookup_keyword("banana"), None);
    }

    #[test]
    fn punctuator_lookup_handles_longest_tokens() {
        assert_eq!(
            TokenKind::lookup_punctuator("??="),
            Some(TokenKind::QuestionQuestionEquals)
        );
        assert_eq!(
            TokenKind::lookup_punctuator(">>>="),
            Some(TokenKind::UnsignedShiftRightEquals)
        );
        assert_eq!(
            TokenKind::lookup_punctuator("</"),
            Some(TokenKind::LessThanSlash)
        );
    }

    #[test]
    fn token_set_tracks_membership() {
        let set = TokenSet::from_slice(&[
            TokenKind::Identifier,
            TokenKind::FunctionKeyword,
            TokenKind::ClassKeyword,
        ])
        .union(TokenSet::singleton(TokenKind::At));

        assert!(set.contains(TokenKind::Identifier));
        assert!(set.contains(TokenKind::At));
        assert!(!set.contains(TokenKind::ReturnKeyword));
    }

    #[test]
    fn lexed_tokens_slice_back_into_source_text() {
        let source = SourceText::new(FileId::new(11), "readonly value");
        let span = source.span(0, 8).unwrap();
        let token = LexedToken::new(TokenKind::ReadonlyKeyword, span);
        assert_eq!(token.text(&source), Some("readonly"));

        let identifier = LexedToken::new(
            TokenKind::Identifier,
            source
                .span(TextOffset::new(9).raw(), TextOffset::new(14).raw())
                .unwrap(),
        );
        assert_eq!(identifier.text(&source), Some("value"));
    }
}
