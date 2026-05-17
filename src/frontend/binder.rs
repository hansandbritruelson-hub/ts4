use std::collections::BTreeMap;

use super::node_util::{
    direct_child_nodes, first_direct_significant_token, token_span, token_text,
};
use super::parser::ParsedSource;
use super::source::{SourceText, TextOffset, TextSpan};
use super::syntax::TokenKind;
use super::tree::{GreenElement, GreenNode, SyntaxNodeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ScopeId(usize);

impl ScopeId {
    pub const fn new(raw: usize) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SymbolId(usize);

impl SymbolId {
    pub const fn new(raw: usize) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeclarationId(usize);

impl DeclarationId {
    pub const fn new(raw: usize) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> usize {
        self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    Script,
    Module,
    FunctionConstructor,
    Function,
    Block,
    Catch,
    Class,
    Namespace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclarationKind {
    Var,
    Let,
    Const,
    Function,
    Class,
    Parameter,
    CatchParameter,
    Import,
    ImportEquals,
    Namespace,
    Enum,
    Interface,
    TypeAlias,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SymbolSpaces(u8);

impl SymbolSpaces {
    pub const VALUE: Self = Self(1 << 0);
    pub const TYPE: Self = Self(1 << 1);
    pub const NAMESPACE: Self = Self(1 << 2);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn intersects(self, other: Self) -> bool {
        (self.0 & other.0) != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub kind: ScopeKind,
    pub span: TextSpan,
    pub parent: Option<ScopeId>,
    pub children: Vec<ScopeId>,
    pub symbols: Vec<SymbolId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    pub scope: ScopeId,
    pub spaces: SymbolSpaces,
    pub declarations: Vec<DeclarationId>,
    pub namespace_scope: Option<ScopeId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub name_span: TextSpan,
    pub kind: DeclarationKind,
    pub scope: ScopeId,
    pub symbol: SymbolId,
    pub exported: bool,
    pub default_export: bool,
    pub type_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportEntryKind {
    Default,
    Named,
    Namespace,
    Equals,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntry {
    pub scope: ScopeId,
    pub local_symbol: SymbolId,
    pub kind: ImportEntryKind,
    pub imported_name: Option<String>,
    pub module_specifier: Option<String>,
    pub target: Option<String>,
    pub type_only: bool,
    pub span: TextSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportEntryKind {
    Local,
    ReExport,
    NamespaceReExport,
    StarReExport,
    Default,
    ExportEquals,
    AsNamespace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportEntry {
    pub scope: ScopeId,
    pub kind: ExportEntryKind,
    pub exported_name: String,
    pub local_name: Option<String>,
    pub local_symbol: Option<SymbolId>,
    pub module_specifier: Option<String>,
    pub type_only: bool,
    pub span: TextSpan,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindDiagnostic {
    pub span: TextSpan,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AmbientBinding {
    pub name: String,
    pub kind: DeclarationKind,
    pub type_only: bool,
    pub placement: AmbientBindingPlacement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AmbientBindingPlacement {
    ParentScope,
    RootScope,
}

impl AmbientBinding {
    pub(crate) fn new(name: impl Into<String>, kind: DeclarationKind, type_only: bool) -> Self {
        Self {
            name: name.into(),
            kind,
            type_only,
            placement: AmbientBindingPlacement::ParentScope,
        }
    }

    pub(crate) fn in_root_scope(
        name: impl Into<String>,
        kind: DeclarationKind,
        type_only: bool,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            type_only,
            placement: AmbientBindingPlacement::RootScope,
        }
    }
}

fn builtin_ambient_bindings() -> Vec<AmbientBinding> {
    vec![
        AmbientBinding::new("VThread", DeclarationKind::Class, false),
        AmbientBinding::new("Promise", DeclarationKind::Class, false),
        AmbientBinding::new("Function", DeclarationKind::Class, false),
        AmbientBinding::new("ArrayBuffer", DeclarationKind::Class, false),
        AmbientBinding::new("DataView", DeclarationKind::Class, false),
        AmbientBinding::new("Int8Array", DeclarationKind::Class, false),
        AmbientBinding::new("Uint8Array", DeclarationKind::Class, false),
        AmbientBinding::new("Uint8ClampedArray", DeclarationKind::Class, false),
        AmbientBinding::new("Int16Array", DeclarationKind::Class, false),
        AmbientBinding::new("Uint16Array", DeclarationKind::Class, false),
        AmbientBinding::new("Int32Array", DeclarationKind::Class, false),
        AmbientBinding::new("Uint32Array", DeclarationKind::Class, false),
        AmbientBinding::new("Float32Array", DeclarationKind::Class, false),
        AmbientBinding::new("Float64Array", DeclarationKind::Class, false),
        AmbientBinding::new("BigInt64Array", DeclarationKind::Class, false),
        AmbientBinding::new("BigUint64Array", DeclarationKind::Class, false),
        AmbientBinding::new("eval", DeclarationKind::Const, false),
        AmbientBinding::new("console", DeclarationKind::Const, false),
        AmbientBinding::in_root_scope("require", DeclarationKind::Const, false),
        AmbientBinding::in_root_scope("process", DeclarationKind::Const, false),
        AmbientBinding::new("Object", DeclarationKind::Const, false),
        AmbientBinding::new("Reflect", DeclarationKind::Const, false),
    ]
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundSource {
    pub root_scope: ScopeId,
    pub scopes: Vec<Scope>,
    pub symbols: Vec<Symbol>,
    pub declarations: Vec<Declaration>,
    pub imports: Vec<ImportEntry>,
    pub exports: Vec<ExportEntry>,
    pub diagnostics: Vec<BindDiagnostic>,
}

impl BoundSource {
    pub fn scope(&self, scope: ScopeId) -> &Scope {
        &self.scopes[scope.raw()]
    }

    pub fn symbol(&self, symbol: SymbolId) -> &Symbol {
        &self.symbols[symbol.raw()]
    }

    pub fn declaration(&self, declaration: DeclarationId) -> &Declaration {
        &self.declarations[declaration.raw()]
    }

    pub fn lookup_symbol(&self, scope: ScopeId, name: &str) -> Option<SymbolId> {
        self.scope(scope)
            .symbols
            .iter()
            .copied()
            .find(|symbol_id| self.symbol(*symbol_id).name == name)
    }

    pub fn resolve_symbol(&self, mut scope: ScopeId, name: &str) -> Option<SymbolId> {
        loop {
            if let Some(symbol_id) = self.lookup_symbol(scope, name) {
                return Some(symbol_id);
            }
            scope = self.scope(scope).parent?;
        }
    }
}

pub fn bind_parsed_source(source: &SourceText, parsed: &ParsedSource) -> BoundSource {
    Binder::new(source, parsed).bind()
}

pub(crate) fn bind_parsed_source_with_ambient_bindings(
    source: &SourceText,
    parsed: &ParsedSource,
    ambient_bindings: &[AmbientBinding],
) -> BoundSource {
    Binder::new_with_ambient_bindings(source, parsed, ambient_bindings).bind()
}

#[derive(Clone, Debug, Default)]
struct BindingResult {
    symbols: Vec<SymbolId>,
    declarations: Vec<DeclarationId>,
}

impl BindingResult {
    fn push(&mut self, symbol: SymbolId, declaration: DeclarationId) {
        self.symbols.push(symbol);
        self.declarations.push(declaration);
    }
}

#[derive(Clone, Debug)]
struct NameRef {
    text: String,
    span: TextSpan,
}

struct Binder<'a> {
    source: &'a SourceText,
    parsed: &'a ParsedSource,
    bound: BoundSource,
    scope_stack: Vec<ScopeId>,
    var_scope_stack: Vec<ScopeId>,
    scope_symbols: Vec<BTreeMap<String, SymbolId>>,
}

impl<'a> Binder<'a> {
    fn new(source: &'a SourceText, parsed: &'a ParsedSource) -> Self {
        Self::new_with_ambient_bindings(source, parsed, &[])
    }

    fn new_with_ambient_bindings(
        source: &'a SourceText,
        parsed: &'a ParsedSource,
        ambient_bindings: &[AmbientBinding],
    ) -> Self {
        let mut merged_ambient_bindings = builtin_ambient_bindings();
        merged_ambient_bindings.extend(ambient_bindings.iter().cloned());
        let root_kind = match parsed.root.kind() {
            SyntaxNodeKind::Module => ScopeKind::Module,
            SyntaxNodeKind::FunctionConstructorBody => ScopeKind::FunctionConstructor,
            _ => ScopeKind::Script,
        };
        if merged_ambient_bindings.is_empty() {
            let root_scope = ScopeId::new(0);
            return Self {
                source,
                parsed,
                bound: BoundSource {
                    root_scope,
                    scopes: vec![Scope {
                        kind: root_kind,
                        span: parsed.root.span(),
                        parent: None,
                        children: Vec::new(),
                        symbols: Vec::new(),
                    }],
                    symbols: Vec::new(),
                    declarations: Vec::new(),
                    imports: Vec::new(),
                    exports: Vec::new(),
                    diagnostics: Vec::new(),
                },
                scope_stack: vec![root_scope],
                var_scope_stack: vec![root_scope],
                scope_symbols: vec![BTreeMap::new()],
            };
        }

        let ambient_scope = ScopeId::new(0);
        let root_scope = ScopeId::new(1);
        let synthetic_span = TextSpan::empty(TextOffset::new(0));
        let mut binder = Self {
            source,
            parsed,
            bound: BoundSource {
                root_scope,
                scopes: vec![
                    Scope {
                        kind: ScopeKind::Block,
                        span: synthetic_span,
                        parent: None,
                        children: vec![root_scope],
                        symbols: Vec::new(),
                    },
                    Scope {
                        kind: root_kind,
                        span: parsed.root.span(),
                        parent: Some(ambient_scope),
                        children: Vec::new(),
                        symbols: Vec::new(),
                    },
                ],
                symbols: Vec::new(),
                declarations: Vec::new(),
                imports: Vec::new(),
                exports: Vec::new(),
                diagnostics: Vec::new(),
            },
            scope_stack: vec![root_scope],
            var_scope_stack: vec![root_scope],
            scope_symbols: vec![BTreeMap::new(), BTreeMap::new()],
        };
        for binding in &merged_ambient_bindings {
            let name = NameRef {
                text: binding.name.clone(),
                span: synthetic_span,
            };
            let scope = match binding.placement {
                AmbientBindingPlacement::ParentScope => ambient_scope,
                AmbientBindingPlacement::RootScope => root_scope,
            };
            binder.declare_symbol(scope, &name, binding.kind, binding.type_only);
        }
        binder
    }

    fn bind(mut self) -> BoundSource {
        self.bind_root();
        self.bound
    }

    fn bind_root(&mut self) {
        for child in direct_child_nodes(self.parsed.root.as_ref()) {
            self.bind_item(child);
        }
    }

    fn bind_item(&mut self, node: &GreenNode) -> BindingResult {
        match node.kind() {
            SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::VariableDeclarationList => self.bind_variable_declaration_list(node),
            SyntaxNodeKind::FunctionDeclaration => self.bind_function_declaration(node),
            SyntaxNodeKind::FunctionExpression => {
                self.bind_function_expression(node);
                BindingResult::default()
            }
            SyntaxNodeKind::ArrowFunctionExpression => {
                self.bind_arrow_function_expression(node);
                BindingResult::default()
            }
            SyntaxNodeKind::ClassDeclaration => self.bind_class_declaration(node),
            SyntaxNodeKind::ClassExpression => {
                self.bind_class_expression(node);
                BindingResult::default()
            }
            SyntaxNodeKind::ImportDeclaration => self.bind_import_declaration(node),
            SyntaxNodeKind::ImportEqualsDeclaration => self.bind_import_equals_declaration(node),
            SyntaxNodeKind::ExportDeclaration | SyntaxNodeKind::ExportAssignment => {
                self.bind_export_declaration(node);
                BindingResult::default()
            }
            SyntaxNodeKind::InterfaceDeclaration => self.bind_named_declaration(
                node,
                DeclarationKind::Interface,
                self.current_scope(),
                true,
            ),
            SyntaxNodeKind::TypeAliasDeclaration => self.bind_named_declaration(
                node,
                DeclarationKind::TypeAlias,
                self.current_scope(),
                true,
            ),
            SyntaxNodeKind::EnumDeclaration => self.bind_named_declaration(
                node,
                DeclarationKind::Enum,
                self.current_scope(),
                false,
            ),
            SyntaxNodeKind::NamespaceDeclaration => self.bind_namespace_declaration(node),
            SyntaxNodeKind::BlockStatement => {
                self.bind_block_statement(node);
                BindingResult::default()
            }
            SyntaxNodeKind::CatchClause => {
                self.bind_catch_clause(node);
                BindingResult::default()
            }
            SyntaxNodeKind::MethodDeclaration
            | SyntaxNodeKind::AccessorDeclaration
            | SyntaxNodeKind::ConstructorDeclaration => {
                self.bind_function_like_member(node);
                BindingResult::default()
            }
            _ => {
                self.bind_children(node);
                BindingResult::default()
            }
        }
    }

    fn bind_children(&mut self, node: &GreenNode) {
        for child in direct_child_nodes(node) {
            self.bind_item(child);
        }
    }

    fn bind_variable_declaration_list(&mut self, node: &GreenNode) -> BindingResult {
        if matches!(
            node.kind(),
            SyntaxNodeKind::VariableStatement | SyntaxNodeKind::UsingDeclaration
        ) {
            if let Some(list) = direct_child_nodes(node)
                .find(|child| child.kind() == SyntaxNodeKind::VariableDeclarationList)
            {
                return self.bind_variable_declaration_list(list);
            }
            return BindingResult::default();
        }
        let kind = variable_declaration_kind(self.source, node);
        let declaration_scope = if matches!(kind, DeclarationKind::Var) {
            self.current_var_scope()
        } else {
            self.current_scope()
        };
        let mut result = BindingResult::default();
        for declaration in direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::VariableDeclaration)
        {
            if let Some(target) = direct_child_nodes(declaration).find(is_binding_target_kind) {
                let mut names = Vec::new();
                self.collect_binding_names(target, &mut names);
                for name in names {
                    let (symbol, declaration_id) =
                        self.declare_symbol(declaration_scope, &name, kind, false);
                    result.push(symbol, declaration_id);
                }
            }
            self.bind_children(declaration);
        }
        result
    }

    fn bind_function_declaration(&mut self, node: &GreenNode) -> BindingResult {
        let mut result = BindingResult::default();
        let name = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child));
        if let Some(ref name) = name {
            let (symbol, declaration) = self.declare_symbol(
                self.current_scope(),
                &name,
                DeclarationKind::Function,
                false,
            );
            result.push(symbol, declaration);
        }
        self.bind_function_scope(node, name.as_ref(), false);
        result
    }

    fn bind_function_expression(&mut self, node: &GreenNode) {
        let name = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child));
        self.bind_function_scope(node, name.as_ref(), true);
    }

    fn bind_arrow_function_expression(&mut self, node: &GreenNode) {
        self.with_child_scope(
            ScopeKind::Function,
            node.span(),
            true,
            |binder, function_scope| {
                binder.bind_parameter_lists(node, function_scope);
                binder.bind_function_bodies(node, function_scope);
            },
        );
    }

    fn bind_function_scope(
        &mut self,
        node: &GreenNode,
        name: Option<&NameRef>,
        bind_name_inside_scope: bool,
    ) {
        self.with_child_scope(
            ScopeKind::Function,
            node.span(),
            true,
            |binder, function_scope| {
                if bind_name_inside_scope {
                    if let Some(name) = name {
                        binder.declare_symbol(
                            function_scope,
                            name,
                            DeclarationKind::Function,
                            false,
                        );
                    }
                }
                binder.bind_parameter_lists(node, function_scope);
                binder.bind_function_bodies(node, function_scope);
            },
        );
    }

    fn bind_parameter_lists(&mut self, node: &GreenNode, function_scope: ScopeId) {
        for parameter_list in
            direct_child_nodes(node).filter(|child| child.kind() == SyntaxNodeKind::ParameterList)
        {
            for parameter in direct_child_nodes(parameter_list)
                .filter(|child| child.kind() == SyntaxNodeKind::Parameter)
            {
                self.bind_parameter(parameter, function_scope);
            }
        }
    }

    fn bind_parameter(&mut self, parameter: &GreenNode, function_scope: ScopeId) {
        if let Some(target) = direct_child_nodes(parameter).find(is_binding_target_kind) {
            let mut names = Vec::new();
            self.collect_binding_names(target, &mut names);
            for name in names {
                self.declare_symbol(function_scope, &name, DeclarationKind::Parameter, false);
            }
        }
        self.bind_children(parameter);
    }

    fn bind_function_bodies(&mut self, node: &GreenNode, _function_scope: ScopeId) {
        for child in direct_child_nodes(node) {
            match child.kind() {
                SyntaxNodeKind::BlockStatement => {
                    self.bind_block_contents(child);
                }
                SyntaxNodeKind::ParameterList
                | SyntaxNodeKind::BindingIdentifier
                | SyntaxNodeKind::TypeAnnotation => {}
                _ => {
                    self.bind_item(child);
                }
            }
        }
    }

    fn bind_class_declaration(&mut self, node: &GreenNode) -> BindingResult {
        let mut result = BindingResult::default();
        let name = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child));
        if let Some(ref name) = name {
            let (symbol, declaration) =
                self.declare_symbol(self.current_scope(), &name, DeclarationKind::Class, false);
            result.push(symbol, declaration);
        }
        self.bind_class_scope(node, name.as_ref(), false);
        result
    }

    fn bind_class_expression(&mut self, node: &GreenNode) {
        let name = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child));
        self.bind_class_scope(node, name.as_ref(), true);
    }

    fn bind_class_scope(
        &mut self,
        node: &GreenNode,
        name: Option<&NameRef>,
        bind_name_inside_scope: bool,
    ) {
        self.with_child_scope(
            ScopeKind::Class,
            node.span(),
            false,
            |binder, class_scope| {
                if bind_name_inside_scope {
                    if let Some(name) = name {
                        binder.declare_symbol(class_scope, name, DeclarationKind::Class, false);
                    }
                }
                for class_body in direct_child_nodes(node)
                    .filter(|child| child.kind() == SyntaxNodeKind::ClassBody)
                {
                    binder.bind_children(class_body);
                }
            },
        );
    }

    fn bind_function_like_member(&mut self, node: &GreenNode) {
        self.with_child_scope(
            ScopeKind::Function,
            node.span(),
            true,
            |binder, function_scope| {
                binder.bind_parameter_lists(node, function_scope);
                binder.bind_function_bodies(node, function_scope);
            },
        );
    }

    fn bind_import_declaration(&mut self, node: &GreenNode) -> BindingResult {
        let mut result = BindingResult::default();
        let declaration_type_only = import_declaration_type_only(node);
        let module_specifier = extract_module_specifier(self.source, node);
        if let Some(clause) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ImportClause)
        {
            let clause_children = direct_child_nodes(clause).collect::<Vec<_>>();
            if let Some(default_binding) = clause_children
                .iter()
                .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                .and_then(|child| self.binding_identifier_name(child))
            {
                let (symbol, declaration) = self.declare_symbol(
                    self.current_scope(),
                    &default_binding,
                    DeclarationKind::Import,
                    declaration_type_only,
                );
                result.push(symbol, declaration);
                self.bound.imports.push(ImportEntry {
                    scope: self.current_scope(),
                    local_symbol: symbol,
                    kind: ImportEntryKind::Default,
                    imported_name: Some("default".to_string()),
                    module_specifier: module_specifier.clone(),
                    target: None,
                    type_only: declaration_type_only,
                    span: default_binding.span,
                });
            }

            for namespace_import in clause_children
                .iter()
                .copied()
                .filter(|child| child.kind() == SyntaxNodeKind::NamespaceImport)
            {
                if let Some(local_binding) = direct_child_nodes(namespace_import)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                    .and_then(|child| self.binding_identifier_name(child))
                {
                    let (symbol, declaration) = self.declare_symbol(
                        self.current_scope(),
                        &local_binding,
                        DeclarationKind::Import,
                        declaration_type_only,
                    );
                    result.push(symbol, declaration);
                    self.bound.imports.push(ImportEntry {
                        scope: self.current_scope(),
                        local_symbol: symbol,
                        kind: ImportEntryKind::Namespace,
                        imported_name: Some("*".to_string()),
                        module_specifier: module_specifier.clone(),
                        target: None,
                        type_only: declaration_type_only,
                        span: namespace_import.span(),
                    });
                }
            }

            for specifier_list in clause_children
                .iter()
                .copied()
                .filter(|child| child.kind() == SyntaxNodeKind::ImportSpecifierList)
            {
                for specifier in direct_child_nodes(specifier_list)
                    .filter(|child| child.kind() == SyntaxNodeKind::ImportSpecifier)
                {
                    let type_only = declaration_type_only || import_specifier_type_only(specifier);
                    let names = direct_child_nodes(specifier)
                        .filter(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                        .filter_map(|child| self.binding_identifier_name(child))
                        .collect::<Vec<_>>();
                    if names.is_empty() {
                        continue;
                    }
                    let imported = names.first().cloned();
                    let local = names.last().cloned();
                    if let Some(local) = local {
                        let (symbol, declaration) = self.declare_symbol(
                            self.current_scope(),
                            &local,
                            DeclarationKind::Import,
                            type_only,
                        );
                        result.push(symbol, declaration);
                        self.bound.imports.push(ImportEntry {
                            scope: self.current_scope(),
                            local_symbol: symbol,
                            kind: ImportEntryKind::Named,
                            imported_name: imported.map(|name| name.text),
                            module_specifier: module_specifier.clone(),
                            target: None,
                            type_only,
                            span: specifier.span(),
                        });
                    }
                }
            }
        }
        result
    }

    fn bind_import_equals_declaration(&mut self, node: &GreenNode) -> BindingResult {
        let mut result = BindingResult::default();
        let local_binding = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child));
        let Some(local_binding) = local_binding else {
            return result;
        };
        let (symbol, declaration) = self.declare_symbol(
            self.current_scope(),
            &local_binding,
            DeclarationKind::ImportEquals,
            false,
        );
        result.push(symbol, declaration);

        let external_module = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ExternalModuleReference);
        let qualified_name =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::QualifiedName);

        self.bound.imports.push(ImportEntry {
            scope: self.current_scope(),
            local_symbol: symbol,
            kind: ImportEntryKind::Equals,
            imported_name: None,
            module_specifier: external_module
                .and_then(|module| extract_module_specifier(self.source, module)),
            target: external_module.map(|_| "require".to_string()).or_else(|| {
                qualified_name
                    .and_then(|name| source_text(self.source, name.span()))
                    .map(|text| text.trim().to_string())
                    .filter(|text| !text.is_empty())
            }),
            type_only: false,
            span: node.span(),
        });
        result
    }

    fn bind_export_declaration(&mut self, node: &GreenNode) {
        if node.kind() == SyntaxNodeKind::ExportAssignment {
            let expression = direct_child_nodes(node).last();
            let (local_name, local_symbol) = expression
                .and_then(|child| self.simple_identifier_expression(child))
                .map(|name| {
                    let symbol = self.bound.resolve_symbol(self.current_scope(), &name.text);
                    (Some(name.text), symbol)
                })
                .unwrap_or((None, None));
            self.bound.exports.push(ExportEntry {
                scope: self.current_scope(),
                kind: ExportEntryKind::ExportEquals,
                exported_name: "export=".to_string(),
                local_name,
                local_symbol,
                module_specifier: None,
                type_only: false,
                span: node.span(),
            });
            self.bind_children(node);
            return;
        }

        let module_specifier = extract_module_specifier(self.source, node);
        let default_export = export_declaration_is_default(node);
        let declaration_child = direct_child_nodes(node).find(is_exportable_declaration_kind);
        let export_namespace_clause = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ExportNamespaceClause);
        let export_as_namespace_clause = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ExportAsNamespaceClause);

        if let Some(child) = declaration_child {
            let bound = self.bind_item(child);
            let type_only = !bound.declarations.is_empty()
                && bound
                    .declarations
                    .iter()
                    .all(|decl| self.bound.declaration(*decl).type_only);
            if default_export {
                self.mark_exported(&bound.declarations, true);
                if let Some(symbol) = bound.symbols.first().copied() {
                    let name = self.bound.symbol(symbol).name.clone();
                    self.bound.exports.push(ExportEntry {
                        scope: self.current_scope(),
                        kind: ExportEntryKind::Default,
                        exported_name: "default".to_string(),
                        local_name: Some(name),
                        local_symbol: Some(symbol),
                        module_specifier: None,
                        type_only,
                        span: child.span(),
                    });
                } else {
                    self.bound.exports.push(ExportEntry {
                        scope: self.current_scope(),
                        kind: ExportEntryKind::Default,
                        exported_name: "default".to_string(),
                        local_name: None,
                        local_symbol: None,
                        module_specifier: None,
                        type_only,
                        span: child.span(),
                    });
                }
            } else {
                self.mark_exported(&bound.declarations, false);
                for symbol in bound.symbols {
                    let symbol_name = self.bound.symbol(symbol).name.clone();
                    self.bound.exports.push(ExportEntry {
                        scope: self.current_scope(),
                        kind: ExportEntryKind::Local,
                        exported_name: symbol_name.clone(),
                        local_name: Some(symbol_name),
                        local_symbol: Some(symbol),
                        module_specifier: None,
                        type_only: self
                            .bound
                            .symbol(symbol)
                            .declarations
                            .iter()
                            .all(|decl| self.bound.declaration(*decl).type_only),
                        span: child.span(),
                    });
                }
            }
            return;
        }

        if let Some(clause) = export_namespace_clause {
            let exported_name = direct_child_nodes(clause)
                .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                .and_then(|child| self.binding_identifier_name(child))
                .map(|name| name.text);
            if let Some(exported_name) = exported_name {
                self.bound.exports.push(ExportEntry {
                    scope: self.current_scope(),
                    kind: ExportEntryKind::NamespaceReExport,
                    exported_name,
                    local_name: None,
                    local_symbol: None,
                    module_specifier,
                    type_only: export_declaration_type_only(node),
                    span: clause.span(),
                });
            }
            return;
        }

        if let Some(clause) = export_as_namespace_clause {
            let exported_name = direct_child_nodes(clause)
                .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                .and_then(|child| self.binding_identifier_name(child))
                .map(|name| name.text);
            if let Some(exported_name) = exported_name {
                self.bound.exports.push(ExportEntry {
                    scope: self.current_scope(),
                    kind: ExportEntryKind::AsNamespace,
                    exported_name,
                    local_name: None,
                    local_symbol: None,
                    module_specifier: None,
                    type_only: false,
                    span: clause.span(),
                });
            }
            return;
        }

        if let Some(specifier_list) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::ExportSpecifierList)
        {
            let declaration_type_only = export_declaration_type_only(node);
            for specifier in direct_child_nodes(specifier_list)
                .filter(|child| child.kind() == SyntaxNodeKind::ExportSpecifier)
            {
                let type_only = declaration_type_only || export_specifier_type_only(specifier);
                let names = direct_child_nodes(specifier)
                    .filter(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                    .filter_map(|child| self.binding_identifier_name(child))
                    .collect::<Vec<_>>();
                if names.is_empty() {
                    continue;
                }
                let local_name = names.first().map(|name| name.text.clone());
                let exported_name = names
                    .last()
                    .map(|name| name.text.clone())
                    .unwrap_or_else(|| names[0].text.clone());
                let local_symbol = if module_specifier.is_none() {
                    local_name
                        .as_deref()
                        .and_then(|name| self.bound.resolve_symbol(self.current_scope(), name))
                } else {
                    None
                };
                self.bound.exports.push(ExportEntry {
                    scope: self.current_scope(),
                    kind: if module_specifier.is_some() {
                        ExportEntryKind::ReExport
                    } else {
                        ExportEntryKind::Local
                    },
                    exported_name,
                    local_name,
                    local_symbol,
                    module_specifier: module_specifier.clone(),
                    type_only,
                    span: specifier.span(),
                });
            }
            return;
        }

        if export_declaration_is_star_reexport(node) {
            self.bound.exports.push(ExportEntry {
                scope: self.current_scope(),
                kind: ExportEntryKind::StarReExport,
                exported_name: "*".to_string(),
                local_name: None,
                local_symbol: None,
                module_specifier,
                type_only: export_declaration_type_only(node),
                span: node.span(),
            });
            return;
        }

        if default_export {
            let expression = direct_child_nodes(node).last();
            if let Some(expression) = expression {
                self.bind_item(expression);
                let (local_name, local_symbol) = self
                    .simple_identifier_expression(expression)
                    .map(|name| {
                        let symbol = self.bound.resolve_symbol(self.current_scope(), &name.text);
                        (Some(name.text), symbol)
                    })
                    .unwrap_or((None, None));
                self.bound.exports.push(ExportEntry {
                    scope: self.current_scope(),
                    kind: ExportEntryKind::Default,
                    exported_name: "default".to_string(),
                    local_name,
                    local_symbol,
                    module_specifier: None,
                    type_only: false,
                    span: expression.span(),
                });
            }
            return;
        }

        self.bind_children(node);
    }

    fn bind_named_declaration(
        &mut self,
        node: &GreenNode,
        kind: DeclarationKind,
        scope: ScopeId,
        type_only: bool,
    ) -> BindingResult {
        let mut result = BindingResult::default();
        if let Some(name) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_identifier_name(child))
        {
            let (symbol, declaration) = self.declare_symbol(scope, &name, kind, type_only);
            result.push(symbol, declaration);
        }
        self.bind_children(node);
        result
    }

    fn bind_namespace_declaration(&mut self, node: &GreenNode) -> BindingResult {
        let mut result = BindingResult::default();
        let mut names = direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .filter_map(|child| self.binding_identifier_name(child))
            .collect::<Vec<_>>();
        if names.is_empty() {
            if let Some(name) = namespace_string_literal_name(self.source, node) {
                names.push(name);
            }
        }
        let body =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::NamespaceBody);
        let mut scope = self.current_scope();

        for (index, name) in names.iter().enumerate() {
            let (symbol, declaration, namespace_scope) =
                self.declare_namespace_segment(scope, name);
            if index == 0 {
                result.push(symbol, declaration);
            }
            scope = namespace_scope;
        }

        if let Some(body) = body {
            self.with_existing_scope(scope, true, |binder| {
                for child in direct_child_nodes(body) {
                    binder.bind_item(child);
                }
            });
        }

        result
    }

    fn bind_block_statement(&mut self, node: &GreenNode) {
        self.with_child_scope(ScopeKind::Block, node.span(), false, |binder, _| {
            binder.bind_block_contents(node);
        });
    }

    fn bind_block_contents(&mut self, node: &GreenNode) {
        for child in direct_child_nodes(node) {
            self.bind_item(child);
        }
    }

    fn bind_catch_clause(&mut self, node: &GreenNode) {
        self.with_child_scope(
            ScopeKind::Catch,
            node.span(),
            false,
            |binder, catch_scope| {
                if let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) {
                    let mut names = Vec::new();
                    binder.collect_binding_names(target, &mut names);
                    for name in names {
                        binder.declare_symbol(
                            catch_scope,
                            &name,
                            DeclarationKind::CatchParameter,
                            false,
                        );
                    }
                }
                binder.bind_children(node);
            },
        );
    }

    fn collect_binding_names(&self, node: &GreenNode, names: &mut Vec<NameRef>) {
        match node.kind() {
            SyntaxNodeKind::BindingIdentifier => {
                if let Some(name) = self.binding_identifier_name(node) {
                    names.push(name);
                }
            }
            SyntaxNodeKind::ArrayBindingPattern | SyntaxNodeKind::ObjectBindingPattern => {
                for child in direct_child_nodes(node) {
                    match child.kind() {
                        SyntaxNodeKind::BindingElement
                        | SyntaxNodeKind::BindingProperty
                        | SyntaxNodeKind::RestBindingElement => {
                            self.collect_binding_names(child, names);
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::BindingElement | SyntaxNodeKind::RestBindingElement => {
                if let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) {
                    self.collect_binding_names(target, names);
                }
            }
            SyntaxNodeKind::BindingProperty => {
                if let Some(binding) = direct_child_nodes(node)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingElement)
                {
                    self.collect_binding_names(binding, names);
                } else if let Some(name) = property_shorthand_name(self.source, node) {
                    names.push(name);
                }
            }
            _ => {}
        }
    }

    fn simple_identifier_expression(&self, node: &GreenNode) -> Option<NameRef> {
        if node.kind() != SyntaxNodeKind::IdentifierExpression {
            return None;
        }
        first_direct_significant_token(node)
            .filter(|token| !token.missing)
            .and_then(|token| token_text(self.source, token))
            .map(|text| NameRef {
                text,
                span: token_span(node),
            })
    }

    fn binding_identifier_name(&self, node: &GreenNode) -> Option<NameRef> {
        if node.kind() != SyntaxNodeKind::BindingIdentifier {
            return None;
        }
        let token = first_direct_significant_token(node)?;
        if token.missing {
            return None;
        }
        token_text(self.source, token).map(|text| NameRef {
            text,
            span: token.span,
        })
    }

    fn declare_namespace_segment(
        &mut self,
        scope: ScopeId,
        name: &NameRef,
    ) -> (SymbolId, DeclarationId, ScopeId) {
        let (symbol, declaration) =
            self.declare_symbol(scope, name, DeclarationKind::Namespace, false);
        let namespace_scope = match self.bound.symbol(symbol).namespace_scope {
            Some(scope_id) => scope_id,
            None => {
                let scope_id = self.create_scope(ScopeKind::Namespace, name.span, Some(scope));
                self.bound.symbols[symbol.raw()].namespace_scope = Some(scope_id);
                scope_id
            }
        };
        (symbol, declaration, namespace_scope)
    }

    fn declare_symbol(
        &mut self,
        scope: ScopeId,
        name: &NameRef,
        kind: DeclarationKind,
        type_only: bool,
    ) -> (SymbolId, DeclarationId) {
        let spaces = symbol_spaces_for_declaration(kind, type_only);
        let symbol = if let Some(symbol) = self.scope_symbols[scope.raw()].get(&name.text).copied()
        {
            self.report_declaration_merge_conflict(symbol, name, kind, type_only, spaces);
            self.bound.symbols[symbol.raw()].spaces =
                self.bound.symbols[symbol.raw()].spaces.union(spaces);
            symbol
        } else {
            let symbol = SymbolId::new(self.bound.symbols.len());
            self.bound.symbols.push(Symbol {
                name: name.text.clone(),
                scope,
                spaces,
                declarations: Vec::new(),
                namespace_scope: None,
            });
            self.bound.scopes[scope.raw()].symbols.push(symbol);
            self.scope_symbols[scope.raw()].insert(name.text.clone(), symbol);
            symbol
        };

        let declaration = DeclarationId::new(self.bound.declarations.len());
        self.bound.declarations.push(Declaration {
            name: name.text.clone(),
            name_span: name.span,
            kind,
            scope,
            symbol,
            exported: false,
            default_export: false,
            type_only,
        });
        self.bound.symbols[symbol.raw()]
            .declarations
            .push(declaration);
        (symbol, declaration)
    }

    fn report_declaration_merge_conflict(
        &mut self,
        symbol: SymbolId,
        name: &NameRef,
        kind: DeclarationKind,
        type_only: bool,
        spaces: SymbolSpaces,
    ) {
        let existing_declarations = self.bound.symbol(symbol).declarations.clone();
        for declaration_id in existing_declarations {
            let declaration = self.bound.declaration(declaration_id);
            let existing_spaces =
                symbol_spaces_for_declaration(declaration.kind, declaration.type_only);
            if !existing_spaces.intersects(spaces) {
                continue;
            }
            if declaration_kinds_can_merge(declaration.kind, declaration.type_only, kind, type_only)
            {
                continue;
            }
            self.bound.diagnostics.push(BindDiagnostic {
                span: name.span,
                message: format!(
                    "declaration `{}` cannot merge {} with existing {} in the same scope",
                    name.text,
                    declaration_kind_label(kind, type_only),
                    declaration_kind_label(declaration.kind, declaration.type_only),
                ),
            });
            break;
        }
    }

    fn mark_exported(&mut self, declarations: &[DeclarationId], default_export: bool) {
        for declaration in declarations {
            let entry = &mut self.bound.declarations[declaration.raw()];
            entry.exported = true;
            entry.default_export |= default_export;
        }
    }

    fn current_scope(&self) -> ScopeId {
        *self
            .scope_stack
            .last()
            .expect("binder must always have a scope")
    }

    fn current_var_scope(&self) -> ScopeId {
        *self
            .var_scope_stack
            .last()
            .expect("binder must always have a var scope")
    }

    fn create_scope(
        &mut self,
        kind: ScopeKind,
        span: TextSpan,
        parent: Option<ScopeId>,
    ) -> ScopeId {
        let scope = ScopeId::new(self.bound.scopes.len());
        self.bound.scopes.push(Scope {
            kind,
            span,
            parent,
            children: Vec::new(),
            symbols: Vec::new(),
        });
        self.scope_symbols.push(BTreeMap::new());
        if let Some(parent) = parent {
            self.bound.scopes[parent.raw()].children.push(scope);
        }
        scope
    }

    fn with_child_scope<F>(&mut self, kind: ScopeKind, span: TextSpan, var_scope: bool, f: F)
    where
        F: FnOnce(&mut Self, ScopeId),
    {
        let scope = self.create_scope(kind, span, Some(self.current_scope()));
        self.scope_stack.push(scope);
        if var_scope {
            self.var_scope_stack.push(scope);
        }
        f(self, scope);
        if var_scope {
            self.var_scope_stack.pop();
        }
        self.scope_stack.pop();
    }

    fn with_existing_scope<F>(&mut self, scope: ScopeId, var_scope: bool, f: F)
    where
        F: FnOnce(&mut Self),
    {
        self.scope_stack.push(scope);
        if var_scope {
            self.var_scope_stack.push(scope);
        }
        f(self);
        if var_scope {
            self.var_scope_stack.pop();
        }
        self.scope_stack.pop();
    }
}

fn symbol_spaces_for_declaration(kind: DeclarationKind, type_only: bool) -> SymbolSpaces {
    match kind {
        DeclarationKind::Var
        | DeclarationKind::Let
        | DeclarationKind::Const
        | DeclarationKind::Function
        | DeclarationKind::Parameter
        | DeclarationKind::CatchParameter => SymbolSpaces::VALUE,
        DeclarationKind::Class | DeclarationKind::Enum => {
            SymbolSpaces::VALUE.union(SymbolSpaces::TYPE)
        }
        DeclarationKind::Namespace => SymbolSpaces::VALUE.union(SymbolSpaces::NAMESPACE),
        DeclarationKind::Interface | DeclarationKind::TypeAlias => SymbolSpaces::TYPE,
        DeclarationKind::Import | DeclarationKind::ImportEquals => {
            if type_only {
                SymbolSpaces::TYPE.union(SymbolSpaces::NAMESPACE)
            } else {
                SymbolSpaces::VALUE
                    .union(SymbolSpaces::TYPE)
                    .union(SymbolSpaces::NAMESPACE)
            }
        }
    }
}

fn declaration_kinds_can_merge(
    existing_kind: DeclarationKind,
    _existing_type_only: bool,
    new_kind: DeclarationKind,
    _new_type_only: bool,
) -> bool {
    match (existing_kind, new_kind) {
        (DeclarationKind::Var, DeclarationKind::Var)
        | (DeclarationKind::Function, DeclarationKind::Function)
        | (DeclarationKind::Interface, DeclarationKind::Interface)
        | (DeclarationKind::Enum, DeclarationKind::Enum)
        | (DeclarationKind::Namespace, DeclarationKind::Namespace) => true,
        (DeclarationKind::Namespace, DeclarationKind::Class)
        | (DeclarationKind::Namespace, DeclarationKind::Function)
        | (DeclarationKind::Namespace, DeclarationKind::Enum)
        | (DeclarationKind::Class, DeclarationKind::Namespace)
        | (DeclarationKind::Function, DeclarationKind::Namespace)
        | (DeclarationKind::Enum, DeclarationKind::Namespace) => true,
        _ => false,
    }
}

fn declaration_kind_label(kind: DeclarationKind, type_only: bool) -> &'static str {
    match kind {
        DeclarationKind::Var => "`var` declaration",
        DeclarationKind::Let => "`let` declaration",
        DeclarationKind::Const => "`const` declaration",
        DeclarationKind::Function => "function declaration",
        DeclarationKind::Class => "class declaration",
        DeclarationKind::Parameter => "parameter",
        DeclarationKind::CatchParameter => "catch parameter",
        DeclarationKind::Import => {
            if type_only {
                "type-only import"
            } else {
                "import"
            }
        }
        DeclarationKind::ImportEquals => "import-equals declaration",
        DeclarationKind::Namespace => "namespace/module declaration",
        DeclarationKind::Enum => "enum declaration",
        DeclarationKind::Interface => "interface declaration",
        DeclarationKind::TypeAlias => "type alias",
    }
}

