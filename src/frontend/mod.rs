pub mod ambient;
pub mod binder;
pub mod checker;
pub mod lexer;
mod node_util;
pub mod parser;
pub mod source;
pub mod syntax;
pub mod tree;
pub mod tsconfig;

pub use ambient::{
    AmbientDeclarationLoadError, AmbientDeclarationLoadStage,
    load_prepared_ambient_declarations_for_project_graph,
    load_prepared_ambient_declarations_for_tsconfig,
};
pub use binder::{
    BindDiagnostic, BoundSource, Declaration, DeclarationId, DeclarationKind, ExportEntry,
    ExportEntryKind, ImportEntry, ImportEntryKind, Scope, ScopeId, ScopeKind, Symbol, SymbolId,
    SymbolSpaces, bind_parsed_source,
};
pub use checker::{
    AmbientDeclarationError, AmbientDeclarationSource, AmbientDeclarationStage, CheckDiagnostic,
    CheckedBoundsCheckEvidence, CheckedBoundsCheckEvidenceKind, CheckedCallTargetEvidence,
    CheckedCallTargetEvidenceKind, CheckedCallTargetLowering, CheckedMemberSlotEvidence,
    CheckedMemberSlotEvidenceKind, CheckedReference, CheckedSource,
    CheckedSourceArrayRepresentationEvidence, CheckedSourceArrayRepresentationKind,
    CheckedSpecializationEvidence, CheckedType, IndexedLengthMetadataKind,
    PreparedAmbientDeclarations, ReceiverMethodProofKind, ReceiverMethodSlotGuard,
    ReceiverMethodSlotGuardKind, ReceiverPropertyProofKind,
    ReceiverSlotGuardRequirement, ReceiverSlotVersionGuard, TrackedTypeSet, check_parsed_source,
    lower_checked_call_target_evidence, lower_checked_specialization_evidence,
    prepare_ambient_declarations,
};
pub use lexer::{JsxLexMode, LexError, LexErrorKind, LexedSource, Lexer, TokenCursor, lex_source};
pub use parser::{ParseDiagnostic, ParsedSource, parse_source};
pub use source::{FileId, LineColumn, SourceText, SourceTextError, TextOffset, TextSpan};
pub use syntax::{
    DecoratorMode, FutureSyntaxPolicy, JsxMode, KeywordClass, LanguageMode, LexedToken, ParseGoal,
    ParseOptions, ParseOptionsError, TokenFlags, TokenKind, TokenSet,
};
pub use tree::{GreenElement, GreenNode, GreenToken, ParseEvent, SyntaxNodeKind};
pub use tsconfig::{
    TsCompilerOptions, TsConfig, TsConfigDiagnostic, TsConfigDiagnosticSeverity, TsConfigJsxMode,
    TsConfigLoadError, TsConfigModuleDetection, TsConfigModuleResolution, TsProjectGraph,
    TsProjectGraphProject, TsProjectReference, load_ts_project_graph, load_tsconfig,
    parse_tsconfig_text,
};
