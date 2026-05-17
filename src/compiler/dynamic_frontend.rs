use std::cell::RefCell;
use std::rc::Rc;

use crate::frontend::binder::{
    AmbientBinding, ExportEntryKind, bind_parsed_source_with_ambient_bindings,
};
use crate::frontend::checker::{
    AmbientTypeBinding, PreparedAmbientDeclarations, check_parsed_source_with_ambient_types,
};
use crate::frontend::{
    BoundSource, CheckedSource, CheckedType, DeclarationKind, FileId, JsxMode, ParseGoal,
    ParseOptions, ParsedSource, SourceText, bind_parsed_source, check_parsed_source, parse_source,
};
use crate::runtime::dynamic_code::{
    DynamicCodeKind, DynamicCodeRequest, GeneratedModuleExport, GeneratedModuleExportKind,
};

use super::{
    EnvironmentSlotId, FrontendEnvironmentBinding, FrontendEnvironmentLayout,
    FrontendLoweringError, FrontendMemberSlotBinding, FrontendSyntheticParameterBinding,
    LoweredFrontendFunction, lower_frontend_script_to_hir_with_dynamic_bindings,
};
use super::frontend_lowering::{
    FrontendStringLiteralPool,
    lower_frontend_script_to_hir_with_string_pool_with_dynamic_bindings_and_source_globals,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicLexicalBinding {
    pub name: String,
    pub kind: DeclarationKind,
    pub ty: CheckedType,
    pub slot: Option<EnvironmentSlotId>,
    pub declared_type_text: Option<String>,
}

impl DynamicLexicalBinding {
    pub fn new(
        name: impl Into<String>,
        kind: DeclarationKind,
        ty: CheckedType,
        slot: EnvironmentSlotId,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            ty,
            slot: Some(slot),
            declared_type_text: None,
        }
    }

    pub fn type_only(name: impl Into<String>, kind: DeclarationKind, ty: CheckedType) -> Self {
        Self {
            name: name.into(),
            kind,
            ty,
            slot: None,
            declared_type_text: None,
        }
    }

    pub fn with_declared_type_text(mut self, declared_type_text: impl Into<String>) -> Self {
        self.declared_type_text = Some(declared_type_text.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicLexicalEnvironment {
    pub shape_id: u32,
    pub bindings: Vec<DynamicLexicalBinding>,
}

impl DynamicLexicalEnvironment {
    pub fn new(shape_id: u32, bindings: Vec<DynamicLexicalBinding>) -> Self {
        Self { shape_id, bindings }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicFunctionConstructorParameter {
    pub name: String,
    pub ty: CheckedType,
    pub declared_type_text: Option<String>,
}

impl DynamicFunctionConstructorParameter {
    pub fn new(name: impl Into<String>, ty: CheckedType) -> Self {
        Self {
            name: name.into(),
            ty,
            declared_type_text: None,
        }
    }

    pub fn with_declared_type_text(mut self, declared_type_text: impl Into<String>) -> Self {
        self.declared_type_text = Some(declared_type_text.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DynamicSourceBinding {
    pub name: String,
    pub kind: DeclarationKind,
    pub ty: CheckedType,
    pub declared_type_text: Option<String>,
}

impl DynamicSourceBinding {
    pub(crate) fn new(name: impl Into<String>, kind: DeclarationKind, ty: CheckedType) -> Self {
        Self {
            name: name.into(),
            kind,
            ty,
            declared_type_text: None,
        }
    }

    pub(crate) fn with_declared_type_text(
        mut self,
        declared_type_text: impl Into<String>,
    ) -> Self {
        self.declared_type_text = Some(declared_type_text.into());
        self
    }
}

#[derive(Clone, Debug)]
pub struct DynamicCodeFrontendProgram {
    request: DynamicCodeRequest,
    pub source: SourceText,
    pub parsed: ParsedSource,
    pub bound: BoundSource,
    pub checked: CheckedSource,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
    generated_module_exports: Option<Vec<GeneratedModuleExport>>,
}

impl DynamicCodeFrontendProgram {
    pub fn request(&self) -> &DynamicCodeRequest {
        &self.request
    }

    pub fn lexical_environment(&self) -> Option<&DynamicLexicalEnvironment> {
        self.lexical_environment.as_ref()
    }

    pub fn function_constructor_parameters(&self) -> &[DynamicFunctionConstructorParameter] {
        &self.constructor_parameters
    }


    pub fn generated_module_exports(&self) -> Option<&[GeneratedModuleExport]> {
        self.generated_module_exports.as_deref()
    }

    pub fn lower_to_hir(
        &self,
        member_slots: &[FrontendMemberSlotBinding],
    ) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
        let environment = if self.request.kind() == DynamicCodeKind::DirectEval {
            Some(self.lowering_environment())
        } else {
            None
        };
        let constructor_parameters = if self.request.kind() == DynamicCodeKind::FunctionConstructor
        {
            self.constructor_parameter_bindings()
        } else {
            Vec::new()
        };
        lower_frontend_script_to_hir_with_dynamic_bindings(
            &self.source,
            &self.parsed,
            &self.checked,
            self.request.display_name(),
            member_slots,
            environment.as_ref(),
            &constructor_parameters,
        )
    }

    pub(crate) fn lower_to_hir_with_string_pool_and_source_globals(
        &self,
        member_slots: &[FrontendMemberSlotBinding],
        source_global_slots: &std::collections::BTreeMap<String, u32>,
        string_literal_pool: Rc<RefCell<FrontendStringLiteralPool>>,
    ) -> Result<LoweredFrontendFunction, FrontendLoweringError> {
        let environment = if self.request.kind() == DynamicCodeKind::DirectEval {
            Some(self.lowering_environment())
        } else {
            None
        };
        let constructor_parameters = if self.request.kind() == DynamicCodeKind::FunctionConstructor
        {
            self.constructor_parameter_bindings()
        } else {
            Vec::new()
        };
        let symbol_source_global_slots = source_global_slots
            .iter()
            .filter_map(|(name, slot)| {
                self.bound
                    .resolve_symbol(self.bound.root_scope, name)
                    .map(|symbol| (symbol, *slot))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        lower_frontend_script_to_hir_with_string_pool_with_dynamic_bindings_and_source_globals(
            &self.source,
            &self.parsed,
            &self.checked,
            self.request.display_name(),
            member_slots,
            string_literal_pool,
            environment.as_ref(),
            &constructor_parameters,
            &symbol_source_global_slots,
        )
    }

    fn lowering_environment(&self) -> FrontendEnvironmentLayout {
        let Some(environment) = self.lexical_environment.as_ref() else {
            return FrontendEnvironmentLayout::default();
        };
        let bindings = environment
            .bindings
            .iter()
            .filter_map(|binding| {
                let symbol = self
                    .bound
                    .resolve_symbol(self.bound.root_scope, &binding.name)?;
                let declaration = self
                    .bound
                    .declaration(self.bound.symbol(symbol).declarations[0]);
                if declaration.type_only {
                    None
                } else {
                    Some(FrontendEnvironmentBinding::new(
                        symbol,
                        binding.slot.expect(
                            "dynamic value bindings visible to direct eval require a runtime environment slot",
                        ),
                    ))
                }
            })
            .collect::<Vec<_>>();
        FrontendEnvironmentLayout::new(Some(environment.shape_id), true, false, bindings)
    }

    fn constructor_parameter_bindings(&self) -> Vec<FrontendSyntheticParameterBinding> {
        self.constructor_parameters
            .iter()
            .enumerate()
            .filter_map(|(index, parameter)| {
                let symbol = self
                    .bound
                    .resolve_symbol(self.bound.root_scope, &parameter.name)?;
                let declaration = self
                    .bound
                    .declaration(self.bound.symbol(symbol).declarations[0]);
                Some(FrontendSyntheticParameterBinding::new(
                    symbol,
                    index,
                    declaration.name_span,
                ))
            })
            .collect()
    }
}

pub fn prepare_dynamic_code_frontend(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
) -> DynamicCodeFrontendProgram {
    prepare_dynamic_code_frontend_internal(
        file_id,
        source_text,
        request,
        lexical_environment,
        Vec::new(),
        Vec::new(),
        None,
    )
}

pub fn prepare_dynamic_code_frontend_with_prepared_ambient(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    ambient_declarations: &PreparedAmbientDeclarations,
) -> DynamicCodeFrontendProgram {
    prepare_dynamic_code_frontend_internal(
        file_id,
        source_text,
        request,
        lexical_environment,
        Vec::new(),
        Vec::new(),
        Some(ambient_declarations),
    )
}

pub fn prepare_dynamic_code_frontend_with_prepared_ambient_and_constructor_parameters(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
    ambient_declarations: &PreparedAmbientDeclarations,
) -> DynamicCodeFrontendProgram {
    prepare_dynamic_code_frontend_internal(
        file_id,
        source_text,
        request,
        lexical_environment,
        Vec::new(),
        constructor_parameters,
        Some(ambient_declarations),
    )
}

pub fn prepare_dynamic_code_frontend_with_constructor_parameters(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
) -> DynamicCodeFrontendProgram {
    prepare_dynamic_code_frontend_internal(
        file_id,
        source_text,
        request,
        lexical_environment,
        Vec::new(),
        constructor_parameters,
        None,
    )
}

pub(crate) fn prepare_dynamic_code_frontend_with_prepared_ambient_source_bindings_and_constructor_parameters(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    source_bindings: Vec<DynamicSourceBinding>,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
    ambient_declarations: &PreparedAmbientDeclarations,
) -> DynamicCodeFrontendProgram {
    prepare_dynamic_code_frontend_internal(
        file_id,
        source_text,
        request,
        lexical_environment,
        source_bindings,
        constructor_parameters,
        Some(ambient_declarations),
    )
}

fn prepare_dynamic_code_frontend_internal(
    file_id: FileId,
    source_text: impl Into<String>,
    request: &DynamicCodeRequest,
    lexical_environment: Option<DynamicLexicalEnvironment>,
    source_bindings: Vec<DynamicSourceBinding>,
    constructor_parameters: Vec<DynamicFunctionConstructorParameter>,
    ambient_declarations: Option<&PreparedAmbientDeclarations>,
) -> DynamicCodeFrontendProgram {
    let source = SourceText::new(file_id, source_text.into());
    let parsed = parse_source(&source, parse_options_for_request(request))
        .expect("dynamic-code parse options should always be internally valid");

    let lexical_environment = if request.kind() == DynamicCodeKind::DirectEval {
        lexical_environment
    } else {
        None
    };
    let constructor_parameters = if request.kind() == DynamicCodeKind::FunctionConstructor {
        constructor_parameters
    } else {
        Vec::new()
    };

    let mut synthetic_bindings = lexical_environment
        .as_ref()
        .map(|environment| {
            environment
                .bindings
                .iter()
                .map(|binding| {
                    AmbientBinding::new(
                        binding.name.clone(),
                        binding.kind,
                        matches!(
                            binding.kind,
                            DeclarationKind::Interface | DeclarationKind::TypeAlias
                        ),
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    synthetic_bindings.extend(source_bindings.iter().map(|binding| {
        AmbientBinding::new(
            binding.name.clone(),
            binding.kind,
            matches!(binding.kind, DeclarationKind::Interface | DeclarationKind::TypeAlias),
        )
    }));
    synthetic_bindings.extend(constructor_parameters.iter().map(|parameter| {
        AmbientBinding::in_root_scope(parameter.name.clone(), DeclarationKind::Parameter, false)
    }));

    let bound = if let Some(ambient_declarations) = ambient_declarations {
        ambient_declarations.bind_source_with_additional_bindings(
            &source,
            &parsed,
            &synthetic_bindings,
        )
    } else if synthetic_bindings.is_empty() {
        bind_parsed_source(&source, &parsed)
    } else {
        bind_parsed_source_with_ambient_bindings(&source, &parsed, &synthetic_bindings)
    };

    let mut ambient_types = lexical_environment
        .as_ref()
        .map(|environment| {
            environment
                .bindings
                .iter()
                .filter_map(|binding| {
                    let symbol = bound.resolve_symbol(bound.root_scope, &binding.name)?;
                    Some(dynamic_ambient_type_binding(
                        symbol,
                        binding.ty,
                        binding.declared_type_text.as_deref(),
                    ))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    ambient_types.extend(source_bindings.iter().filter_map(|binding| {
        let symbol = bound.resolve_symbol(bound.root_scope, &binding.name)?;
        Some(dynamic_ambient_type_binding(
            symbol,
            binding.ty,
            binding.declared_type_text.as_deref(),
        ))
    }));
    ambient_types.extend(constructor_parameters.iter().filter_map(|parameter| {
        let symbol = bound.resolve_symbol(bound.root_scope, &parameter.name)?;
        Some(dynamic_ambient_type_binding(
            symbol,
            parameter.ty.clone(),
            parameter.declared_type_text.as_deref(),
        ))
    }));
    let checked = if let Some(ambient_declarations) = ambient_declarations {
        ambient_declarations.check_source_with_additional_types(
            &source,
            &parsed,
            &bound,
            &ambient_types,
        )
    } else if ambient_types.is_empty() {
        check_parsed_source(&source, &parsed, &bound)
    } else {
        check_parsed_source_with_ambient_types(&source, &parsed, &bound, &ambient_types)
    };
    let generated_module_exports =
        (request.kind() == DynamicCodeKind::GeneratedModule).then(|| {
            bound
                .exports
                .iter()
                .filter(|export| export.scope == bound.root_scope)
                .map(|export| {
                    GeneratedModuleExport::new(
                        generated_module_export_kind(export.kind.clone()),
                        export.exported_name.clone(),
                        export.local_name.clone(),
                        export.module_specifier.clone(),
                        export.type_only,
                        export
                            .local_symbol
                            .map(|symbol| checked.declared_type(symbol).to_string()),
                    )
                })
                .collect::<Vec<_>>()
        });

    DynamicCodeFrontendProgram {
        request: request.clone(),
        source,
        parsed,
        bound,
        checked,
        lexical_environment,
        constructor_parameters,
        generated_module_exports,
    }
}

fn parse_options_for_request(request: &DynamicCodeRequest) -> ParseOptions {
    match request.kind() {
        DynamicCodeKind::DirectEval | DynamicCodeKind::IndirectEval => {
            ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled)
        }
        DynamicCodeKind::FunctionConstructor => ParseOptions::function_constructor(),
        DynamicCodeKind::GeneratedModule => {
            ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled)
        }
    }
}

fn generated_module_export_kind(kind: ExportEntryKind) -> GeneratedModuleExportKind {
    match kind {
        ExportEntryKind::Local => GeneratedModuleExportKind::Local,
        ExportEntryKind::ReExport => GeneratedModuleExportKind::ReExport,
        ExportEntryKind::NamespaceReExport => GeneratedModuleExportKind::NamespaceReExport,
        ExportEntryKind::StarReExport => GeneratedModuleExportKind::StarReExport,
        ExportEntryKind::Default => GeneratedModuleExportKind::Default,
        ExportEntryKind::ExportEquals => GeneratedModuleExportKind::ExportEquals,
        ExportEntryKind::AsNamespace => GeneratedModuleExportKind::AsNamespace,
    }
}

fn dynamic_ambient_type_binding(
    symbol: crate::frontend::SymbolId,
    ty: CheckedType,
    declared_type_text: Option<&str>,
) -> AmbientTypeBinding {
    match declared_type_text {
        Some(text) => AmbientTypeBinding::with_shape_texts(symbol, ty, vec![text.to_string()]),
        None => AmbientTypeBinding::new(symbol, ty),
    }
}