fn variable_declaration_kind(source: &SourceText, node: &GreenNode) -> DeclarationKind {
    let token = first_direct_significant_token(node);
    match token
        .map(|token| token.kind)
        .or_else(|| preceding_variable_keyword(source, node))
    {
        Some(TokenKind::ConstKeyword) => DeclarationKind::Const,
        Some(TokenKind::LetKeyword | TokenKind::UsingKeyword) => DeclarationKind::Let,
        _ => DeclarationKind::Var,
    }
}

fn preceding_variable_keyword(source: &SourceText, node: &GreenNode) -> Option<TokenKind> {
    let text = source.text().as_bytes();
    let mut end = node.span().start().raw();
    while end > 0 && text[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && text[start - 1].is_ascii_alphabetic() {
        start -= 1;
    }
    match source.text().get(start..end) {
        Some("const") => Some(TokenKind::ConstKeyword),
        Some("let") => Some(TokenKind::LetKeyword),
        Some("var") => Some(TokenKind::VarKeyword),
        Some("using") => Some(TokenKind::UsingKeyword),
        _ => None,
    }
}

fn property_shorthand_name(source: &SourceText, node: &GreenNode) -> Option<NameRef> {
    let token = first_direct_significant_token(node)?;
    match token.kind {
        TokenKind::Identifier | TokenKind::AwaitKeyword | TokenKind::YieldKeyword => {
            token_text(source, token).map(|text| NameRef {
                text,
                span: token.span,
            })
        }
        kind if kind.is_keyword() => token_text(source, token).map(|text| NameRef {
            text,
            span: token.span,
        }),
        _ => None,
    }
}

fn is_binding_target_kind(node: &&GreenNode) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::ArrayBindingPattern
            | SyntaxNodeKind::ObjectBindingPattern
    )
}

fn is_exportable_declaration_kind(node: &&GreenNode) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::ClassDeclaration
            | SyntaxNodeKind::ImportEqualsDeclaration
            | SyntaxNodeKind::EnumDeclaration
            | SyntaxNodeKind::InterfaceDeclaration
            | SyntaxNodeKind::NamespaceDeclaration
            | SyntaxNodeKind::TypeAliasDeclaration
    )
}

fn source_text(source: &SourceText, span: TextSpan) -> Option<String> {
    source.text_for_span(span).map(str::to_string)
}

fn extract_module_specifier(source: &SourceText, node: &GreenNode) -> Option<String> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if token.kind == TokenKind::StringLiteral && !token.missing => {
            token_text(source, token).map(|text| unquote_string_literal(&text).to_string())
        }
        _ => None,
    })
}

fn namespace_string_literal_name(source: &SourceText, node: &GreenNode) -> Option<NameRef> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if token.kind == TokenKind::StringLiteral && !token.missing => {
            token_text(source, token).map(|text| NameRef {
                text: unquote_string_literal(&text).to_string(),
                span: token.span,
            })
        }
        _ => None,
    })
}

fn unquote_string_literal(text: &str) -> &str {
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        if (bytes[0] == b'"' && bytes[text.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[text.len() - 1] == b'\'')
        {
            return &text[1..text.len() - 1];
        }
    }
    text
}

fn import_declaration_type_only(node: &GreenNode) -> bool {
    let mut saw_import = false;
    for token in node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.kind),
        _ => None,
    }) {
        if token == TokenKind::ImportKeyword {
            saw_import = true;
            continue;
        }
        return saw_import && token == TokenKind::TypeKeyword;
    }
    false
}

fn import_specifier_type_only(node: &GreenNode) -> bool {
    matches!(
        first_direct_significant_token(node).map(|token| token.kind),
        Some(TokenKind::TypeKeyword)
    )
}

fn export_declaration_is_default(node: &GreenNode) -> bool {
    let mut saw_export = false;
    for token in node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.kind),
        _ => None,
    }) {
        if token == TokenKind::ExportKeyword {
            saw_export = true;
            continue;
        }
        return saw_export && token == TokenKind::DefaultKeyword;
    }
    false
}

fn export_declaration_type_only(node: &GreenNode) -> bool {
    let mut saw_export = false;
    for token in node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.kind),
        _ => None,
    }) {
        if token == TokenKind::ExportKeyword {
            saw_export = true;
            continue;
        }
        return saw_export && token == TokenKind::TypeKeyword;
    }
    false
}

fn export_declaration_is_star_reexport(node: &GreenNode) -> bool {
    let mut saw_export = false;
    let mut saw_type = false;
    for token in node.children().iter().filter_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.kind),
        _ => None,
    }) {
        if token == TokenKind::ExportKeyword {
            saw_export = true;
            continue;
        }
        if saw_export && token == TokenKind::TypeKeyword {
            saw_type = true;
            continue;
        }
        return (saw_export || saw_type) && token == TokenKind::Star;
    }
    false
}

fn export_specifier_type_only(node: &GreenNode) -> bool {
    matches!(
        first_direct_significant_token(node).map(|token| token.kind),
        Some(TokenKind::TypeKeyword)
    )
}
