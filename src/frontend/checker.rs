use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::compiler::{
    AllocationFamily, KnownCallTarget, MirExternalCallTargetEvidence,
    MirExternalSpecializationEvidence, SpecializationEvidence, ValueId,
};
use crate::runtime::node_builtins::{
    NodeBuiltinFunction, NodeBuiltinValueDescriptor, native_package_descriptor,
    node_builtin_module_descriptor,
};

use super::binder::{
    AmbientBinding, BoundSource, DeclarationKind, ExportEntryKind, ImportEntryKind, ScopeId,
    ScopeKind, SymbolId, SymbolSpaces, bind_parsed_source_with_ambient_bindings,
};
use super::node_util::{
    direct_child_nodes, direct_significant_tokens, first_direct_significant_token, token_text,
};
use super::parser::ParsedSource;
use super::source::{FileId, SourceText, TextSpan};
use super::syntax::{JsxMode, ParseGoal, ParseOptions, TokenKind};
use super::tree::{GreenElement, GreenNode, SyntaxNodeKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackedTypeSet(u16);

impl TrackedTypeSet {
    pub const STRING: Self = Self(1 << 0);
    pub const NUMBER: Self = Self(1 << 1);
    pub const BOOLEAN: Self = Self(1 << 2);
    pub const NULL: Self = Self(1 << 3);
    pub const UNDEFINED: Self = Self(1 << 4);
    pub const OBJECT: Self = Self(1 << 5);
    pub const FUNCTION: Self = Self(1 << 6);

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn subtract(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    const fn nullish() -> Self {
        Self::NULL.union(Self::UNDEFINED)
    }

    const fn maybe_falsy() -> Self {
        Self::STRING
            .union(Self::NUMBER)
            .union(Self::BOOLEAN)
            .union(Self::nullish())
    }

    fn labels(self) -> Vec<&'static str> {
        let mut labels = Vec::new();
        if self.contains(Self::STRING) {
            labels.push("string");
        }
        if self.contains(Self::NUMBER) {
            labels.push("number");
        }
        if self.contains(Self::BOOLEAN) {
            labels.push("boolean");
        }
        if self.contains(Self::OBJECT) {
            labels.push("object");
        }
        if self.contains(Self::FUNCTION) {
            labels.push("function");
        }
        if self.contains(Self::NULL) {
            labels.push("null");
        }
        if self.contains(Self::UNDEFINED) {
            labels.push("undefined");
        }
        labels
    }
}

fn union_exact_receiver_binding_shapes(
    lhs: ExactReceiverBindingShape,
    rhs: ExactReceiverBindingShape,
) -> ExactReceiverBindingShape {
    if lhs.is_unknown() || rhs.is_unknown() {
        return ExactReceiverBindingShape::unknown();
    }

    let exact_symbol = match (lhs.exact_symbol, rhs.exact_symbol) {
        (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
        _ => None,
    };
    let type_arguments = if exact_symbol.is_some() {
        merge_receiver_type_argument_bindings(lhs.type_arguments, rhs.type_arguments)
    } else {
        Vec::new()
    };

    let mut properties = BTreeMap::new();
    let mut rhs_properties = rhs.properties;
    for (name, lhs_shape) in lhs.properties {
        let Some(rhs_shape) = rhs_properties.remove(&name) else {
            continue;
        };
        properties.insert(
            name,
            union_exact_receiver_binding_shapes(lhs_shape, rhs_shape),
        );
    }

    let string_index = match (lhs.string_index.as_deref(), rhs.string_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(union_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        _ => None,
    };
    let numeric_index = match (lhs.numeric_index.as_deref(), rhs.numeric_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(union_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        _ => None,
    };

    let len = lhs.elements.len().min(rhs.elements.len());
    let mut elements = Vec::with_capacity(len);
    for index in 0..len {
        let (Some(lhs_shape), Some(rhs_shape)) = (lhs.elements.get(index), rhs.elements.get(index))
        else {
            continue;
        };
        elements.push(union_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        ));
    }

    let rest_element = match (lhs.rest_element.as_deref(), rhs.rest_element.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(union_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        _ => None,
    };

    ExactReceiverBindingShape::object_with_indexes(
        exact_symbol,
        properties,
        string_index,
        numeric_index,
    )
    .with_type_arguments(type_arguments)
    .with_array_parts(elements, rest_element)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedType {
    Any,
    Unknown,
    UnknownNonNull,
    Known(TrackedTypeSet),
    Never,
}

impl CheckedType {
    fn join(self, other: Self) -> Self {
        match (self, other) {
            (Self::Never, other) | (other, Self::Never) => other,
            (Self::Any, _) | (_, Self::Any) => Self::Any,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::UnknownNonNull, Self::UnknownNonNull) => Self::UnknownNonNull,
            (Self::UnknownNonNull, Self::Known(types))
            | (Self::Known(types), Self::UnknownNonNull) => {
                if types.intersect(TrackedTypeSet::nullish()).is_empty() {
                    Self::UnknownNonNull
                } else {
                    Self::Unknown
                }
            }
            (Self::Known(lhs), Self::Known(rhs)) => Self::Known(lhs.union(rhs)),
        }
    }

    fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (Self::Never, _) | (_, Self::Never) => Self::Never,
            (Self::Any, other) | (other, Self::Any) => other,
            (Self::Unknown, other) | (other, Self::Unknown) => other,
            (Self::UnknownNonNull, Self::UnknownNonNull) => Self::UnknownNonNull,
            (Self::UnknownNonNull, Self::Known(types))
            | (Self::Known(types), Self::UnknownNonNull) => {
                let refined = types.subtract(TrackedTypeSet::nullish());
                if refined.is_empty() {
                    Self::Never
                } else {
                    Self::Known(refined)
                }
            }
            (Self::Known(lhs), Self::Known(rhs)) => {
                let intersection = lhs.intersect(rhs);
                if intersection.is_empty() {
                    Self::Never
                } else {
                    Self::Known(intersection)
                }
            }
        }
    }

    fn exclude(self, excluded: TrackedTypeSet) -> Self {
        match self {
            Self::Never => Self::Never,
            Self::Any => Self::Any,
            Self::Unknown => Self::Unknown,
            Self::UnknownNonNull => {
                if excluded.contains(TrackedTypeSet::nullish()) {
                    Self::UnknownNonNull
                } else {
                    Self::UnknownNonNull
                }
            }
            Self::Known(types) => {
                let remaining = types.subtract(excluded);
                if remaining.is_empty() {
                    Self::Never
                } else {
                    Self::Known(remaining)
                }
            }
        }
    }

    fn remove_nullish(self) -> Self {
        match self {
            Self::Unknown => Self::UnknownNonNull,
            Self::Any => Self::Any,
            Self::UnknownNonNull | Self::Never => self,
            Self::Known(types) => {
                let refined = types.subtract(TrackedTypeSet::nullish());
                if refined.is_empty() {
                    Self::Never
                } else {
                    Self::Known(refined)
                }
            }
        }
    }

    fn truthy(self) -> Self {
        match self {
            Self::Known(types) => {
                let keep = types.subtract(TrackedTypeSet::nullish());
                if keep.is_empty() {
                    Self::Never
                } else {
                    Self::Known(keep)
                }
            }
            Self::Unknown => Self::UnknownNonNull,
            Self::Any => Self::Any,
            Self::UnknownNonNull | Self::Never => self,
        }
    }

    fn falsy(self) -> Self {
        match self {
            Self::Known(types) => {
                let keep = types.intersect(TrackedTypeSet::maybe_falsy());
                if keep.is_empty() {
                    Self::Never
                } else {
                    Self::Known(keep)
                }
            }
            Self::Any | Self::Unknown | Self::UnknownNonNull => Self::Unknown,
            Self::Never => Self::Never,
        }
    }

    fn is_assignable_to(self, target: Self) -> bool {
        match self {
            Self::Never | Self::Any | Self::Unknown => true,
            Self::UnknownNonNull => match target {
                Self::Any | Self::Unknown | Self::UnknownNonNull => true,
                Self::Known(types) => types.intersect(TrackedTypeSet::nullish()).is_empty(),
                Self::Never => false,
            },
            Self::Known(types) => match target {
                Self::Any | Self::Unknown => true,
                Self::UnknownNonNull => types.intersect(TrackedTypeSet::nullish()).is_empty(),
                Self::Known(target_types) => types.intersect(target_types) == types,
                Self::Never => false,
            },
        }
    }

    fn distribution_variants(self) -> Vec<Self> {
        match self {
            Self::Known(types) => {
                let mut variants = Vec::new();
                for primitive in [
                    TrackedTypeSet::STRING,
                    TrackedTypeSet::NUMBER,
                    TrackedTypeSet::BOOLEAN,
                    TrackedTypeSet::NULL,
                    TrackedTypeSet::UNDEFINED,
                    TrackedTypeSet::OBJECT,
                    TrackedTypeSet::FUNCTION,
                ] {
                    if types.contains(primitive) {
                        variants.push(Self::Known(primitive));
                    }
                }
                if variants.is_empty() {
                    vec![Self::Never]
                } else {
                    variants
                }
            }
            other => vec![other],
        }
    }
}

impl fmt::Display for CheckedType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("any"),
            Self::Unknown => f.write_str("unknown"),
            Self::UnknownNonNull => f.write_str("unknown (non-null)"),
            Self::Never => f.write_str("never"),
            Self::Known(types) => f.write_str(&types.labels().join(" | ")),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckDiagnostic {
    pub span: TextSpan,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AmbientTypeBinding {
    pub symbol: SymbolId,
    pub ty: CheckedType,
    pub portable_shape_texts: Vec<String>,
}

impl AmbientTypeBinding {
    pub(crate) fn new(symbol: SymbolId, ty: CheckedType) -> Self {
        Self {
            symbol,
            ty,
            portable_shape_texts: Vec::new(),
        }
    }

    pub(crate) fn with_shape_texts(
        symbol: SymbolId,
        ty: CheckedType,
        portable_shape_texts: Vec<String>,
    ) -> Self {
        Self {
            symbol,
            ty,
            portable_shape_texts,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmbientDeclarationSource {
    pub file_id: FileId,
    pub text: String,
    pub parse_goal: ParseGoal,
}

impl AmbientDeclarationSource {
    pub fn script(file_id: FileId, text: impl Into<String>) -> Self {
        Self {
            file_id,
            text: text.into(),
            parse_goal: ParseGoal::Script,
        }
    }

    pub fn module(file_id: FileId, text: impl Into<String>) -> Self {
        Self {
            file_id,
            text: text.into(),
            parse_goal: ParseGoal::Module,
        }
    }

    fn parse_options(&self) -> ParseOptions {
        ParseOptions::typescript(self.parse_goal, JsxMode::Disabled)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbientDeclarationStage {
    Parse,
    Bind,
    Check,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AmbientDeclarationError {
    pub file_id: FileId,
    pub stage: AmbientDeclarationStage,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct PreparedAmbientDeclarations {
    binding_specs: Vec<AmbientBindingSpec>,
    symbols: BTreeMap<String, PreparedAmbientSymbol>,
}

impl PreparedAmbientDeclarations {
    pub fn is_empty(&self) -> bool {
        self.binding_specs.is_empty()
    }

    pub fn bind_source(&self, source: &SourceText, parsed: &ParsedSource) -> BoundSource {
        if self.binding_specs.is_empty() {
            super::binder::bind_parsed_source(source, parsed)
        } else {
            let bindings = self
                .binding_specs
                .iter()
                .map(AmbientBindingSpec::to_binding)
                .collect::<Vec<_>>();
            bind_parsed_source_with_ambient_bindings(source, parsed, &bindings)
        }
    }
}

impl PreparedAmbientDeclarations {
    pub fn check_source(
        &self,
        source: &SourceText,
        parsed: &ParsedSource,
        bound: &BoundSource,
    ) -> CheckedSource {
        let ambient = self
            .symbols
            .values()
            .filter_map(|symbol| symbol.reify(bound))
            .collect::<Vec<_>>();
        if ambient.is_empty() {
            check_parsed_source(source, parsed, bound)
        } else {
            check_parsed_source_with_ambient_symbols(source, parsed, bound, &ambient)
        }
    }

    pub(crate) fn bind_source_with_additional_bindings(
        &self,
        source: &SourceText,
        parsed: &ParsedSource,
        additional: &[AmbientBinding],
    ) -> BoundSource {
        if self.binding_specs.is_empty() && additional.is_empty() {
            return super::binder::bind_parsed_source(source, parsed);
        }

        let mut bindings = self
            .binding_specs
            .iter()
            .map(AmbientBindingSpec::to_binding)
            .collect::<Vec<_>>();
        bindings.extend(additional.iter().map(|binding| AmbientBinding {
            name: binding.name.clone(),
            kind: binding.kind,
            type_only: binding.type_only,
            placement: binding.placement,
        }));
        bind_parsed_source_with_ambient_bindings(source, parsed, &bindings)
    }

    pub(crate) fn check_source_with_additional_types(
        &self,
        source: &SourceText,
        parsed: &ParsedSource,
        bound: &BoundSource,
        additional: &[AmbientTypeBinding],
    ) -> CheckedSource {
        let mut ambient = self
            .symbols
            .values()
            .filter_map(|symbol| symbol.reify(bound))
            .collect::<Vec<_>>();
        ambient.extend(ambient_symbol_metadata_from_type_bindings(bound, additional));
        if ambient.is_empty() {
            check_parsed_source(source, parsed, bound)
        } else {
            check_parsed_source_with_ambient_symbols(source, parsed, bound, &ambient)
        }
    }
}

fn ambient_symbol_metadata_from_type_bindings(
    bound: &BoundSource,
    ambient_types: &[AmbientTypeBinding],
) -> Vec<AmbientSymbolMetadata> {
    ambient_types
        .iter()
        .map(|binding| AmbientSymbolMetadata {
            symbol: binding.symbol,
            ty: binding.ty,
            binding_shape: None,
            portable_type_parameters: Vec::new(),
            portable_shape_texts: binding.portable_shape_texts.clone(),
            receiver_shape: ambient_receiver_shape_from_type_texts(
                bound,
                &binding.portable_shape_texts,
            ),
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: false,
        })
        .collect()
}

fn ambient_receiver_shape_from_type_texts(
    bound: &BoundSource,
    portable_shape_texts: &[String],
) -> Option<ExactReceiverBindingShape> {
    if portable_shape_texts.len() != 1 {
        return None;
    }
    let text = portable_shape_texts[0].trim();
    bound.resolve_symbol(bound.root_scope, text)
        .map(ExactReceiverBindingShape::exact)
}

fn builtin_callable_parameter(ty: CheckedType, optional: bool, rest: bool) -> CallableParameter {
    CallableParameter::new(SignatureType::concrete(ty), optional, rest)
}

fn builtin_call_signature_record(
    return_type: CheckedType,
    parameters: Vec<CallableParameter>,
) -> CallableSignatureRecord {
    CallableSignatureRecord::new(
        CallableSignature::call(
            SignatureType::concrete(return_type),
            parameters,
            Vec::new(),
        ),
        None,
        false,
        None,
        ScopeId::new(0),
    )
}

fn builtin_construct_signature_record(
    return_type: CheckedType,
    parameters: Vec<CallableParameter>,
) -> CallableSignatureRecord {
    CallableSignatureRecord::new(
        CallableSignature::construct(
            SignatureType::concrete(return_type),
            parameters,
            Vec::new(),
        ),
        None,
        false,
        None,
        ScopeId::new(0),
    )
}

fn builtin_type_parameter(name: &str) -> GenericTypeParameter {
    GenericTypeParameter {
        name: name.to_string(),
        constraint: None,
        default: None,
    }
}

fn builtin_function_shape() -> PatternBindingShape {
    PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::FUNCTION))
}

fn builtin_object_binding_shape(method_names: &[&str], ty: CheckedType) -> PatternBindingShape {
    let mut properties = BTreeMap::new();
    for name in method_names {
        properties.insert((*name).to_string(), builtin_function_shape());
    }
    PatternBindingShape::object(properties).with_type(ty)
}

fn builtin_object_receiver_shape(
    symbol: SymbolId,
    method_names: &[&str],
) -> ExactReceiverBindingShape {
    let mut properties = BTreeMap::new();
    for name in method_names {
        properties.insert((*name).to_string(), ExactReceiverBindingShape::unknown());
    }
    ExactReceiverBindingShape::object(Some(symbol), properties)
}

fn builtin_typed_array_type_names() -> &'static [&'static str] {
    &[
        "Int8Array",
        "Uint8Array",
        "Uint8ClampedArray",
        "Int16Array",
        "Uint16Array",
        "Int32Array",
        "Uint32Array",
        "Float32Array",
        "Float64Array",
        "BigInt64Array",
        "BigUint64Array",
    ]
}

fn builtin_ambient_symbols(bound: &BoundSource) -> Vec<AmbientSymbolMetadata> {
    let mut builtins = Vec::new();

    if let Some(vthread_symbol) = bound.resolve_symbol(bound.root_scope, "VThread") {
        let mut receiver_members = BTreeMap::new();
        receiver_members.insert("run".to_string(), ReceiverMethodProofKind::ClassMethod);

        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "run".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(
                        CheckedType::Known(TrackedTypeSet::FUNCTION),
                        false,
                        false,
                    ),
                    builtin_callable_parameter(CheckedType::Any, false, true),
                ],
            )],
        );

        builtins.push(AmbientSymbolMetadata {
            symbol: vthread_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::OBJECT,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(vthread_symbol)),
            callable_signatures: vec![builtin_construct_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                Vec::new(),
            )],
            receiver_members,
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    if let Some(function_symbol) = bound.resolve_symbol(bound.root_scope, "Function") {
        builtins.push(AmbientSymbolMetadata {
            symbol: function_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::FUNCTION,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(function_symbol)),
            callable_signatures: vec![builtin_construct_signature_record(
                CheckedType::Known(TrackedTypeSet::FUNCTION),
                vec![builtin_callable_parameter(CheckedType::Any, false, true)],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    if let Some(eval_symbol) = bound.resolve_symbol(bound.root_scope, "eval") {
        builtins.push(AmbientSymbolMetadata {
            symbol: eval_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::FUNCTION,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(eval_symbol)),
            callable_signatures: vec![builtin_call_signature_record(
                CheckedType::Any,
                vec![builtin_callable_parameter(CheckedType::Any, false, false)],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    if let Some(require_symbol) = bound.resolve_symbol(bound.root_scope, "require") {
        builtins.push(AmbientSymbolMetadata {
            symbol: require_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::FUNCTION,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(require_symbol)),
            callable_signatures: vec![builtin_call_signature_record(
                CheckedType::Any,
                vec![builtin_callable_parameter(CheckedType::Any, false, false)],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    if let Some(process_symbol) = bound.resolve_symbol(bound.root_scope, "process") {
        builtins.push(AmbientSymbolMetadata {
            symbol: process_symbol,
            ty: CheckedType::Any,
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Any)),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: None,
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    if let Some(promise_symbol) = bound.resolve_symbol(bound.root_scope, "Promise") {
        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "all".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![builtin_callable_parameter(
                    CheckedType::Known(TrackedTypeSet::OBJECT),
                    false,
                    false,
                )],
            )],
        );

        builtins.push(AmbientSymbolMetadata {
            symbol: promise_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(builtin_object_binding_shape(
                &["all"],
                CheckedType::Known(TrackedTypeSet::FUNCTION),
            )),
            portable_type_parameters: vec![builtin_type_parameter("T")],
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(builtin_object_receiver_shape(promise_symbol, &["all"])),
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    if let Some(console_symbol) = bound.resolve_symbol(bound.root_scope, "console") {
        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "log".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::UNDEFINED),
                vec![builtin_callable_parameter(CheckedType::Any, false, true)],
            )],
        );

        builtins.push(AmbientSymbolMetadata {
            symbol: console_symbol,
            ty: CheckedType::Known(TrackedTypeSet::OBJECT),
            binding_shape: Some(builtin_object_binding_shape(
                &["log"],
                CheckedType::Known(TrackedTypeSet::OBJECT),
            )),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(builtin_object_receiver_shape(console_symbol, &["log"])),
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    if let Some(object_symbol) = bound.resolve_symbol(bound.root_scope, "Object") {
        let methods = [
            "setPrototypeOf",
            "defineProperty",
            "defineProperties",
            "getPrototypeOf",
            "getOwnPropertyDescriptor",
            "getOwnPropertyDescriptors",
        ];
        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "setPrototypeOf".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "defineProperty".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "defineProperties".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "getPrototypeOf".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT.union(TrackedTypeSet::NULL)),
                vec![builtin_callable_parameter(CheckedType::Any, false, false)],
            )],
        );
        receiver_callable_signatures.insert(
            "getOwnPropertyDescriptor".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT.union(TrackedTypeSet::UNDEFINED)),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "getOwnPropertyDescriptors".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![builtin_callable_parameter(CheckedType::Any, false, false)],
            )],
        );

        builtins.push(AmbientSymbolMetadata {
            symbol: object_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(builtin_object_binding_shape(
                &methods,
                CheckedType::Known(TrackedTypeSet::FUNCTION),
            )),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(builtin_object_receiver_shape(object_symbol, &methods)),
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    if let Some(reflect_symbol) = bound.resolve_symbol(bound.root_scope, "Reflect") {
        let methods = [
            "setPrototypeOf",
            "defineProperty",
            "deleteProperty",
            "getPrototypeOf",
            "getOwnPropertyDescriptor",
            "get",
            "set",
            "has",
        ];
        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "setPrototypeOf".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::BOOLEAN),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "defineProperty".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::BOOLEAN),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "deleteProperty".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::BOOLEAN),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "getPrototypeOf".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT.union(TrackedTypeSet::NULL)),
                vec![builtin_callable_parameter(CheckedType::Any, false, false)],
            )],
        );
        receiver_callable_signatures.insert(
            "getOwnPropertyDescriptor".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT.union(TrackedTypeSet::UNDEFINED)),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "get".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Any,
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, true, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "set".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::BOOLEAN),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, true, false),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "has".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::BOOLEAN),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Any, false, false),
                ],
            )],
        );

        builtins.push(AmbientSymbolMetadata {
            symbol: reflect_symbol,
            ty: CheckedType::Known(TrackedTypeSet::OBJECT),
            binding_shape: Some(builtin_object_binding_shape(
                &methods,
                CheckedType::Known(TrackedTypeSet::OBJECT),
            )),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(builtin_object_receiver_shape(reflect_symbol, &methods)),
            callable_signatures: Vec::new(),
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    if let Some(array_buffer_symbol) = bound.resolve_symbol(bound.root_scope, "ArrayBuffer") {
        builtins.push(AmbientSymbolMetadata {
            symbol: array_buffer_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::OBJECT,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(array_buffer_symbol)),
            callable_signatures: vec![builtin_construct_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![builtin_callable_parameter(
                    CheckedType::Known(TrackedTypeSet::NUMBER),
                    false,
                    false,
                )],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    if let Some(data_view_symbol) = bound.resolve_symbol(bound.root_scope, "DataView") {
        let mut receiver_callable_signatures = BTreeMap::new();
        receiver_callable_signatures.insert(
            "getInt8".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::NUMBER),
                vec![builtin_callable_parameter(
                    CheckedType::Known(TrackedTypeSet::NUMBER),
                    false,
                    false,
                )],
            )],
        );
        receiver_callable_signatures.insert(
            "getUint8".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::NUMBER),
                vec![builtin_callable_parameter(
                    CheckedType::Known(TrackedTypeSet::NUMBER),
                    false,
                    false,
                )],
            )],
        );
        for name in [
            "getInt16",
            "getUint16",
            "getInt32",
            "getUint32",
            "getFloat32",
            "getFloat64",
            "getBigInt64",
            "getBigUint64",
        ] {
            receiver_callable_signatures.insert(
                name.to_string(),
                vec![builtin_call_signature_record(
                    if name.starts_with("getBig") {
                        CheckedType::Unknown
                    } else {
                        CheckedType::Known(TrackedTypeSet::NUMBER)
                    },
                    vec![
                        builtin_callable_parameter(
                            CheckedType::Known(TrackedTypeSet::NUMBER),
                            false,
                            false,
                        ),
                        builtin_callable_parameter(
                            CheckedType::Known(TrackedTypeSet::BOOLEAN),
                            true,
                            false,
                        ),
                    ],
                )],
            );
        }
        receiver_callable_signatures.insert(
            "setInt8".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::UNDEFINED),
                vec![
                    builtin_callable_parameter(
                        CheckedType::Known(TrackedTypeSet::NUMBER),
                        false,
                        false,
                    ),
                    builtin_callable_parameter(
                        CheckedType::Known(TrackedTypeSet::NUMBER),
                        false,
                        false,
                    ),
                ],
            )],
        );
        receiver_callable_signatures.insert(
            "setUint8".to_string(),
            vec![builtin_call_signature_record(
                CheckedType::Known(TrackedTypeSet::UNDEFINED),
                vec![
                    builtin_callable_parameter(
                        CheckedType::Known(TrackedTypeSet::NUMBER),
                        false,
                        false,
                    ),
                    builtin_callable_parameter(
                        CheckedType::Known(TrackedTypeSet::NUMBER),
                        false,
                        false,
                    ),
                ],
            )],
        );
        for name in [
            "setInt16",
            "setUint16",
            "setInt32",
            "setUint32",
            "setFloat32",
            "setFloat64",
            "setBigInt64",
            "setBigUint64",
        ] {
            receiver_callable_signatures.insert(
                name.to_string(),
                vec![builtin_call_signature_record(
                    CheckedType::Known(TrackedTypeSet::UNDEFINED),
                    vec![
                        builtin_callable_parameter(
                            CheckedType::Known(TrackedTypeSet::NUMBER),
                            false,
                            false,
                        ),
                        builtin_callable_parameter(
                            if name.starts_with("setBig") {
                                CheckedType::Unknown
                            } else {
                                CheckedType::Known(TrackedTypeSet::NUMBER)
                            },
                            false,
                            false,
                        ),
                        builtin_callable_parameter(
                            CheckedType::Known(TrackedTypeSet::BOOLEAN),
                            true,
                            false,
                        ),
                    ],
                )],
            );
        }

        builtins.push(AmbientSymbolMetadata {
            symbol: data_view_symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::OBJECT,
            ))),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::exact(data_view_symbol)),
            callable_signatures: vec![builtin_construct_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(CheckedType::Any, false, false),
                    builtin_callable_parameter(CheckedType::Known(TrackedTypeSet::NUMBER), true, false),
                    builtin_callable_parameter(CheckedType::Known(TrackedTypeSet::NUMBER), true, false),
                ],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures,
            builtin: true,
        });
    }

    for name in builtin_typed_array_type_names() {
        let Some(symbol) = bound.resolve_symbol(bound.root_scope, name) else {
            continue;
        };
        let Some(metadata) = builtin_runtime_length_metadata_for_type_name(name) else {
            continue;
        };
        builtins.push(AmbientSymbolMetadata {
            symbol,
            ty: CheckedType::Known(TrackedTypeSet::FUNCTION),
            binding_shape: Some(PatternBindingShape::array_with_runtime_length(
                Vec::new(),
                Some(builtin_typed_array_element_shape(name)),
                Some(metadata),
            )),
            portable_type_parameters: Vec::new(),
            portable_shape_texts: Vec::new(),
            receiver_shape: Some(ExactReceiverBindingShape::array(
                Some(symbol),
                Vec::new(),
                Some(ExactReceiverBindingShape::unknown()),
            )),
            callable_signatures: vec![builtin_construct_signature_record(
                CheckedType::Known(TrackedTypeSet::OBJECT),
                vec![
                    builtin_callable_parameter(CheckedType::Any, true, false),
                    builtin_callable_parameter(CheckedType::Any, true, false),
                    builtin_callable_parameter(CheckedType::Any, true, false),
                ],
            )],
            receiver_members: BTreeMap::new(),
            receiver_properties: BTreeMap::new(),
            receiver_callable_signatures: BTreeMap::new(),
            builtin: true,
        });
    }

    builtins
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AmbientBindingSpec {
    qualified_name: String,
    kind: DeclarationKind,
    type_only: bool,
}

impl AmbientBindingSpec {
    fn to_binding(&self) -> AmbientBinding {
        AmbientBinding::new(self.qualified_name.clone(), self.kind, self.type_only)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AmbientDescriptorPath {
    segments: Vec<String>,
}

impl AmbientDescriptorPath {
    fn root(name: impl Into<String>) -> Self {
        Self {
            segments: vec![name.into()],
        }
    }

    fn child(&self, name: impl Into<String>) -> Self {
        let mut segments = self.segments.clone();
        segments.push(name.into());
        Self { segments }
    }

    fn qualified_name(&self) -> String {
        self.segments.join(".")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DeclarationSkeleton {
    binding_specs: Vec<AmbientBindingSpec>,
    paths: Vec<AmbientDescriptorPath>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreparedAmbientSymbol {
    qualified_name: String,
    declared_type: CheckedType,
    binding_shape: Option<PatternBindingShape>,
    portable_type_parameters: Vec<GenericTypeParameter>,
    portable_shape_texts: Vec<String>,
    receiver_shape: Option<PortableReceiverBindingShape>,
    callable_signatures: Vec<PortableCallableSignatureRecord>,
    receiver_members: BTreeMap<String, ReceiverMethodProofKind>,
    receiver_properties: BTreeMap<String, ReceiverPropertyProofKind>,
    receiver_callable_signatures: BTreeMap<String, Vec<PortableCallableSignatureRecord>>,
}

impl PreparedAmbientSymbol {
    fn reify(&self, bound: &BoundSource) -> Option<AmbientSymbolMetadata> {
        let symbol = bound.resolve_symbol(bound.root_scope, &self.qualified_name)?;
        let name_to_symbol = prepared_symbol_name_map(bound);
        Some(AmbientSymbolMetadata {
            symbol,
            ty: self.declared_type,
            binding_shape: self.binding_shape.clone(),
            portable_type_parameters: self
                .portable_type_parameters
                .iter()
                .map(|parameter| parameter.with_scope(bound.root_scope))
                .collect(),
            portable_shape_texts: self.portable_shape_texts.clone(),
            receiver_shape: self
                .receiver_shape
                .as_ref()
                .map(|shape| shape.reify(&name_to_symbol)),
            callable_signatures: self
                .callable_signatures
                .iter()
                .map(|record| record.reify(&name_to_symbol, bound.root_scope))
                .collect(),
            receiver_members: self.receiver_members.clone(),
            receiver_properties: self.receiver_properties.clone(),
            receiver_callable_signatures: self
                .receiver_callable_signatures
                .iter()
                .map(|(name, records)| {
                    (
                        name.clone(),
                        records
                            .iter()
                            .map(|record| record.reify(&name_to_symbol, bound.root_scope))
                            .collect(),
                    )
                })
                .collect(),
            builtin: false,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PortableReceiverBindingShape {
    exact_symbol: Option<String>,
    type_arguments: Vec<PortableReceiverTypeArgumentBinding>,
    properties: BTreeMap<String, PortableReceiverBindingShape>,
    string_index: Option<Box<PortableReceiverBindingShape>>,
    numeric_index: Option<Box<PortableReceiverBindingShape>>,
    elements: Vec<PortableReceiverBindingShape>,
    rest_element: Option<Box<PortableReceiverBindingShape>>,
}

impl PortableReceiverBindingShape {
    fn from_exact_shape(
        shape: &ExactReceiverBindingShape,
        symbol_names: &BTreeMap<SymbolId, String>,
    ) -> Self {
        Self {
            exact_symbol: shape
                .exact_symbol
                .and_then(|symbol| symbol_names.get(&symbol).cloned()),
            type_arguments: shape
                .type_arguments
                .iter()
                .map(|argument| {
                    PortableReceiverTypeArgumentBinding::from_binding(argument, symbol_names)
                })
                .collect(),
            properties: shape
                .properties
                .iter()
                .map(|(name, shape)| {
                    (
                        name.clone(),
                        PortableReceiverBindingShape::from_exact_shape(shape, symbol_names),
                    )
                })
                .collect(),
            string_index: shape.string_index.as_deref().map(|shape| {
                Box::new(PortableReceiverBindingShape::from_exact_shape(
                    shape,
                    symbol_names,
                ))
            }),
            numeric_index: shape.numeric_index.as_deref().map(|shape| {
                Box::new(PortableReceiverBindingShape::from_exact_shape(
                    shape,
                    symbol_names,
                ))
            }),
            elements: shape
                .elements
                .iter()
                .map(|shape| PortableReceiverBindingShape::from_exact_shape(shape, symbol_names))
                .collect(),
            rest_element: shape.rest_element.as_deref().map(|shape| {
                Box::new(PortableReceiverBindingShape::from_exact_shape(
                    shape,
                    symbol_names,
                ))
            }),
        }
    }

    fn reify(&self, name_to_symbol: &BTreeMap<String, SymbolId>) -> ExactReceiverBindingShape {
        ExactReceiverBindingShape {
            exact_symbol: self
                .exact_symbol
                .as_ref()
                .and_then(|name| name_to_symbol.get(name))
                .copied(),
            type_arguments: self
                .type_arguments
                .iter()
                .map(|argument| argument.reify(name_to_symbol))
                .collect(),
            properties: self
                .properties
                .iter()
                .map(|(name, shape)| (name.clone(), shape.reify(name_to_symbol)))
                .collect(),
            string_index: self
                .string_index
                .as_deref()
                .map(|shape| Box::new(shape.reify(name_to_symbol))),
            numeric_index: self
                .numeric_index
                .as_deref()
                .map(|shape| Box::new(shape.reify(name_to_symbol))),
            elements: self
                .elements
                .iter()
                .map(|shape| shape.reify(name_to_symbol))
                .collect(),
            rest_element: self
                .rest_element
                .as_deref()
                .map(|shape| Box::new(shape.reify(name_to_symbol))),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PortableReceiverTypeArgumentBinding {
    name: String,
    ty: CheckedType,
    shape: PatternBindingShape,
    receiver_shape: PortableReceiverBindingShape,
}

impl PortableReceiverTypeArgumentBinding {
    fn from_binding(
        binding: &ReceiverTypeArgumentBinding,
        symbol_names: &BTreeMap<SymbolId, String>,
    ) -> Self {
        Self {
            name: binding.name.clone(),
            ty: binding.ty,
            shape: binding.shape.clone(),
            receiver_shape: PortableReceiverBindingShape::from_exact_shape(
                &binding.receiver_shape,
                symbol_names,
            ),
        }
    }

    fn reify(&self, name_to_symbol: &BTreeMap<String, SymbolId>) -> ReceiverTypeArgumentBinding {
        ReceiverTypeArgumentBinding {
            name: self.name.clone(),
            ty: self.ty,
            shape: self.shape.clone(),
            receiver_shape: self.receiver_shape.reify(name_to_symbol),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PortableCallableSignatureRecord {
    signature: CallableSignature,
    predicate: Option<PredicateSignature>,
    has_body: bool,
    return_type_text: Option<String>,
    return_shape: Option<PatternBindingShape>,
    return_receiver_shape: Option<PortableReceiverBindingShape>,
}

impl PortableCallableSignatureRecord {
    fn reify(
        &self,
        name_to_symbol: &BTreeMap<String, SymbolId>,
        scope: ScopeId,
    ) -> CallableSignatureRecord {
        CallableSignatureRecord::new(
            self.signature.clone().with_type_parameter_scope(scope),
            self.predicate,
            self.has_body,
            None,
            scope,
        )
        .with_portable_return_metadata(
            self.return_type_text.clone(),
            self.return_shape.clone(),
            self.return_receiver_shape
                .as_ref()
                .map(|shape| shape.reify(name_to_symbol)),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct AmbientSymbolMetadata {
    symbol: SymbolId,
    ty: CheckedType,
    binding_shape: Option<PatternBindingShape>,
    portable_type_parameters: Vec<GenericTypeParameter>,
    portable_shape_texts: Vec<String>,
    receiver_shape: Option<ExactReceiverBindingShape>,
    callable_signatures: Vec<CallableSignatureRecord>,
    receiver_members: BTreeMap<String, ReceiverMethodProofKind>,
    receiver_properties: BTreeMap<String, ReceiverPropertyProofKind>,
    receiver_callable_signatures: BTreeMap<String, Vec<CallableSignatureRecord>>,
    builtin: bool,
}

#[derive(Clone, Debug)]
struct PreparedAmbientFile {
    source: SourceText,
    parsed: ParsedSource,
    bound: BoundSource,
}

impl PreparedAmbientFile {
    fn parse(source: &AmbientDeclarationSource) -> Result<Self, AmbientDeclarationError> {
        let source_text = SourceText::new(source.file_id, source.text.clone());
        let parsed =
            super::parser::parse_source(&source_text, source.parse_options()).map_err(|error| {
                AmbientDeclarationError {
                    file_id: source.file_id,
                    stage: AmbientDeclarationStage::Parse,
                    message: format!("{error:?}"),
                }
            })?;
        if parsed.has_errors() {
            let message = parsed
                .parse_diagnostics
                .first()
                .map(|diagnostic| diagnostic.message.clone())
                .or_else(|| {
                    parsed
                        .lex_diagnostics
                        .first()
                        .map(|diagnostic| format!("{:?}", diagnostic.kind))
                })
                .unwrap_or_else(|| "ambient declaration parse failed".to_string());
            return Err(AmbientDeclarationError {
                file_id: source.file_id,
                stage: AmbientDeclarationStage::Parse,
                message,
            });
        }
        let bound = super::binder::bind_parsed_source(&source_text, &parsed);
        if let Some(diagnostic) = bound.diagnostics.first() {
            return Err(AmbientDeclarationError {
                file_id: source.file_id,
                stage: AmbientDeclarationStage::Bind,
                message: diagnostic.message.clone(),
            });
        }
        Ok(Self {
            source: source_text,
            parsed,
            bound,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedReference {
    pub name: String,
    pub span: TextSpan,
    pub symbol: Option<SymbolId>,
    pub ty: CheckedType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedSpecializationEvidence {
    pub span: TextSpan,
    pub evidence: SpecializationEvidence,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedBoundsCheckEvidence {
    pub span: TextSpan,
    pub kind: CheckedBoundsCheckEvidenceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedBoundsCheckEvidenceKind {
    FixedLength { index: u32, length: u32 },
    RuntimeLength { metadata: IndexedLengthMetadataKind },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexedLengthMetadataKind {
    ArrayObjectLength,
    TypedArrayElementLength,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckedCallTargetEvidenceKind {
    ExactLocalSymbol {
        symbol: SymbolId,
    },
    ReceiverMethod {
        receiver_type: SymbolId,
        member_name: String,
        proof_kind: ReceiverMethodProofKind,
        guard_requirement: ReceiverSlotGuardRequirement,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverMethodProofKind {
    ClassMethod,
    InterfaceMethod,
    InterfaceFunctionProperty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverPropertyProofKind {
    ClassDataProperty,
    InterfaceDataProperty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedCallTargetEvidence {
    pub span: TextSpan,
    pub kind: CheckedCallTargetEvidenceKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckedMemberSlotEvidenceKind {
    ReceiverMethod {
        receiver_type: SymbolId,
        member_name: String,
        proof_kind: ReceiverMethodProofKind,
        guard_requirement: ReceiverSlotGuardRequirement,
    },
    ReceiverProperty {
        receiver_type: SymbolId,
        member_name: String,
        proof_kind: ReceiverPropertyProofKind,
        guard_requirement: ReceiverSlotGuardRequirement,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedMemberSlotEvidence {
    pub span: TextSpan,
    pub kind: CheckedMemberSlotEvidenceKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckedExactReceiverEvidence {
    pub span: TextSpan,
    pub receiver_type: SymbolId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckedSourceArrayRepresentationKind {
    Number,
    String,
    Boolean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckedSourceArrayRepresentationEvidence {
    pub span: TextSpan,
    pub kind: CheckedSourceArrayRepresentationKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedSource {
    pub symbol_names: Vec<String>,
    pub symbol_types: Vec<CheckedType>,
    pub receiver_types: Vec<Option<SymbolId>>,
    receiver_binding_shapes: Vec<Option<ExactReceiverBindingShape>>,
    builtin_symbols: Vec<bool>,
    pub references: Vec<CheckedReference>,
    pub expression_types: BTreeMap<(usize, usize), CheckedType>,
    pub declaration_symbols: BTreeMap<(usize, usize), SymbolId>,
    pub specialization_evidence: Vec<CheckedSpecializationEvidence>,
    pub bounds_check_evidence: Vec<CheckedBoundsCheckEvidence>,
    pub call_target_evidence: Vec<CheckedCallTargetEvidence>,
    pub member_slot_evidence: Vec<CheckedMemberSlotEvidence>,
    pub exact_receiver_evidence: Vec<CheckedExactReceiverEvidence>,
    pub source_array_representation_evidence: Vec<CheckedSourceArrayRepresentationEvidence>,
    pub diagnostics: Vec<CheckDiagnostic>,
}

impl CheckedSource {
    pub fn symbol_name(&self, symbol: SymbolId) -> Option<&str> {
        self.symbol_names.get(symbol.raw()).map(String::as_str)
    }

    pub fn declared_type(&self, symbol: SymbolId) -> CheckedType {
        self.symbol_types[symbol.raw()]
    }

    pub fn receiver_type(&self, symbol: SymbolId) -> Option<SymbolId> {
        self.receiver_types.get(symbol.raw()).copied().flatten()
    }

    pub fn is_builtin_symbol(&self, symbol: SymbolId) -> bool {
        self.builtin_symbols.get(symbol.raw()).copied().unwrap_or(false)
    }

    pub fn builtin_symbol_name(&self, symbol: SymbolId) -> Option<&str> {
        self.is_builtin_symbol(symbol)
            .then(|| self.symbol_name(symbol))
            .flatten()
    }

    pub fn indexed_receiver_type(&self, symbol: SymbolId) -> Option<SymbolId> {
        self.receiver_binding_shapes
            .get(symbol.raw())
            .and_then(|shape| shape.as_ref())
            .and_then(ExactReceiverBindingShape::indexed_access_exact_symbol)
    }

    pub fn references_for_symbol(
        &self,
        symbol: SymbolId,
    ) -> impl Iterator<Item = &CheckedReference> + '_ {
        self.references
            .iter()
            .filter(move |reference| reference.symbol == Some(symbol))
    }

    pub fn reference_for_span(&self, span: TextSpan) -> Option<&CheckedReference> {
        self.references
            .iter()
            .find(|reference| reference.span == span)
    }

    pub fn reference_symbol_for_span(&self, span: TextSpan) -> Option<SymbolId> {
        self.reference_for_span(span)
            .and_then(|reference| reference.symbol)
    }

    pub fn expression_type_for_span(&self, span: TextSpan) -> Option<CheckedType> {
        self.expression_types
            .get(&(span.start().raw(), span.end().raw()))
            .copied()
    }

    pub fn binding_symbol_for_span(&self, span: TextSpan) -> Option<SymbolId> {
        self.declaration_symbols
            .get(&(span.start().raw(), span.end().raw()))
            .copied()
    }

    pub fn specialization_evidence_for_span(
        &self,
        span: TextSpan,
    ) -> impl Iterator<Item = &CheckedSpecializationEvidence> + '_ {
        self.specialization_evidence
            .iter()
            .filter(move |fact| fact.span == span)
    }

    pub fn bounds_check_evidence_for_span(
        &self,
        span: TextSpan,
    ) -> impl Iterator<Item = &CheckedBoundsCheckEvidence> + '_ {
        self.bounds_check_evidence
            .iter()
            .filter(move |fact| fact.span == span)
    }

    pub fn call_target_evidence_for_span(
        &self,
        span: TextSpan,
    ) -> impl Iterator<Item = &CheckedCallTargetEvidence> + '_ {
        self.call_target_evidence
            .iter()
            .filter(move |fact| fact.span == span)
    }

    pub fn member_slot_evidence_for_span(
        &self,
        span: TextSpan,
    ) -> impl Iterator<Item = &CheckedMemberSlotEvidence> + '_ {
        self.member_slot_evidence
            .iter()
            .filter(move |fact| fact.span == span)
    }

    pub fn exact_receiver_type_for_span(&self, span: TextSpan) -> Option<SymbolId> {
        self.exact_receiver_evidence
            .iter()
            .find(|fact| fact.span == span)
            .map(|fact| fact.receiver_type)
    }

    pub fn source_array_representation_for_span(
        &self,
        span: TextSpan,
    ) -> Option<CheckedSourceArrayRepresentationKind> {
        self.source_array_representation_evidence
            .iter()
            .find(|fact| fact.span == span)
            .map(|fact| fact.kind)
    }
}

impl ExactReceiverBindingShape {
    fn indexed_access_exact_symbol(&self) -> Option<SymbolId> {
        self.elements
            .first()
            .or(self.rest_element.as_deref())
            .or(self.numeric_index.as_deref())
            .and_then(|shape| shape.exact_symbol)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiverMethodSlotGuardKind {
    ClassMethodSlot,
    InterfaceMethodSlot,
    InterfaceCallablePropertySlot,
    ClassDataPropertySlot,
    InterfaceDataPropertySlot,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReceiverSlotGuardRequirement {
    pub prototype_version: bool,
    pub descriptor_version: bool,
}

impl ReceiverSlotGuardRequirement {
    pub const NONE: Self = Self {
        prototype_version: false,
        descriptor_version: false,
    };

    pub const fn prototype_version() -> Self {
        Self {
            prototype_version: true,
            descriptor_version: false,
        }
    }

    pub const fn descriptor_version() -> Self {
        Self {
            prototype_version: false,
            descriptor_version: true,
        }
    }

    pub const fn union(self, other: Self) -> Self {
        Self {
            prototype_version: self.prototype_version || other.prototype_version,
            descriptor_version: self.descriptor_version || other.descriptor_version,
        }
    }

    pub const fn is_none(self) -> bool {
        !self.prototype_version && !self.descriptor_version
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverSlotVersionGuard {
    pub token_id: u32,
    pub expected_version: u32,
}

impl ReceiverSlotVersionGuard {
    pub const fn new(token_id: u32, expected_version: u32) -> Self {
        Self {
            token_id,
            expected_version,
        }
    }
}

impl ReceiverMethodProofKind {
    pub const fn required_slot_guard(self) -> ReceiverMethodSlotGuardKind {
        match self {
            Self::ClassMethod => ReceiverMethodSlotGuardKind::ClassMethodSlot,
            Self::InterfaceMethod => ReceiverMethodSlotGuardKind::InterfaceMethodSlot,
            Self::InterfaceFunctionProperty => {
                ReceiverMethodSlotGuardKind::InterfaceCallablePropertySlot
            }
        }
    }
}

impl ReceiverPropertyProofKind {
    pub const fn required_slot_guard(self) -> ReceiverMethodSlotGuardKind {
        match self {
            Self::ClassDataProperty => ReceiverMethodSlotGuardKind::ClassDataPropertySlot,
            Self::InterfaceDataProperty => ReceiverMethodSlotGuardKind::InterfaceDataPropertySlot,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverMethodSlotGuard {
    pub slot_id: u32,
    pub kind: ReceiverMethodSlotGuardKind,
    pub prototype_version: Option<ReceiverSlotVersionGuard>,
    pub descriptor_version: Option<ReceiverSlotVersionGuard>,
}

impl ReceiverMethodSlotGuard {
    pub const fn new(slot_id: u32, kind: ReceiverMethodSlotGuardKind) -> Self {
        Self {
            slot_id,
            kind,
            prototype_version: None,
            descriptor_version: None,
        }
    }

    pub const fn with_prototype_version(mut self, token_id: u32, expected_version: u32) -> Self {
        self.prototype_version = Some(ReceiverSlotVersionGuard::new(token_id, expected_version));
        self
    }

    pub const fn with_descriptor_version(mut self, token_id: u32, expected_version: u32) -> Self {
        self.descriptor_version = Some(ReceiverSlotVersionGuard::new(token_id, expected_version));
        self
    }

    pub const fn satisfies_requirement(self, requirement: ReceiverSlotGuardRequirement) -> bool {
        (!requirement.prototype_version || self.prototype_version.is_some())
            && (!requirement.descriptor_version || self.descriptor_version.is_some())
    }

    pub const fn has_runtime_version_guards(self) -> bool {
        self.prototype_version.is_some() || self.descriptor_version.is_some()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckedCallTargetLowering {
    ExactLocal {
        span: TextSpan,
        value: ValueId,
        target: KnownCallTarget,
    },
    GuardedReceiverMethod {
        span: TextSpan,
        value: ValueId,
        target: KnownCallTarget,
        slot_guard: ReceiverMethodSlotGuard,
    },
}

impl CheckedCallTargetLowering {
    pub const fn exact_local(span: TextSpan, value: ValueId, target: KnownCallTarget) -> Self {
        Self::ExactLocal {
            span,
            value,
            target,
        }
    }

    pub fn guarded_receiver_method(
        span: TextSpan,
        value: ValueId,
        target: KnownCallTarget,
        slot_guard: ReceiverMethodSlotGuard,
    ) -> Self {
        Self::GuardedReceiverMethod {
            span,
            value,
            target,
            slot_guard,
        }
    }
}

pub fn check_parsed_source(
    source: &SourceText,
    parsed: &ParsedSource,
    bound: &BoundSource,
) -> CheckedSource {
    Checker::new(source, parsed, bound).check()
}

pub(crate) fn check_parsed_source_with_ambient_types(
    source: &SourceText,
    parsed: &ParsedSource,
    bound: &BoundSource,
    ambient_types: &[AmbientTypeBinding],
) -> CheckedSource {
    Checker::new_with_ambient_types(source, parsed, bound, ambient_types).check()
}

fn check_parsed_source_with_ambient_symbols(
    source: &SourceText,
    parsed: &ParsedSource,
    bound: &BoundSource,
    ambient: &[AmbientSymbolMetadata],
) -> CheckedSource {
    Checker::new_with_ambient_symbols(source, parsed, bound, ambient).check()
}

pub fn prepare_ambient_declarations(
    declarations: &[AmbientDeclarationSource],
) -> Result<PreparedAmbientDeclarations, AmbientDeclarationError> {
    let files = declarations
        .iter()
        .map(PreparedAmbientFile::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let mut binding_specs = Vec::new();
    let mut file_skeletons = Vec::with_capacity(files.len());
    for file in &files {
        let skeleton = collect_declaration_skeleton(&file.bound);
        binding_specs.extend(skeleton.binding_specs.iter().cloned());
        file_skeletons.push(skeleton);
    }
    let mut prepared = PreparedAmbientDeclarations {
        binding_specs,
        symbols: BTreeMap::new(),
    };
    for _ in 0..4 {
        let mut next_symbols = BTreeMap::new();
        for (file, skeleton) in files.iter().zip(file_skeletons.iter()) {
            let bound = prepared.bind_source(&file.source, &file.parsed);
            if !bound.diagnostics.is_empty() {
                return Err(AmbientDeclarationError {
                    file_id: file.source.file_id(),
                    stage: AmbientDeclarationStage::Bind,
                    message: bound.diagnostics[0].message.clone(),
                });
            }
            let ambient = prepared
                .symbols
                .values()
                .filter_map(|symbol| symbol.reify(&bound))
                .collect::<Vec<_>>();
            let file_symbols = collect_prepared_ambient_symbols(
                &file.source,
                &file.parsed,
                &bound,
                &ambient,
                skeleton,
            );
            merge_prepared_symbol_maps(&mut next_symbols, file_symbols);
        }
        if next_symbols == prepared.symbols {
            prepared.symbols = next_symbols;
            return Ok(prepared);
        }
        prepared.symbols = next_symbols;
    }
    Ok(prepared)
}

fn collect_declaration_skeleton(bound: &BoundSource) -> DeclarationSkeleton {
    let mut skeleton = DeclarationSkeleton::default();
    for symbol in &bound.scope(bound.root_scope).symbols {
        let symbol = *symbol;
        let name = bound.symbol(symbol).name.clone();
        if name == "global" && bound.symbol(symbol).namespace_scope.is_some() {
            for (exported_name, child_symbol) in namespace_exported_symbols(bound, symbol) {
                collect_symbol_skeleton(
                    bound,
                    child_symbol,
                    AmbientDescriptorPath::root(exported_name),
                    &mut skeleton,
                );
            }
            continue;
        }
        collect_symbol_skeleton(
            bound,
            symbol,
            AmbientDescriptorPath::root(name),
            &mut skeleton,
        );
    }
    skeleton
}

fn collect_symbol_skeleton(
    bound: &BoundSource,
    symbol: SymbolId,
    path: AmbientDescriptorPath,
    skeleton: &mut DeclarationSkeleton,
) {
    let qualified_name = path.qualified_name();
    for declaration_id in &bound.symbol(symbol).declarations {
        let declaration = bound.declaration(*declaration_id);
        skeleton.binding_specs.push(AmbientBindingSpec {
            qualified_name: qualified_name.clone(),
            kind: declaration.kind,
            type_only: declaration.type_only,
        });
    }
    if !skeleton.paths.contains(&path) {
        skeleton.paths.push(path.clone());
    }
    for (exported_name, child_symbol) in namespace_exported_symbols(bound, symbol) {
        collect_symbol_skeleton(bound, child_symbol, path.child(exported_name), skeleton);
    }
}

fn namespace_exported_symbols(bound: &BoundSource, symbol: SymbolId) -> Vec<(String, SymbolId)> {
    let Some(namespace_scope) = bound.symbol(symbol).namespace_scope else {
        return Vec::new();
    };
    let mut exported = BTreeMap::new();
    for entry in &bound.exports {
        if entry.scope != namespace_scope {
            continue;
        }
        if !matches!(
            entry.kind,
            ExportEntryKind::Local | ExportEntryKind::Default
        ) {
            continue;
        }
        let Some(local_symbol) = entry.local_symbol else {
            continue;
        };
        exported
            .entry(entry.exported_name.clone())
            .or_insert(local_symbol);
    }
    exported.into_iter().collect()
}

fn collect_prepared_ambient_symbols(
    source: &SourceText,
    parsed: &ParsedSource,
    bound: &BoundSource,
    ambient: &[AmbientSymbolMetadata],
    skeleton: &DeclarationSkeleton,
) -> BTreeMap<String, PreparedAmbientSymbol> {
    let mut checker = Checker::new_with_ambient_symbols(source, parsed, bound, ambient);
    checker.collect_declared_types(parsed.root.as_ref(), bound.root_scope);
    checker.collect_callable_signatures(parsed.root.as_ref(), bound.root_scope);
    checker.collect_receiver_metadata(parsed.root.as_ref(), bound.root_scope);
    checker.collect_function_predicate_signatures(parsed.root.as_ref(), bound.root_scope);

    let symbol_names = collect_portable_symbol_names(bound, skeleton);
    let mut prepared: BTreeMap<String, PreparedAmbientSymbol> = BTreeMap::new();
    for path in &skeleton.paths {
        let Some(symbol) = resolve_descriptor_symbol(bound, path) else {
            continue;
        };
        let qualified_name = path.qualified_name();
        let declared_type = checker.checked.declared_type(symbol);
        let portable_type_parameters =
            portable_type_parameters_for_symbol(symbol, bound, &checker);
        let portable_shape_texts =
            portable_shape_texts_for_symbol(symbol, bound, &checker, &symbol_names);
        let binding_shape = {
            let mut visiting = BTreeSet::new();
            let shape = checker.resolve_symbol_binding_shape(symbol, &mut visiting);
            let shape = if matches!(shape.ty(), CheckedType::Unknown) {
                checker.static_shape_for_symbol(symbol)
            } else {
                shape
            };
            (!matches!(shape.ty(), CheckedType::Unknown)).then_some(shape)
        };
        let receiver_shape = {
            let mut visiting = BTreeSet::new();
            let shape = checker.resolve_symbol_receiver_binding_shape(symbol, &mut visiting);
            let shape = if shape.is_unknown() {
                checker.static_receiver_binding_shape(symbol)
            } else {
                shape
            };
            (!shape.is_unknown())
                .then(|| PortableReceiverBindingShape::from_exact_shape(&shape, &symbol_names))
        };
        let callable_signatures = checker
            .callable_signatures
            .get(&symbol)
            .map(|records| {
                records
                    .iter()
                    .map(|record| {
                        portable_callable_signature_record(record, &checker, &symbol_names)
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let receiver_callable_signatures = checker
            .receiver_callable_signatures
            .get(&symbol)
            .map(|members| {
                members
                    .iter()
                    .map(|(name, records)| {
                        (
                            name.clone(),
                            records
                                .iter()
                                .map(|record| {
                                    portable_callable_signature_record(
                                        record,
                                        &checker,
                                        &symbol_names,
                                    )
                                })
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<BTreeMap<_, _>>()
            })
            .unwrap_or_default();
        prepared
            .entry(qualified_name.clone())
            .and_modify(|current| {
                current.declared_type = current.declared_type.join(declared_type);
                current.binding_shape = merge_optional_binding_shapes(
                    current.binding_shape.clone(),
                    binding_shape.clone(),
                );
                if current.portable_type_parameters.is_empty() {
                    current.portable_type_parameters = portable_type_parameters.clone();
                }
                merge_string_list(&mut current.portable_shape_texts, portable_shape_texts.clone());
                current.receiver_shape = merge_optional_receiver_shapes(
                    current.receiver_shape.clone(),
                    receiver_shape.clone(),
                );
                merge_portable_signature_lists(
                    &mut current.callable_signatures,
                    &callable_signatures,
                );
                merge_string_map(
                    &mut current.receiver_members,
                    checker
                        .receiver_members
                        .get(&symbol)
                        .cloned()
                        .unwrap_or_default(),
                );
                merge_string_map(
                    &mut current.receiver_properties,
                    checker
                        .receiver_properties
                        .get(&symbol)
                        .cloned()
                        .unwrap_or_default(),
                );
                merge_portable_signature_map(
                    &mut current.receiver_callable_signatures,
                    receiver_callable_signatures.clone(),
                );
            })
            .or_insert_with(|| PreparedAmbientSymbol {
                qualified_name,
                declared_type,
                binding_shape,
                portable_type_parameters,
                portable_shape_texts,
                receiver_shape,
                callable_signatures,
                receiver_members: checker
                    .receiver_members
                    .get(&symbol)
                    .cloned()
                    .unwrap_or_default(),
                receiver_properties: checker
                    .receiver_properties
                    .get(&symbol)
                    .cloned()
                    .unwrap_or_default(),
                receiver_callable_signatures,
            });
    }
    prepared
}

fn resolve_descriptor_symbol(
    bound: &BoundSource,
    path: &AmbientDescriptorPath,
) -> Option<SymbolId> {
    let first = path.segments.first()?;
    let mut symbol = bound.resolve_symbol(bound.root_scope, first)?;
    for segment in path.segments.iter().skip(1) {
        let namespace_scope = bound.symbol(symbol).namespace_scope?;
        symbol = next_namespace_symbol(bound, namespace_scope, segment)?;
    }
    Some(symbol)
}

fn next_namespace_symbol(
    bound: &BoundSource,
    namespace_scope: ScopeId,
    segment: &str,
) -> Option<SymbolId> {
    bound.exports.iter().find_map(|entry| {
        (entry.scope == namespace_scope
            && matches!(
                entry.kind,
                ExportEntryKind::Local | ExportEntryKind::Default
            )
            && entry.exported_name == segment)
            .then_some(entry.local_symbol?)
    })
}

fn collect_portable_symbol_names(
    bound: &BoundSource,
    skeleton: &DeclarationSkeleton,
) -> BTreeMap<SymbolId, String> {
    let mut names = BTreeMap::new();
    for path in &skeleton.paths {
        if let Some(symbol) = resolve_descriptor_symbol(bound, path) {
            names.insert(symbol, path.qualified_name());
        }
    }
    for symbol in &bound.scope(bound.root_scope).symbols {
        names
            .entry(*symbol)
            .or_insert_with(|| bound.symbol(*symbol).name.clone());
    }
    if let Some(parent) = bound.scope(bound.root_scope).parent {
        for symbol in &bound.scope(parent).symbols {
            names
                .entry(*symbol)
                .or_insert_with(|| bound.symbol(*symbol).name.clone());
        }
    }
    names
}

fn portable_callable_signature_record(
    record: &CallableSignatureRecord,
    checker: &Checker<'_>,
    symbol_names: &BTreeMap<SymbolId, String>,
) -> PortableCallableSignatureRecord {
    let return_type_text = record
        .return_type_node
        .as_ref()
        .and_then(|node| portable_type_text(node, record.return_type_scope, checker, symbol_names));
    let (return_shape, return_receiver_shape) = if record.signature.type_parameters.is_empty() {
        if let Some(return_type_node) = record.return_type_node.as_ref() {
            let mut visiting = BTreeSet::new();
            let shape = checker.binding_shape_from_type_node_with_bindings(
                return_type_node,
                record.return_type_scope,
                &mut visiting,
                &[],
            );
            let mut visiting = BTreeSet::new();
            let receiver_shape = checker.receiver_binding_shape_from_type_node_with_bindings(
                return_type_node,
                record.return_type_scope,
                &mut visiting,
                &[],
            );
            (
                (!matches!(shape.ty(), CheckedType::Unknown)).then_some(shape),
                (!receiver_shape.is_unknown()).then(|| {
                    PortableReceiverBindingShape::from_exact_shape(&receiver_shape, symbol_names)
                }),
            )
        } else {
            (
                record.portable_return_shape.clone(),
                record.portable_return_receiver_shape.as_ref().map(|shape| {
                    PortableReceiverBindingShape::from_exact_shape(shape, symbol_names)
                }),
            )
        }
    } else {
        (None, None)
    };
    PortableCallableSignatureRecord {
        signature: record.signature.clone(),
        predicate: record.predicate,
        has_body: record.has_body,
        return_type_text,
        return_shape,
        return_receiver_shape,
    }
}

fn portable_shape_texts_for_symbol(
    symbol: SymbolId,
    bound: &BoundSource,
    checker: &Checker<'_>,
    symbol_names: &BTreeMap<SymbolId, String>,
) -> Vec<String> {
    let mut texts = Vec::new();
    for declaration_id in &bound.symbol(symbol).declarations {
        let declaration = bound.declaration(*declaration_id);
        let text = match declaration.kind {
            DeclarationKind::Interface => checker
                .named_declaration_node_for_declaration(declaration)
                .and_then(|node| {
                    direct_child_nodes(node)
                        .find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
                })
                .and_then(|body| {
                    portable_type_text(body, declaration.scope, checker, symbol_names)
                }),
            DeclarationKind::TypeAlias => checker
                .named_declaration_node_for_declaration(declaration)
                .and_then(type_alias_target_node)
                .and_then(|target| {
                    portable_type_text(target, declaration.scope, checker, symbol_names)
                }),
            _ => None,
        };
        if let Some(text) = text
            && !texts.contains(&text)
        {
            texts.push(text);
        }
    }
    texts
}

fn portable_type_parameters_for_symbol(
    symbol: SymbolId,
    bound: &BoundSource,
    checker: &Checker<'_>,
) -> Vec<GenericTypeParameter> {
    for declaration_id in &bound.symbol(symbol).declarations {
        let declaration = bound.declaration(*declaration_id);
        let Some(node) = checker.named_declaration_node_for_declaration(declaration) else {
            continue;
        };
        let parameters = checker.generic_type_parameters_from_node(node, declaration.scope);
        if !parameters.is_empty() {
            return parameters;
        }
    }
    Vec::new()
}

fn portable_type_text(
    node: &GreenNode,
    scope: ScopeId,
    checker: &Checker<'_>,
    symbol_names: &BTreeMap<SymbolId, String>,
) -> Option<String> {
    let source_text = checker.source.text_for_span(node.span())?;
    let mut replacements = Vec::new();
    collect_portable_type_name_replacements(
        node,
        node.span().start().raw(),
        scope,
        checker,
        symbol_names,
        &mut replacements,
    );
    if replacements.is_empty() {
        return Some(source_text.to_string());
    }
    replacements.sort_by_key(|(start, end, _)| (*start, *end));

    let mut result = String::new();
    let mut cursor = 0usize;
    for (start, end, replacement) in replacements {
        if start < cursor || end > source_text.len() {
            continue;
        }
        result.push_str(&source_text[cursor..start]);
        result.push_str(&replacement);
        cursor = end;
    }
    result.push_str(&source_text[cursor..]);
    Some(result)
}

fn collect_portable_type_name_replacements(
    node: &GreenNode,
    root_start: usize,
    scope: ScopeId,
    checker: &Checker<'_>,
    symbol_names: &BTreeMap<SymbolId, String>,
    replacements: &mut Vec<(usize, usize, String)>,
) {
    if node.kind() == SyntaxNodeKind::TypeReference
        && let Some(name_node) = type_reference_name_node(node)
        && let Some(symbol) = checker.resolve_type_name_symbol(name_node, scope)
        && let Some(qualified_name) = symbol_names.get(&symbol)
        && let Some(current_text) = checker.source.text_for_span(name_node.span())
    {
        let trimmed = current_text.trim();
        if qualified_name != trimmed {
            let start = name_node
                .span()
                .start()
                .raw()
                .saturating_sub(root_start);
            let end = name_node
                .span()
                .end()
                .raw()
                .saturating_sub(root_start);
            replacements.push((start, end, qualified_name.clone()));
        }
    }
    for child in direct_child_nodes(node) {
        collect_portable_type_name_replacements(
            child,
            root_start,
            scope,
            checker,
            symbol_names,
            replacements,
        );
    }
}

fn merge_prepared_symbol_maps(
    target: &mut BTreeMap<String, PreparedAmbientSymbol>,
    next: BTreeMap<String, PreparedAmbientSymbol>,
) {
    for (name, symbol) in next {
        target
            .entry(name)
            .and_modify(|current| {
                current.declared_type = current.declared_type.join(symbol.declared_type);
                current.binding_shape = merge_optional_binding_shapes(
                    current.binding_shape.clone(),
                    symbol.binding_shape.clone(),
                );
                current.receiver_shape = merge_optional_receiver_shapes(
                    current.receiver_shape.clone(),
                    symbol.receiver_shape.clone(),
                );
                merge_portable_signature_lists(
                    &mut current.callable_signatures,
                    &symbol.callable_signatures,
                );
                merge_string_map(
                    &mut current.receiver_members,
                    symbol.receiver_members.clone(),
                );
                merge_string_map(
                    &mut current.receiver_properties,
                    symbol.receiver_properties.clone(),
                );
                merge_portable_signature_map(
                    &mut current.receiver_callable_signatures,
                    symbol.receiver_callable_signatures.clone(),
                );
            })
            .or_insert(symbol);
    }
}

fn merge_optional_binding_shapes(
    lhs: Option<PatternBindingShape>,
    rhs: Option<PatternBindingShape>,
) -> Option<PatternBindingShape> {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => Some(merge_pattern_binding_shapes(lhs, rhs)),
        (Some(lhs), None) => Some(lhs),
        (None, Some(rhs)) => Some(rhs),
        (None, None) => None,
    }
}

fn merge_optional_receiver_shapes(
    lhs: Option<PortableReceiverBindingShape>,
    rhs: Option<PortableReceiverBindingShape>,
) -> Option<PortableReceiverBindingShape> {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => Some(merge_portable_receiver_shapes(lhs, rhs)),
        (Some(lhs), None) => Some(lhs),
        (None, Some(rhs)) => Some(rhs),
        (None, None) => None,
    }
}

fn merge_portable_receiver_shapes(
    lhs: PortableReceiverBindingShape,
    rhs: PortableReceiverBindingShape,
) -> PortableReceiverBindingShape {
    let exact_symbol = match (lhs.exact_symbol, rhs.exact_symbol) {
        (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
        (Some(lhs), None) => Some(lhs),
        (None, Some(rhs)) => Some(rhs),
        _ => None,
    };
    let mut properties = lhs.properties;
    for (name, rhs_shape) in rhs.properties {
        let next = properties
            .remove(&name)
            .map(|lhs_shape| merge_portable_receiver_shapes(lhs_shape, rhs_shape.clone()))
            .unwrap_or(rhs_shape);
        properties.insert(name, next);
    }
    let string_index = match (lhs.string_index.as_deref(), rhs.string_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(Box::new(merge_portable_receiver_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        ))),
        (Some(lhs_shape), None) => Some(Box::new(lhs_shape.clone())),
        (None, Some(rhs_shape)) => Some(Box::new(rhs_shape.clone())),
        (None, None) => None,
    };
    let numeric_index = match (lhs.numeric_index.as_deref(), rhs.numeric_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(Box::new(merge_portable_receiver_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        ))),
        (Some(lhs_shape), None) => Some(Box::new(lhs_shape.clone())),
        (None, Some(rhs_shape)) => Some(Box::new(rhs_shape.clone())),
        (None, None) => None,
    };
    let len = lhs.elements.len().max(rhs.elements.len());
    let mut elements = Vec::with_capacity(len);
    for index in 0..len {
        let merged = match (lhs.elements.get(index), rhs.elements.get(index)) {
            (Some(lhs_shape), Some(rhs_shape)) => {
                merge_portable_receiver_shapes(lhs_shape.clone(), rhs_shape.clone())
            }
            (Some(lhs_shape), None) => lhs_shape.clone(),
            (None, Some(rhs_shape)) => rhs_shape.clone(),
            (None, None) => PortableReceiverBindingShape::default(),
        };
        elements.push(merged);
    }
    let rest_element = match (lhs.rest_element.as_deref(), rhs.rest_element.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(Box::new(merge_portable_receiver_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        ))),
        (Some(lhs_shape), None) => Some(Box::new(lhs_shape.clone())),
        (None, Some(rhs_shape)) => Some(Box::new(rhs_shape.clone())),
        (None, None) => None,
    };
    PortableReceiverBindingShape {
        exact_symbol,
        type_arguments: lhs.type_arguments,
        properties,
        string_index,
        numeric_index,
        elements,
        rest_element,
    }
}

fn merge_portable_signature_lists(
    target: &mut Vec<PortableCallableSignatureRecord>,
    next: &[PortableCallableSignatureRecord],
) {
    for record in next {
        if !target.contains(record) {
            target.push(record.clone());
        }
    }
}

fn merge_portable_signature_map(
    target: &mut BTreeMap<String, Vec<PortableCallableSignatureRecord>>,
    next: BTreeMap<String, Vec<PortableCallableSignatureRecord>>,
) {
    for (name, records) in next {
        let entry = target.entry(name).or_default();
        merge_portable_signature_lists(entry, &records);
    }
}

fn merge_string_map<T: Clone + PartialEq>(
    target: &mut BTreeMap<String, T>,
    next: BTreeMap<String, T>,
) {
    for (name, value) in next {
        target.entry(name).or_insert(value);
    }
}

fn merge_string_list(target: &mut Vec<String>, next: Vec<String>) {
    for text in next {
        if !target.contains(&text) {
            target.push(text);
        }
    }
}

fn prepared_symbol_name_map(bound: &BoundSource) -> BTreeMap<String, SymbolId> {
    let mut names = BTreeMap::new();
    for symbol in &bound.scope(bound.root_scope).symbols {
        names.insert(bound.symbol(*symbol).name.clone(), *symbol);
    }
    if let Some(parent) = bound.scope(bound.root_scope).parent {
        for symbol in &bound.scope(parent).symbols {
            names.insert(bound.symbol(*symbol).name.clone(), *symbol);
        }
    }
    names
}

pub fn lower_checked_specialization_evidence(
    caller: u32,
    checked: &CheckedSource,
    span_values: &[(TextSpan, ValueId)],
) -> MirExternalSpecializationEvidence {
    let mut lowered = MirExternalSpecializationEvidence::default();
    for (span, value) in span_values {
        for fact in checked.specialization_evidence_for_span(*span) {
            lowered.record(caller, *value, fact.evidence);
        }
    }
    lowered
}

pub fn lower_checked_call_target_evidence(
    checked: &CheckedSource,
    lowerings: &[CheckedCallTargetLowering],
) -> MirExternalCallTargetEvidence {
    let mut lowered = MirExternalCallTargetEvidence::default();
    for lowering in lowerings {
        match lowering {
            CheckedCallTargetLowering::ExactLocal {
                span,
                value,
                target,
            } => {
                if checked.call_target_evidence_for_span(*span).any(|fact| {
                    matches!(
                        fact.kind,
                        CheckedCallTargetEvidenceKind::ExactLocalSymbol { .. }
                    )
                }) {
                    lowered.record(*value, *target);
                }
            }
            CheckedCallTargetLowering::GuardedReceiverMethod {
                span,
                value,
                target,
                slot_guard,
            } => {
                if checked.call_target_evidence_for_span(*span).any(|fact| {
                    matches!(
                        &fact.kind,
                        CheckedCallTargetEvidenceKind::ReceiverMethod {
                            proof_kind: fact_proof_kind,
                            guard_requirement,
                            ..
                        } if slot_guard.kind == fact_proof_kind.required_slot_guard()
                            && slot_guard.satisfies_requirement(*guard_requirement)
                    )
                }) {
                    lowered.record(*value, *target);
                }
            }
        }
    }
    lowered
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PropertyPath {
    root: SymbolId,
    members: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum DiscriminatorLiteral {
    String(String),
    Number(String),
    Boolean(bool),
    Null,
    Undefined,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiscriminantVariant {
    ty: CheckedType,
    shape: PatternBindingShape,
    receiver_shape: ExactReceiverBindingShape,
    discriminator_paths: BTreeMap<Vec<String>, DiscriminatorLiteral>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FlowTarget {
    Symbol(SymbolId),
    Path(PropertyPath),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MemberBoundaryTarget {
    Symbol(SymbolId),
    ReceiverType(SymbolId),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct MemberBoundaryKey {
    target: MemberBoundaryTarget,
    member_name: Option<String>,
}

impl PropertyPath {
    fn from_member(root: SymbolId, member: String) -> Self {
        Self {
            root,
            members: vec![member],
        }
    }

    fn append(&self, member: String) -> Self {
        let mut members = self.members.clone();
        members.push(member);
        Self {
            root: self.root,
            members,
        }
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.root == other.root
            && (self.members.starts_with(&other.members)
                || other.members.starts_with(&self.members))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Environment {
    symbols: BTreeMap<SymbolId, CheckedType>,
    paths: BTreeMap<PropertyPath, CheckedType>,
    symbol_shapes: BTreeMap<SymbolId, PatternBindingShape>,
    proxied_symbols: BTreeSet<SymbolId>,
    call_target_aliases: BTreeMap<SymbolId, SymbolId>,
    receiver_binding_shapes: BTreeMap<SymbolId, ExactReceiverBindingShape>,
    member_slot_boundary_hosts: BTreeSet<ScopeId>,
    member_slot_boundaries: BTreeMap<MemberBoundaryKey, ReceiverSlotGuardRequirement>,
}

impl Environment {
    fn new() -> Self {
        Self::default()
    }

    fn symbol_type(&self, symbol: SymbolId, declared: CheckedType) -> CheckedType {
        self.symbols.get(&symbol).copied().unwrap_or(declared)
    }

    fn insert_symbol(&mut self, symbol: SymbolId, ty: CheckedType) {
        self.symbols.insert(symbol, ty);
    }

    fn symbol_shape(
        &self,
        symbol: SymbolId,
        fallback: &PatternBindingShape,
    ) -> PatternBindingShape {
        self.symbol_shapes
            .get(&symbol)
            .cloned()
            .unwrap_or_else(|| fallback.clone())
    }

    fn insert_symbol_shape(&mut self, symbol: SymbolId, shape: PatternBindingShape) {
        self.symbol_shapes.insert(symbol, shape);
    }

    fn remove_symbol(&mut self, symbol: SymbolId) {
        self.symbols.remove(&symbol);
        self.paths.retain(|path, _| path.root != symbol);
        self.symbol_shapes.remove(&symbol);
        self.proxied_symbols.remove(&symbol);
        self.call_target_aliases.remove(&symbol);
        self.receiver_binding_shapes.remove(&symbol);
    }

    fn path_type(&self, path: &PropertyPath, fallback: CheckedType) -> CheckedType {
        self.paths.get(path).copied().unwrap_or(fallback)
    }

    fn insert_path(&mut self, path: PropertyPath, ty: CheckedType) {
        self.paths.insert(path, ty);
    }

    fn invalidate_symbol_paths(&mut self, symbol: SymbolId) {
        self.paths.retain(|path, _| path.root != symbol);
    }

    fn invalidate_overlapping_path_facts(&mut self, target: &PropertyPath) {
        self.paths.retain(|path, _| !path.overlaps(target));
    }

    fn mark_symbol_proxied(&mut self, symbol: SymbolId) {
        self.proxied_symbols.insert(symbol);
    }

    fn clear_symbol_proxied(&mut self, symbol: SymbolId) {
        self.proxied_symbols.remove(&symbol);
    }

    fn symbol_is_proxied(&self, symbol: SymbolId) -> bool {
        self.proxied_symbols.contains(&symbol)
    }

    fn call_target_alias(&self, symbol: SymbolId, fallback: Option<SymbolId>) -> Option<SymbolId> {
        self.call_target_aliases.get(&symbol).copied().or(fallback)
    }

    fn set_call_target_alias(&mut self, symbol: SymbolId, alias: SymbolId) {
        self.call_target_aliases.insert(symbol, alias);
    }

    fn clear_call_target_alias(&mut self, symbol: SymbolId) {
        self.call_target_aliases.remove(&symbol);
    }

    fn receiver_binding_shape(
        &self,
        symbol: SymbolId,
        fallback: &ExactReceiverBindingShape,
    ) -> ExactReceiverBindingShape {
        self.receiver_binding_shapes
            .get(&symbol)
            .cloned()
            .unwrap_or_else(|| fallback.clone())
    }

    fn set_receiver_binding_shape(&mut self, symbol: SymbolId, shape: ExactReceiverBindingShape) {
        self.receiver_binding_shapes.insert(symbol, shape);
    }

    fn clear_receiver_binding_shape(&mut self, symbol: SymbolId) {
        self.receiver_binding_shapes.remove(&symbol);
    }

    fn mark_member_slot_boundary_host(&mut self, host_scope: ScopeId) {
        self.member_slot_boundary_hosts.insert(host_scope);
    }

    fn mark_member_slot_boundary(
        &mut self,
        boundary: MemberBoundaryKey,
        requirement: ReceiverSlotGuardRequirement,
    ) {
        self.member_slot_boundaries
            .entry(boundary)
            .and_modify(|current| *current = current.union(requirement))
            .or_insert(requirement);
    }

    fn member_slot_guard_requirement(
        &self,
        host_scope: ScopeId,
        receiver_symbol: Option<SymbolId>,
        receiver_type: SymbolId,
        member_name: &str,
    ) -> Option<ReceiverSlotGuardRequirement> {
        if self.member_slot_boundary_hosts.contains(&host_scope) {
            return None;
        }
        let mut requirement = ReceiverSlotGuardRequirement::NONE;
        for (boundary, boundary_requirement) in &self.member_slot_boundaries {
            let matches_target = match boundary.target {
                MemberBoundaryTarget::Symbol(symbol) => receiver_symbol == Some(symbol),
                MemberBoundaryTarget::ReceiverType(symbol) => receiver_type == symbol,
            };
            if matches_target
                && boundary
                    .member_name
                    .as_deref()
                    .is_none_or(|name| name == member_name)
            {
                requirement = requirement.union(*boundary_requirement);
            }
        }
        Some(requirement)
    }
}

#[derive(Clone, Debug)]
struct FlowState {
    env: Environment,
    reachable: bool,
}

impl FlowState {
    fn reachable(env: Environment) -> Self {
        Self {
            env,
            reachable: true,
        }
    }

    fn unreachable(env: Environment) -> Self {
        Self {
            env,
            reachable: false,
        }
    }
}

#[derive(Clone, Debug)]
struct InferredReturnSummary {
    outcomes: Vec<CheckedType>,
    flow: FlowState,
}

impl InferredReturnSummary {
    fn reachable(env: Environment) -> Self {
        Self {
            outcomes: Vec::new(),
            flow: FlowState::reachable(env),
        }
    }

    fn unreachable(env: Environment) -> Self {
        Self {
            outcomes: Vec::new(),
            flow: FlowState::unreachable(env),
        }
    }

    fn record_outcome(&mut self, ty: CheckedType) {
        if !self.outcomes.contains(&ty) {
            self.outcomes.push(ty);
        }
    }

    fn extend_outcomes(&mut self, other: &[CheckedType]) {
        for ty in other {
            self.record_outcome(*ty);
        }
    }
}

#[derive(Clone, Debug, Default)]
struct LoopBodyOutcome {
    normal_env: Option<Environment>,
    break_env: Option<Environment>,
    continue_env: Option<Environment>,
}

#[derive(Clone, Debug, Default)]
struct SwitchClauseOutcome {
    remaining_env: Option<Environment>,
    fallthrough_env: Option<Environment>,
    has_default: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct ForStatementParts<'a> {
    initializer: Option<&'a GreenNode>,
    condition: Option<&'a GreenNode>,
    update: Option<&'a GreenNode>,
    body: Option<&'a GreenNode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypeofTag {
    String,
    Number,
    Boolean,
    Undefined,
    Object,
    Function,
}

impl TypeofTag {
    fn as_types(self) -> TrackedTypeSet {
        match self {
            Self::String => TrackedTypeSet::STRING,
            Self::Number => TrackedTypeSet::NUMBER,
            Self::Boolean => TrackedTypeSet::BOOLEAN,
            Self::Undefined => TrackedTypeSet::UNDEFINED,
            Self::Object => TrackedTypeSet::OBJECT.union(TrackedTypeSet::NULL),
            Self::Function => TrackedTypeSet::FUNCTION,
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "string" => Some(Self::String),
            "number" => Some(Self::Number),
            "boolean" => Some(Self::Boolean),
            "undefined" => Some(Self::Undefined),
            "object" => Some(Self::Object),
            "function" => Some(Self::Function),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PredicateFunctionKind {
    Boolean,
    Assertion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallableSignatureKind {
    Call,
    Construct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallableParameter {
    ty: SignatureType,
    optional: bool,
    rest: bool,
}

impl CallableParameter {
    fn new(ty: SignatureType, optional: bool, rest: bool) -> Self {
        Self { ty, optional, rest }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum SignatureType {
    Concrete(CheckedType),
    TypeParameter(usize),
    Union(Vec<SignatureType>),
    Intersection(Vec<SignatureType>),
}

impl SignatureType {
    fn concrete(ty: CheckedType) -> Self {
        Self::Concrete(ty)
    }

    fn instantiate(&self, resolved_type_arguments: &[InstantiatedTypeArgument]) -> CheckedType {
        match self {
            Self::Concrete(ty) => *ty,
            Self::TypeParameter(index) => resolved_type_arguments
                .get(*index)
                .map(|argument| argument.ty)
                .unwrap_or(CheckedType::Unknown),
            Self::Union(parts) => parts
                .iter()
                .map(|part| part.instantiate(resolved_type_arguments))
                .fold(CheckedType::Never, |acc, ty| acc.join(ty)),
            Self::Intersection(parts) => {
                let mut parts = parts.iter();
                let Some(first) = parts.next() else {
                    return CheckedType::Unknown;
                };
                parts.fold(first.instantiate(resolved_type_arguments), |acc, part| {
                    acc.intersect(part.instantiate(resolved_type_arguments))
                })
            }
        }
    }

    fn infer_from_argument(
        &self,
        argument: &InstantiatedTypeArgument,
        inferred: &mut [Option<InstantiatedTypeArgument>],
    ) {
        match self {
            Self::Concrete(_) => {}
            Self::TypeParameter(index) => {
                let next = inferred
                    .get(*index)
                    .and_then(|current| current.as_ref())
                    .cloned()
                    .map(|current| current.join(argument))
                    .unwrap_or_else(|| argument.clone());
                if let Some(slot) = inferred.get_mut(*index) {
                    *slot = Some(next);
                }
            }
            Self::Union(parts) | Self::Intersection(parts) => {
                for part in parts {
                    part.infer_from_argument(argument, inferred);
                }
            }
        }
    }

    fn references_type_parameter(&self, index: usize) -> bool {
        match self {
            Self::Concrete(_) => false,
            Self::TypeParameter(candidate) => *candidate == index,
            Self::Union(parts) | Self::Intersection(parts) => parts
                .iter()
                .any(|part| part.references_type_parameter(index)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GenericTypeTemplate {
    text: String,
    scope: ScopeId,
}

impl GenericTypeTemplate {
    fn new(text: &str, scope: ScopeId) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty()).then(|| Self {
            text: text.to_string(),
            scope,
        })
    }

    fn with_scope(&self, scope: ScopeId) -> Self {
        Self {
            text: self.text.clone(),
            scope,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GenericTypeParameter {
    name: String,
    constraint: Option<GenericTypeTemplate>,
    default: Option<GenericTypeTemplate>,
}

impl GenericTypeParameter {
    fn with_scope(&self, scope: ScopeId) -> Self {
        Self {
            name: self.name.clone(),
            constraint: self.constraint.as_ref().map(|template| template.with_scope(scope)),
            default: self.default.as_ref().map(|template| template.with_scope(scope)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallableSignature {
    kind: CallableSignatureKind,
    return_type: SignatureType,
    parameters: Vec<CallableParameter>,
    type_parameters: Vec<GenericTypeParameter>,
    receiver_type_parameter_count: usize,
}

impl CallableSignature {
    fn call(
        return_type: SignatureType,
        parameters: Vec<CallableParameter>,
        type_parameters: Vec<GenericTypeParameter>,
    ) -> Self {
        Self {
            kind: CallableSignatureKind::Call,
            return_type,
            parameters,
            type_parameters,
            receiver_type_parameter_count: 0,
        }
    }

    fn construct(
        return_type: SignatureType,
        parameters: Vec<CallableParameter>,
        type_parameters: Vec<GenericTypeParameter>,
    ) -> Self {
        Self {
            kind: CallableSignatureKind::Construct,
            return_type,
            parameters,
            type_parameters,
            receiver_type_parameter_count: 0,
        }
    }

    fn with_receiver_type_parameter_count(mut self, receiver_type_parameter_count: usize) -> Self {
        self.receiver_type_parameter_count = receiver_type_parameter_count;
        self
    }

    fn parameter_for_argument(&self, index: usize) -> Option<&CallableParameter> {
        if index < self.parameters.len() {
            return self.parameters.get(index);
        }
        self.parameters.last().filter(|parameter| parameter.rest)
    }

    fn instantiate(
        &self,
        resolved_type_arguments: &[InstantiatedTypeArgument],
    ) -> ResolvedCallableSignature {
        ResolvedCallableSignature {
            kind: self.kind,
            return_type: self.return_type.instantiate(resolved_type_arguments),
            parameters: self
                .parameters
                .iter()
                .map(|parameter| ResolvedCallableParameter {
                    ty: parameter.ty.instantiate(resolved_type_arguments),
                    optional: parameter.optional,
                    rest: parameter.rest,
                })
                .collect(),
        }
    }

    fn required_explicit_type_argument_count(&self) -> usize {
        let local_type_parameters = &self.type_parameters[self.receiver_type_parameter_count..];
        let trailing_defaults = local_type_parameters
            .iter()
            .rev()
            .take_while(|parameter| parameter.default.is_some())
            .count();
        local_type_parameters
            .len()
            .saturating_sub(trailing_defaults)
    }

    fn with_type_parameter_scope(mut self, scope: ScopeId) -> Self {
        self.type_parameters = self
            .type_parameters
            .iter()
            .map(|parameter| parameter.with_scope(scope))
            .collect();
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReceiverTypeArgumentBinding {
    name: String,
    ty: CheckedType,
    shape: PatternBindingShape,
    receiver_shape: ExactReceiverBindingShape,
}

impl ReceiverTypeArgumentBinding {
    fn from_instantiated(argument: &InstantiatedTypeArgument) -> Self {
        Self {
            name: argument.name.clone(),
            ty: argument.ty,
            shape: argument.shape.clone(),
            receiver_shape: argument.receiver_shape.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedCallableParameter {
    ty: CheckedType,
    optional: bool,
    rest: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ResolvedCallableSignature {
    kind: CallableSignatureKind,
    return_type: CheckedType,
    parameters: Vec<ResolvedCallableParameter>,
}

impl ResolvedCallableSignature {
    fn required_parameter_count(&self) -> usize {
        self.parameters
            .iter()
            .take_while(|parameter| !parameter.optional && !parameter.rest)
            .count()
    }

    fn accepts_extra_arguments(&self) -> bool {
        self.parameters
            .last()
            .is_some_and(|parameter| parameter.rest)
    }

    fn parameter_for_argument(&self, index: usize) -> Option<&ResolvedCallableParameter> {
        if index < self.parameters.len() {
            return self.parameters.get(index);
        }
        self.parameters.last().filter(|parameter| parameter.rest)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct OverloadMismatchScore {
    explicit_type_argument_mismatches: usize,
    incompatible_arguments: usize,
    constraint_violations: usize,
    missing_arguments: usize,
    extra_arguments: usize,
}

#[derive(Clone, Debug)]
struct InvocationCandidateAnalysis {
    resolved: ResolvedCallableSignature,
    mismatch_score: OverloadMismatchScore,
    exact_arity: bool,
    accepts_extra_arguments: bool,
    unused_optional_parameters: usize,
    local_type_parameter_count: usize,
    unknown_parameter_count: usize,
}

impl InvocationCandidateAnalysis {
    fn is_applicable(&self) -> bool {
        self.mismatch_score == OverloadMismatchScore::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallableSignatureRecord {
    signature: CallableSignature,
    predicate: Option<PredicateSignature>,
    has_body: bool,
    return_type_node: Option<GreenNode>,
    return_type_scope: ScopeId,
    portable_return_type_text: Option<String>,
    portable_return_shape: Option<PatternBindingShape>,
    portable_return_receiver_shape: Option<ExactReceiverBindingShape>,
}

impl CallableSignatureRecord {
    fn new(
        signature: CallableSignature,
        predicate: Option<PredicateSignature>,
        has_body: bool,
        return_type_node: Option<GreenNode>,
        return_type_scope: ScopeId,
    ) -> Self {
        Self {
            signature,
            predicate,
            has_body,
            return_type_node,
            return_type_scope,
            portable_return_type_text: None,
            portable_return_shape: None,
            portable_return_receiver_shape: None,
        }
    }

    fn with_portable_return_metadata(
        mut self,
        text: Option<String>,
        shape: Option<PatternBindingShape>,
        receiver_shape: Option<ExactReceiverBindingShape>,
    ) -> Self {
        self.portable_return_type_text = text;
        self.portable_return_shape = shape;
        self.portable_return_receiver_shape = receiver_shape;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CallSignatureCandidate {
    record: CallableSignatureRecord,
    receiver_shape: Option<ExactReceiverBindingShape>,
}

impl CallSignatureCandidate {
    fn new(
        record: CallableSignatureRecord,
        receiver_shape: Option<ExactReceiverBindingShape>,
    ) -> Self {
        Self {
            record,
            receiver_shape,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PredicateRefinement {
    Truthy,
    Type(CheckedType),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PredicateSignature {
    parameter_index: usize,
    kind: PredicateFunctionKind,
    refinement: PredicateRefinement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PatternBindingShape {
    Plain(CheckedType),
    Object {
        ty: CheckedType,
        properties: BTreeMap<String, PatternBindingShape>,
        string_index: Option<Box<PatternBindingShape>>,
        numeric_index: Option<Box<PatternBindingShape>>,
    },
    Array {
        ty: CheckedType,
        elements: Vec<PatternBindingShape>,
        rest_element: Option<Box<PatternBindingShape>>,
        length_metadata: Option<IndexedLengthMetadataKind>,
    },
}

impl PatternBindingShape {
    fn unknown() -> Self {
        Self::Plain(CheckedType::Unknown)
    }

    fn from_type(ty: CheckedType) -> Self {
        Self::Plain(ty)
    }

    fn object(properties: BTreeMap<String, PatternBindingShape>) -> Self {
        Self::object_with_indexes(properties, None, None)
    }

    fn object_with_indexes(
        properties: BTreeMap<String, PatternBindingShape>,
        string_index: Option<PatternBindingShape>,
        numeric_index: Option<PatternBindingShape>,
    ) -> Self {
        Self::Object {
            ty: CheckedType::Known(TrackedTypeSet::OBJECT),
            properties,
            string_index: string_index.map(Box::new),
            numeric_index: numeric_index.map(Box::new),
        }
    }

    fn array(
        elements: Vec<PatternBindingShape>,
        rest_element: Option<PatternBindingShape>,
    ) -> Self {
        Self::array_with_runtime_length(elements, rest_element, None)
    }

    fn array_with_runtime_length(
        elements: Vec<PatternBindingShape>,
        rest_element: Option<PatternBindingShape>,
        length_metadata: Option<IndexedLengthMetadataKind>,
    ) -> Self {
        Self::Array {
            ty: CheckedType::Known(TrackedTypeSet::OBJECT),
            elements,
            rest_element: rest_element.map(Box::new),
            length_metadata,
        }
    }

    fn ty(&self) -> CheckedType {
        match self {
            Self::Plain(ty) => *ty,
            Self::Object { ty, .. } | Self::Array { ty, .. } => *ty,
        }
    }

    fn property(&self, name: &str) -> Self {
        match self {
            Self::Object {
                properties,
                string_index,
                numeric_index,
                ..
            } => {
                if let Some(shape) = properties.get(name) {
                    return shape.clone();
                }
                let numeric_fallback = name
                    .parse::<usize>()
                    .ok()
                    .and_then(|_| numeric_index.as_deref().cloned());
                match (numeric_fallback, string_index.as_deref().cloned()) {
                    (Some(numeric), Some(stringy)) => {
                        merge_pattern_binding_shapes(numeric, stringy)
                    }
                    (Some(numeric), None) => numeric,
                    (None, Some(stringy)) => stringy,
                    (None, None) => PatternBindingShape::unknown(),
                }
            }
            Self::Array { .. } if name == "length" => {
                PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::NUMBER))
            }
            Self::Array { .. } => Self::unknown(),
            Self::Plain(_) => Self::unknown(),
        }
    }

    fn element(&self, index: usize) -> Self {
        match self {
            Self::Array {
                elements,
                rest_element,
                ..
            } => elements
                .get(index)
                .cloned()
                .or_else(|| rest_element.as_deref().cloned())
                .unwrap_or_else(PatternBindingShape::unknown),
            _ => Self::unknown(),
        }
    }

    fn rest_binding(&self, start: usize) -> Self {
        match self {
            Self::Array {
                elements,
                rest_element,
                ..
            } => Self::array(
                elements.iter().skip(start).cloned().collect(),
                rest_element.as_deref().cloned(),
            ),
            _ => Self::from_type(CheckedType::Known(TrackedTypeSet::OBJECT)),
        }
    }

    fn runtime_length_metadata(&self) -> Option<IndexedLengthMetadataKind> {
        match self {
            Self::Array {
                length_metadata, ..
            } => *length_metadata,
            _ => None,
        }
    }

    fn merged_known_properties(&self) -> Option<Self> {
        let Self::Object {
            properties,
            string_index,
            ..
        } = self
        else {
            return None;
        };
        let mut merged = None;
        for shape in properties.values() {
            merged = Some(match merged {
                Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        if let Some(shape) = string_index.as_deref() {
            merged = Some(match merged {
                Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        merged
    }

    fn merged_numeric_index(&self) -> Option<Self> {
        match self {
            Self::Object {
                properties,
                string_index,
                numeric_index,
                ..
            } => {
                let mut merged = None;
                for (name, shape) in properties {
                    if name.parse::<usize>().is_err() {
                        continue;
                    }
                    merged = Some(match merged {
                        Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                        None => shape.clone(),
                    });
                }
                if let Some(shape) = numeric_index.as_deref() {
                    merged = Some(match merged {
                        Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                        None => shape.clone(),
                    });
                }
                if let Some(shape) = string_index.as_deref() {
                    merged = Some(match merged {
                        Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                        None => shape.clone(),
                    });
                }
                merged
            }
            Self::Array {
                elements,
                rest_element,
                ..
            } => {
                let mut merged = None;
                for shape in elements {
                    merged = Some(match merged {
                        Some(current) => merge_pattern_binding_shapes(current, shape.clone()),
                        None => shape.clone(),
                    });
                }
                if let Some(rest_element) = rest_element.as_deref() {
                    merged = Some(match merged {
                        Some(current) => {
                            merge_pattern_binding_shapes(current, rest_element.clone())
                        }
                        None => rest_element.clone(),
                    });
                }
                merged
            }
            Self::Plain(_) => None,
        }
    }

    fn with_type(mut self, ty: CheckedType) -> Self {
        match &mut self {
            Self::Plain(slot) => *slot = ty,
            Self::Object { ty: slot, .. } | Self::Array { ty: slot, .. } => *slot = ty,
        }
        self
    }

    fn with_optional(self) -> Self {
        let ty = self.ty();
        self.with_type(ty.join(CheckedType::Known(TrackedTypeSet::UNDEFINED)))
    }

    fn without_optional(self) -> Self {
        let next = match self.ty() {
            CheckedType::Known(types) => {
                let without_undefined = types.subtract(TrackedTypeSet::UNDEFINED);
                if without_undefined.is_empty() {
                    CheckedType::Never
                } else {
                    CheckedType::Known(without_undefined)
                }
            }
            current => current,
        };
        self.with_type(next)
    }

    fn with_default(self, default_ty: CheckedType) -> Self {
        let next = match self.ty() {
            CheckedType::Known(types) if types.contains(TrackedTypeSet::UNDEFINED) => {
                let without_undefined = types.subtract(TrackedTypeSet::UNDEFINED);
                let base = if without_undefined.is_empty() {
                    CheckedType::Never
                } else {
                    CheckedType::Known(without_undefined)
                };
                base.join(default_ty)
            }
            CheckedType::Never => default_ty,
            current => current,
        };
        self.with_type(next)
    }
}

fn apply_mapped_optional_modifier(
    shape: PatternBindingShape,
    modifier: MappedOptionalModifier,
) -> PatternBindingShape {
    match modifier {
        MappedOptionalModifier::Preserve => shape,
        MappedOptionalModifier::Add => shape.with_optional(),
        MappedOptionalModifier::Remove => shape.without_optional(),
    }
}

fn merge_indexed_pattern_shape(
    current: Option<PatternBindingShape>,
    next: PatternBindingShape,
) -> Option<PatternBindingShape> {
    Some(match current {
        Some(current) => merge_pattern_binding_shapes(current, next),
        None => next,
    })
}

fn merge_indexed_receiver_shape(
    current: Option<ExactReceiverBindingShape>,
    next: ExactReceiverBindingShape,
) -> Option<ExactReceiverBindingShape> {
    Some(match current {
        Some(current) => merge_exact_receiver_binding_shapes(current, next),
        None => next,
    })
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ExactReceiverBindingShape {
    exact_symbol: Option<SymbolId>,
    type_arguments: Vec<ReceiverTypeArgumentBinding>,
    properties: BTreeMap<String, ExactReceiverBindingShape>,
    string_index: Option<Box<ExactReceiverBindingShape>>,
    numeric_index: Option<Box<ExactReceiverBindingShape>>,
    elements: Vec<ExactReceiverBindingShape>,
    rest_element: Option<Box<ExactReceiverBindingShape>>,
}

impl ExactReceiverBindingShape {
    fn unknown() -> Self {
        Self::default()
    }

    fn exact(symbol: SymbolId) -> Self {
        Self {
            exact_symbol: Some(symbol),
            ..Self::default()
        }
    }

    fn object(
        exact_symbol: Option<SymbolId>,
        properties: BTreeMap<String, ExactReceiverBindingShape>,
    ) -> Self {
        Self::object_with_indexes(exact_symbol, properties, None, None)
    }

    fn object_with_indexes(
        exact_symbol: Option<SymbolId>,
        properties: BTreeMap<String, ExactReceiverBindingShape>,
        string_index: Option<ExactReceiverBindingShape>,
        numeric_index: Option<ExactReceiverBindingShape>,
    ) -> Self {
        Self {
            exact_symbol,
            properties,
            string_index: string_index.map(Box::new),
            numeric_index: numeric_index.map(Box::new),
            ..Self::default()
        }
    }

    fn array(
        exact_symbol: Option<SymbolId>,
        elements: Vec<ExactReceiverBindingShape>,
        rest_element: Option<ExactReceiverBindingShape>,
    ) -> Self {
        Self {
            exact_symbol,
            elements,
            rest_element: rest_element.map(Box::new),
            ..Self::default()
        }
    }

    fn is_unknown(&self) -> bool {
        self.exact_symbol.is_none()
            && self.type_arguments.is_empty()
            && self.properties.is_empty()
            && self.string_index.is_none()
            && self.numeric_index.is_none()
            && self.elements.is_empty()
            && self.rest_element.is_none()
    }

    fn property(&self, name: &str) -> Self {
        if let Some(shape) = self.properties.get(name) {
            return shape.clone();
        }
        let numeric_fallback = name
            .parse::<usize>()
            .ok()
            .and_then(|_| self.numeric_index.as_deref().cloned());
        match (numeric_fallback, self.string_index.as_deref().cloned()) {
            (Some(numeric), Some(stringy)) => merge_exact_receiver_binding_shapes(numeric, stringy),
            (Some(numeric), None) => numeric,
            (None, Some(stringy)) => stringy,
            (None, None) => Self::unknown(),
        }
    }

    fn element(&self, index: usize) -> Self {
        self.elements
            .get(index)
            .cloned()
            .or_else(|| self.rest_element.as_deref().cloned())
            .unwrap_or_else(Self::unknown)
    }

    fn with_type_arguments(mut self, type_arguments: Vec<ReceiverTypeArgumentBinding>) -> Self {
        self.type_arguments = type_arguments;
        self
    }

    fn merged_known_properties(&self) -> Option<Self> {
        let mut merged = None;
        for shape in self.properties.values() {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        if let Some(shape) = self.string_index.as_deref() {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        merged
    }

    fn merged_numeric_index(&self) -> Option<Self> {
        let mut merged = None;
        for (name, shape) in &self.properties {
            if name.parse::<usize>().is_err() {
                continue;
            }
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        if let Some(shape) = self.numeric_index.as_deref() {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        if let Some(shape) = self.string_index.as_deref() {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        for shape in &self.elements {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape.clone()),
                None => shape.clone(),
            });
        }
        if let Some(rest_element) = self.rest_element.as_deref() {
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, rest_element.clone()),
                None => rest_element.clone(),
            });
        }
        merged
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct IndexedAccessSelection {
    property_names: BTreeSet<String>,
    element_indices: BTreeSet<usize>,
    any_property: bool,
    numeric_index: bool,
}

impl IndexedAccessSelection {
    fn property(name: impl Into<String>) -> Self {
        let mut selection = Self::default();
        selection.property_names.insert(name.into());
        selection
    }

    fn element(index: usize) -> Self {
        let mut selection = Self::default();
        selection.element_indices.insert(index);
        selection
    }

    fn from_checked_type(ty: CheckedType) -> Self {
        match ty {
            CheckedType::Known(types) => Self {
                any_property: types.contains(TrackedTypeSet::STRING),
                numeric_index: types.contains(TrackedTypeSet::NUMBER),
                ..Self::default()
            },
            _ => Self::default(),
        }
    }

    fn merge(mut self, other: Self) -> Self {
        self.property_names.extend(other.property_names);
        self.element_indices.extend(other.element_indices);
        self.any_property |= other.any_property;
        self.numeric_index |= other.numeric_index;
        self
    }

    fn is_empty(&self) -> bool {
        self.property_names.is_empty()
            && self.element_indices.is_empty()
            && !self.any_property
            && !self.numeric_index
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ExactMappedTypeKey {
    Property(String),
    Element(usize),
    StringIndex,
    NumericIndex,
}

impl ExactMappedTypeKey {
    fn selection(&self) -> IndexedAccessSelection {
        match self {
            Self::Property(name) => IndexedAccessSelection::property(name.clone()),
            Self::Element(index) => IndexedAccessSelection::element(*index),
            Self::StringIndex => IndexedAccessSelection {
                any_property: true,
                numeric_index: true,
                ..IndexedAccessSelection::default()
            },
            Self::NumericIndex => IndexedAccessSelection {
                numeric_index: true,
                ..IndexedAccessSelection::default()
            },
        }
    }

    fn instantiated_argument(&self, parameter_name: &str) -> InstantiatedTypeArgument {
        let ty = match self {
            Self::Property(_) | Self::StringIndex => CheckedType::Known(TrackedTypeSet::STRING),
            Self::Element(_) | Self::NumericIndex => CheckedType::Known(TrackedTypeSet::NUMBER),
        };
        let mut argument = InstantiatedTypeArgument::from_type(parameter_name.to_string(), ty);
        argument.selection = self.selection();
        argument
    }
}

fn merge_exact_receiver_binding_shapes(
    lhs: ExactReceiverBindingShape,
    rhs: ExactReceiverBindingShape,
) -> ExactReceiverBindingShape {
    let exact_symbol = match (lhs.exact_symbol, rhs.exact_symbol) {
        (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
        (Some(lhs), None) => Some(lhs),
        (None, Some(rhs)) => Some(rhs),
        _ => None,
    };

    let type_arguments =
        merge_receiver_type_argument_bindings(lhs.type_arguments, rhs.type_arguments);

    let mut properties = lhs.properties;
    for (name, rhs_shape) in rhs.properties {
        let next = properties
            .remove(&name)
            .map(|lhs_shape| merge_exact_receiver_binding_shapes(lhs_shape, rhs_shape.clone()))
            .unwrap_or(rhs_shape);
        properties.insert(name, next);
    }
    let string_index = match (lhs.string_index.as_deref(), rhs.string_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(merge_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        (Some(lhs_shape), None) => Some(lhs_shape.clone()),
        (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
        (None, None) => None,
    };
    let numeric_index = match (lhs.numeric_index.as_deref(), rhs.numeric_index.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(merge_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        (Some(lhs_shape), None) => Some(lhs_shape.clone()),
        (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
        (None, None) => None,
    };

    let len = lhs.elements.len().max(rhs.elements.len());
    let mut elements = Vec::with_capacity(len);
    for index in 0..len {
        let merged = match (lhs.elements.get(index), rhs.elements.get(index)) {
            (Some(lhs_shape), Some(rhs_shape)) => {
                merge_exact_receiver_binding_shapes(lhs_shape.clone(), rhs_shape.clone())
            }
            (Some(lhs_shape), None) => lhs_shape.clone(),
            (None, Some(rhs_shape)) => rhs_shape.clone(),
            (None, None) => ExactReceiverBindingShape::unknown(),
        };
        elements.push(merged);
    }

    let rest_element = match (lhs.rest_element.as_deref(), rhs.rest_element.as_deref()) {
        (Some(lhs_shape), Some(rhs_shape)) => Some(merge_exact_receiver_binding_shapes(
            lhs_shape.clone(),
            rhs_shape.clone(),
        )),
        (Some(lhs_shape), None) => Some(lhs_shape.clone()),
        (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
        (None, None) => None,
    };

    ExactReceiverBindingShape::object_with_indexes(
        exact_symbol,
        properties,
        string_index,
        numeric_index,
    )
    .with_type_arguments(type_arguments)
    .with_array_parts(elements, rest_element)
}

fn overlay_exact_receiver_binding_shape(
    base: ExactReceiverBindingShape,
    direct: ExactReceiverBindingShape,
) -> ExactReceiverBindingShape {
    if direct.is_unknown() {
        return base;
    }
    if base.is_unknown() {
        return direct;
    }
    let ExactReceiverBindingShape {
        exact_symbol: base_symbol,
        type_arguments: base_type_arguments,
        mut properties,
        string_index,
        numeric_index,
        elements,
        rest_element,
    } = base;
    for (name, shape) in direct.properties {
        properties.insert(name, shape);
    }
    ExactReceiverBindingShape {
        exact_symbol: direct.exact_symbol.or(base_symbol),
        type_arguments: if direct.type_arguments.is_empty() {
            base_type_arguments
        } else {
            direct.type_arguments
        },
        properties,
        string_index: if direct.string_index.is_some() {
            direct.string_index
        } else {
            string_index
        },
        numeric_index: if direct.numeric_index.is_some() {
            direct.numeric_index
        } else {
            numeric_index
        },
        elements: if direct.elements.is_empty() {
            elements
        } else {
            direct.elements
        },
        rest_element: if direct.rest_element.is_some() {
            direct.rest_element
        } else {
            rest_element
        },
    }
}

fn join_flow_receiver_binding_shapes(
    lhs: ExactReceiverBindingShape,
    rhs: ExactReceiverBindingShape,
) -> ExactReceiverBindingShape {
    if lhs.is_unknown() || rhs.is_unknown() {
        return ExactReceiverBindingShape::unknown();
    }
    let exact_symbol = match (lhs.exact_symbol, rhs.exact_symbol) {
        (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
        _ => None,
    };
    let mut merged = merge_exact_receiver_binding_shapes(lhs, rhs);
    merged.exact_symbol = exact_symbol;
    if exact_symbol.is_none() {
        merged.type_arguments.clear();
    }
    merged
}

impl ExactReceiverBindingShape {
    fn with_array_parts(
        mut self,
        elements: Vec<ExactReceiverBindingShape>,
        rest_element: Option<ExactReceiverBindingShape>,
    ) -> Self {
        self.elements = elements;
        self.rest_element = rest_element.map(Box::new);
        self
    }
}

fn merge_receiver_type_argument_bindings(
    lhs: Vec<ReceiverTypeArgumentBinding>,
    rhs: Vec<ReceiverTypeArgumentBinding>,
) -> Vec<ReceiverTypeArgumentBinding> {
    let mut merged = BTreeMap::new();
    for binding in lhs {
        merged.insert(binding.name.clone(), binding);
    }
    for binding in rhs {
        merged
            .entry(binding.name.clone())
            .and_modify(|current: &mut ReceiverTypeArgumentBinding| {
                current.ty = current.ty.join(binding.ty);
                current.shape =
                    merge_pattern_binding_shapes(current.shape.clone(), binding.shape.clone());
                current.receiver_shape = merge_exact_receiver_binding_shapes(
                    current.receiver_shape.clone(),
                    binding.receiver_shape.clone(),
                );
            })
            .or_insert(binding);
    }
    merged.into_values().collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstantiatedTypeArgument {
    name: String,
    ty: CheckedType,
    shape: PatternBindingShape,
    receiver_shape: ExactReceiverBindingShape,
    selection: IndexedAccessSelection,
    distribution_variants: Vec<InstantiatedTypeArgumentVariant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstantiatedTypeArgumentVariant {
    ty: CheckedType,
    shape: PatternBindingShape,
    receiver_shape: ExactReceiverBindingShape,
    selection: IndexedAccessSelection,
}

impl InstantiatedTypeArgumentVariant {
    fn from_parts(
        ty: CheckedType,
        shape: PatternBindingShape,
        receiver_shape: ExactReceiverBindingShape,
        selection: IndexedAccessSelection,
    ) -> Self {
        Self {
            ty,
            shape,
            receiver_shape,
            selection,
        }
    }

    fn from_type(ty: CheckedType) -> Self {
        Self::from_parts(
            ty,
            PatternBindingShape::from_type(ty),
            ExactReceiverBindingShape::unknown(),
            IndexedAccessSelection::from_checked_type(ty),
        )
    }

    fn instantiate(&self, name: &str) -> InstantiatedTypeArgument {
        InstantiatedTypeArgument::from_parts(
            name.to_string(),
            self.ty,
            self.shape.clone(),
            self.receiver_shape.clone(),
            self.selection.clone(),
            vec![self.clone()],
        )
    }
}

impl InstantiatedTypeArgument {
    fn from_parts(
        name: String,
        ty: CheckedType,
        shape: PatternBindingShape,
        receiver_shape: ExactReceiverBindingShape,
        selection: IndexedAccessSelection,
        distribution_variants: Vec<InstantiatedTypeArgumentVariant>,
    ) -> Self {
        let distribution_variants = normalize_type_argument_distribution_variants(
            distribution_variants,
            ty,
            &shape,
            &receiver_shape,
            &selection,
        );
        Self {
            name,
            ty,
            shape,
            receiver_shape,
            selection,
            distribution_variants,
        }
    }

    fn from_type(name: String, ty: CheckedType) -> Self {
        let shape = PatternBindingShape::from_type(ty);
        let receiver_shape = ExactReceiverBindingShape::unknown();
        let selection = IndexedAccessSelection::from_checked_type(ty);
        Self::from_parts(
            name,
            ty,
            shape,
            receiver_shape,
            selection,
            ty.distribution_variants()
                .into_iter()
                .map(InstantiatedTypeArgumentVariant::from_type)
                .collect(),
        )
    }

    fn join(self, other: &Self) -> Self {
        let ty = self.ty.join(other.ty);
        let shape = merge_pattern_binding_shapes(self.shape, other.shape.clone());
        let receiver_shape =
            merge_exact_receiver_binding_shapes(self.receiver_shape, other.receiver_shape.clone());
        let selection = self.selection.merge(other.selection.clone());
        let mut distribution_variants = self.distribution_variants;
        if distribution_variants.is_empty() {
            distribution_variants.extend(
                self.ty
                    .distribution_variants()
                    .into_iter()
                    .map(InstantiatedTypeArgumentVariant::from_type),
            );
        }
        for variant in &other.distribution_variants {
            push_unique_type_argument_distribution_variant(
                &mut distribution_variants,
                variant.clone(),
            );
        }
        if distribution_variants.is_empty() {
            distribution_variants.extend(
                other
                    .ty
                    .distribution_variants()
                    .into_iter()
                    .map(InstantiatedTypeArgumentVariant::from_type),
            );
        }
        Self::from_parts(
            self.name,
            ty,
            shape,
            receiver_shape,
            selection,
            distribution_variants,
        )
    }
}

fn push_unique_type_argument_distribution_variant(
    variants: &mut Vec<InstantiatedTypeArgumentVariant>,
    candidate: InstantiatedTypeArgumentVariant,
) {
    if variants.iter().all(|current| current != &candidate) {
        variants.push(candidate);
    }
}

fn normalize_type_argument_distribution_variants(
    mut distribution_variants: Vec<InstantiatedTypeArgumentVariant>,
    ty: CheckedType,
    shape: &PatternBindingShape,
    receiver_shape: &ExactReceiverBindingShape,
    selection: &IndexedAccessSelection,
) -> Vec<InstantiatedTypeArgumentVariant> {
    if distribution_variants.is_empty() {
        let primitive_variants = ty.distribution_variants();
        if primitive_variants.len() > 1
            && shape == &PatternBindingShape::from_type(ty)
            && receiver_shape == &ExactReceiverBindingShape::unknown()
            && selection == &IndexedAccessSelection::from_checked_type(ty)
        {
            distribution_variants.extend(
                primitive_variants
                    .into_iter()
                    .map(InstantiatedTypeArgumentVariant::from_type),
            );
        } else {
            distribution_variants.push(InstantiatedTypeArgumentVariant::from_parts(
                ty,
                shape.clone(),
                receiver_shape.clone(),
                selection.clone(),
            ));
        }
    }
    let mut normalized = Vec::with_capacity(distribution_variants.len());
    for variant in distribution_variants {
        push_unique_type_argument_distribution_variant(&mut normalized, variant);
    }
    normalized
}

struct ResolvedConditionalBranch<'a> {
    branch_text: &'a str,
    type_arguments: Vec<InstantiatedTypeArgument>,
}

fn merge_pattern_binding_shapes(
    lhs: PatternBindingShape,
    rhs: PatternBindingShape,
) -> PatternBindingShape {
    match (lhs, rhs) {
        (
            PatternBindingShape::Object {
                properties: mut lhs_properties,
                string_index: lhs_string_index,
                numeric_index: lhs_numeric_index,
                ..
            },
            PatternBindingShape::Object {
                properties: rhs_properties,
                string_index: rhs_string_index,
                numeric_index: rhs_numeric_index,
                ..
            },
        ) => {
            for (name, rhs_shape) in rhs_properties {
                let next = lhs_properties
                    .remove(&name)
                    .map(|lhs_shape| merge_pattern_binding_shapes(lhs_shape, rhs_shape.clone()))
                    .unwrap_or(rhs_shape);
                lhs_properties.insert(name, next);
            }
            let string_index = match (lhs_string_index.as_deref(), rhs_string_index.as_deref()) {
                (Some(lhs_shape), Some(rhs_shape)) => Some(merge_pattern_binding_shapes(
                    lhs_shape.clone(),
                    rhs_shape.clone(),
                )),
                (Some(lhs_shape), None) => Some(lhs_shape.clone()),
                (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
                (None, None) => None,
            };
            let numeric_index = match (lhs_numeric_index.as_deref(), rhs_numeric_index.as_deref()) {
                (Some(lhs_shape), Some(rhs_shape)) => Some(merge_pattern_binding_shapes(
                    lhs_shape.clone(),
                    rhs_shape.clone(),
                )),
                (Some(lhs_shape), None) => Some(lhs_shape.clone()),
                (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
                (None, None) => None,
            };
            PatternBindingShape::object_with_indexes(lhs_properties, string_index, numeric_index)
        }
        (
            PatternBindingShape::Array {
                elements: lhs_elements,
                rest_element: lhs_rest,
                length_metadata: lhs_length_metadata,
                ..
            },
            PatternBindingShape::Array {
                elements: rhs_elements,
                rest_element: rhs_rest,
                length_metadata: rhs_length_metadata,
                ..
            },
        ) => {
            let len = lhs_elements.len().max(rhs_elements.len());
            let mut elements = Vec::with_capacity(len);
            for index in 0..len {
                let merged = match (lhs_elements.get(index), rhs_elements.get(index)) {
                    (Some(lhs_shape), Some(rhs_shape)) => {
                        merge_pattern_binding_shapes(lhs_shape.clone(), rhs_shape.clone())
                    }
                    (Some(lhs_shape), None) => lhs_shape.clone(),
                    (None, Some(rhs_shape)) => rhs_shape.clone(),
                    (None, None) => PatternBindingShape::unknown(),
                };
                elements.push(merged);
            }
            let rest_element = match (lhs_rest.as_deref(), rhs_rest.as_deref()) {
                (Some(lhs_shape), Some(rhs_shape)) => Some(merge_pattern_binding_shapes(
                    lhs_shape.clone(),
                    rhs_shape.clone(),
                )),
                (Some(lhs_shape), None) => Some(lhs_shape.clone()),
                (None, Some(rhs_shape)) => Some(rhs_shape.clone()),
                (None, None) => None,
            };
            let length_metadata = match (lhs_length_metadata, rhs_length_metadata) {
                (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
                (Some(lhs), None) => Some(lhs),
                (None, Some(rhs)) => Some(rhs),
                _ => None,
            };
            PatternBindingShape::array_with_runtime_length(elements, rest_element, length_metadata)
        }
        (
            PatternBindingShape::Object {
                ty,
                properties,
                string_index,
                numeric_index,
            },
            PatternBindingShape::Plain(rhs_ty),
        ) if matches_nullish_shape_merge(rhs_ty) => PatternBindingShape::Object {
            ty: ty.join(rhs_ty),
            properties,
            string_index,
            numeric_index,
        },
        (
            PatternBindingShape::Plain(lhs_ty),
            PatternBindingShape::Object {
                ty,
                properties,
                string_index,
                numeric_index,
            },
        ) if matches_nullish_shape_merge(lhs_ty) => PatternBindingShape::Object {
            ty: ty.join(lhs_ty),
            properties,
            string_index,
            numeric_index,
        },
        (
            PatternBindingShape::Array {
                ty,
                elements,
                rest_element,
                length_metadata,
            },
            PatternBindingShape::Plain(rhs_ty),
        ) if matches_nullish_shape_merge(rhs_ty) => PatternBindingShape::Array {
            ty: ty.join(rhs_ty),
            elements,
            rest_element,
            length_metadata,
        },
        (
            PatternBindingShape::Plain(lhs_ty),
            PatternBindingShape::Array {
                ty,
                elements,
                rest_element,
                length_metadata,
            },
        ) if matches_nullish_shape_merge(lhs_ty) => PatternBindingShape::Array {
            ty: ty.join(lhs_ty),
            elements,
            rest_element,
            length_metadata,
        },
        (lhs, rhs) => PatternBindingShape::from_type(lhs.ty().join(rhs.ty())),
    }
}

fn union_optional_pattern_shape(
    lhs: Option<PatternBindingShape>,
    rhs: Option<PatternBindingShape>,
) -> Option<PatternBindingShape> {
    match (lhs, rhs) {
        (Some(lhs), Some(rhs)) => Some(union_pattern_binding_shapes(lhs, rhs)),
        (Some(lhs), None) => Some(lhs.with_optional()),
        (None, Some(rhs)) => Some(rhs.with_optional()),
        (None, None) => None,
    }
}

fn union_pattern_binding_shapes(
    lhs: PatternBindingShape,
    rhs: PatternBindingShape,
) -> PatternBindingShape {
    match (lhs, rhs) {
        (
            PatternBindingShape::Object {
                ty: lhs_ty,
                properties: lhs_properties,
                string_index: lhs_string_index,
                numeric_index: lhs_numeric_index,
            },
            PatternBindingShape::Object {
                ty: rhs_ty,
                properties: rhs_properties,
                string_index: rhs_string_index,
                numeric_index: rhs_numeric_index,
            },
        ) => {
            let mut property_names = BTreeSet::new();
            property_names.extend(lhs_properties.keys().cloned());
            property_names.extend(rhs_properties.keys().cloned());
            let mut properties = BTreeMap::new();
            for name in property_names {
                let next = match (lhs_properties.get(&name), rhs_properties.get(&name)) {
                    (Some(lhs_shape), Some(rhs_shape)) => {
                        union_pattern_binding_shapes(lhs_shape.clone(), rhs_shape.clone())
                    }
                    (Some(lhs_shape), None) => lhs_shape.clone().with_optional(),
                    (None, Some(rhs_shape)) => rhs_shape.clone().with_optional(),
                    (None, None) => continue,
                };
                properties.insert(name, next);
            }
            PatternBindingShape::Object {
                ty: lhs_ty.join(rhs_ty),
                properties,
                string_index: union_optional_pattern_shape(
                    lhs_string_index.as_deref().cloned(),
                    rhs_string_index.as_deref().cloned(),
                )
                .map(Box::new),
                numeric_index: union_optional_pattern_shape(
                    lhs_numeric_index.as_deref().cloned(),
                    rhs_numeric_index.as_deref().cloned(),
                )
                .map(Box::new),
            }
        }
        (
            PatternBindingShape::Array {
                ty: lhs_ty,
                elements: lhs_elements,
                rest_element: lhs_rest,
                length_metadata: lhs_length_metadata,
            },
            PatternBindingShape::Array {
                ty: rhs_ty,
                elements: rhs_elements,
                rest_element: rhs_rest,
                length_metadata: rhs_length_metadata,
            },
        ) => {
            let len = lhs_elements.len().max(rhs_elements.len());
            let mut elements = Vec::with_capacity(len);
            for index in 0..len {
                let merged = match (lhs_elements.get(index), rhs_elements.get(index)) {
                    (Some(lhs_shape), Some(rhs_shape)) => {
                        union_pattern_binding_shapes(lhs_shape.clone(), rhs_shape.clone())
                    }
                    (Some(lhs_shape), None) => lhs_shape.clone().with_optional(),
                    (None, Some(rhs_shape)) => rhs_shape.clone().with_optional(),
                    (None, None) => PatternBindingShape::unknown(),
                };
                elements.push(merged);
            }
            let rest_element = union_optional_pattern_shape(
                lhs_rest.as_deref().cloned(),
                rhs_rest.as_deref().cloned(),
            );
            let length_metadata = match (lhs_length_metadata, rhs_length_metadata) {
                (Some(lhs), Some(rhs)) if lhs == rhs => Some(lhs),
                _ => None,
            };
            PatternBindingShape::Array {
                ty: lhs_ty.join(rhs_ty),
                elements,
                rest_element: rest_element.map(Box::new),
                length_metadata,
            }
        }
        (
            PatternBindingShape::Object {
                ty,
                properties,
                string_index,
                numeric_index,
            },
            PatternBindingShape::Plain(rhs_ty),
        ) if matches_nullish_shape_merge(rhs_ty) => PatternBindingShape::Object {
            ty: ty.join(rhs_ty),
            properties,
            string_index,
            numeric_index,
        },
        (
            PatternBindingShape::Plain(lhs_ty),
            PatternBindingShape::Object {
                ty,
                properties,
                string_index,
                numeric_index,
            },
        ) if matches_nullish_shape_merge(lhs_ty) => PatternBindingShape::Object {
            ty: ty.join(lhs_ty),
            properties,
            string_index,
            numeric_index,
        },
        (
            PatternBindingShape::Array {
                ty,
                elements,
                rest_element,
                length_metadata,
            },
            PatternBindingShape::Plain(rhs_ty),
        ) if matches_nullish_shape_merge(rhs_ty) => PatternBindingShape::Array {
            ty: ty.join(rhs_ty),
            elements,
            rest_element,
            length_metadata,
        },
        (
            PatternBindingShape::Plain(lhs_ty),
            PatternBindingShape::Array {
                ty,
                elements,
                rest_element,
                length_metadata,
            },
        ) if matches_nullish_shape_merge(lhs_ty) => PatternBindingShape::Array {
            ty: ty.join(lhs_ty),
            elements,
            rest_element,
            length_metadata,
        },
        (lhs, rhs) => PatternBindingShape::from_type(lhs.ty().join(rhs.ty())),
    }
}

fn overlay_pattern_binding_shape(
    base: PatternBindingShape,
    direct: PatternBindingShape,
) -> PatternBindingShape {
    match (base, direct) {
        (
            PatternBindingShape::Object {
                ty: base_ty,
                mut properties,
                string_index,
                numeric_index,
            },
            PatternBindingShape::Object {
                ty: direct_ty,
                properties: direct_properties,
                string_index: direct_string_index,
                numeric_index: direct_numeric_index,
            },
        ) => {
            for (name, shape) in direct_properties {
                properties.insert(name, shape);
            }
            PatternBindingShape::Object {
                ty: if matches!(direct_ty, CheckedType::Unknown) {
                    base_ty
                } else {
                    direct_ty
                },
                properties,
                string_index: if direct_string_index.is_some() {
                    direct_string_index
                } else {
                    string_index
                },
                numeric_index: if direct_numeric_index.is_some() {
                    direct_numeric_index
                } else {
                    numeric_index
                },
            }
        }
        (base, PatternBindingShape::Plain(CheckedType::Unknown)) => base,
        (_, direct) => direct,
    }
}

struct Checker<'a> {
    source: &'a SourceText,
    parsed: &'a ParsedSource,
    bound: &'a BoundSource,
    declaration_symbols: BTreeMap<(usize, usize), SymbolId>,
    callable_signatures: BTreeMap<SymbolId, Vec<CallableSignatureRecord>>,
    predicate_signatures: BTreeMap<SymbolId, PredicateSignature>,
    call_target_aliases: BTreeMap<SymbolId, SymbolId>,
    binding_shapes: BTreeMap<SymbolId, PatternBindingShape>,
    portable_type_parameters: BTreeMap<SymbolId, Vec<GenericTypeParameter>>,
    portable_shape_texts: BTreeMap<SymbolId, Vec<String>>,
    receiver_members: BTreeMap<SymbolId, BTreeMap<String, ReceiverMethodProofKind>>,
    receiver_properties: BTreeMap<SymbolId, BTreeMap<String, ReceiverPropertyProofKind>>,
    receiver_callable_signatures:
        BTreeMap<SymbolId, BTreeMap<String, Vec<CallableSignatureRecord>>>,
    receiver_bindings: BTreeMap<SymbolId, SymbolId>,
    receiver_binding_shapes: BTreeMap<SymbolId, ExactReceiverBindingShape>,
    direct_eval_host_scopes: BTreeSet<ScopeId>,
    return_type_stack: Vec<CheckedType>,
    break_targets: Vec<JumpTarget>,
    continue_targets: Vec<JumpTarget>,
    checked: CheckedSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ExactReceiverEvidence {
    symbol: Option<SymbolId>,
    receiver_type: SymbolId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MemberSlotBoundary {
    Targeted {
        boundary: MemberBoundaryKey,
        requirement: ReceiverSlotGuardRequirement,
    },
    HostWide,
}

#[derive(Clone, Debug, Default)]
struct JumpTarget {
    label: Option<String>,
    env: Option<Environment>,
}

impl<'a> Checker<'a> {
    fn new(source: &'a SourceText, parsed: &'a ParsedSource, bound: &'a BoundSource) -> Self {
        Self::new_with_ambient_symbols(source, parsed, bound, &[])
    }

    fn new_with_ambient_types(
        source: &'a SourceText,
        parsed: &'a ParsedSource,
        bound: &'a BoundSource,
        ambient_types: &[AmbientTypeBinding],
    ) -> Self {
        let ambient = ambient_symbol_metadata_from_type_bindings(bound, ambient_types);
        Self::new_with_ambient_symbols(source, parsed, bound, &ambient)
    }

    fn new_with_ambient_symbols(
        source: &'a SourceText,
        parsed: &'a ParsedSource,
        bound: &'a BoundSource,
        ambient_symbols: &[AmbientSymbolMetadata],
    ) -> Self {
        let mut merged_ambient_symbols = builtin_ambient_symbols(bound);
        merged_ambient_symbols.extend_from_slice(ambient_symbols);
        let declaration_symbols: BTreeMap<(usize, usize), SymbolId> = bound
            .declarations
            .iter()
            .map(|declaration| {
                (
                    (
                        declaration.name_span.start().raw(),
                        declaration.name_span.end().raw(),
                    ),
                    declaration.symbol,
                )
            })
            .collect();
        let mut checked = CheckedSource {
            symbol_names: bound.symbols.iter().map(|symbol| symbol.name.clone()).collect(),
            symbol_types: vec![CheckedType::Unknown; bound.symbols.len()],
            receiver_types: vec![None; bound.symbols.len()],
            receiver_binding_shapes: vec![None; bound.symbols.len()],
            builtin_symbols: vec![false; bound.symbols.len()],
            references: Vec::new(),
            expression_types: BTreeMap::new(),
            declaration_symbols: declaration_symbols.clone(),
            specialization_evidence: Vec::new(),
            bounds_check_evidence: Vec::new(),
            call_target_evidence: Vec::new(),
            member_slot_evidence: Vec::new(),
            exact_receiver_evidence: Vec::new(),
            source_array_representation_evidence: Vec::new(),
            diagnostics: Vec::new(),
        };
        let mut callable_signatures = BTreeMap::new();
        let mut binding_shapes = BTreeMap::new();
        let mut portable_type_parameters = BTreeMap::new();
        let mut portable_shape_texts = BTreeMap::new();
        let mut receiver_members = BTreeMap::new();
        let mut receiver_properties = BTreeMap::new();
        let mut receiver_callable_signatures = BTreeMap::new();
        let mut receiver_binding_shapes = BTreeMap::new();
        for ambient in &merged_ambient_symbols {
            if let Some(slot) = checked.symbol_types.get_mut(ambient.symbol.raw()) {
                *slot = ambient.ty;
            }
            if ambient.builtin
                && let Some(slot) = checked.builtin_symbols.get_mut(ambient.symbol.raw())
            {
                *slot = true;
            }
            if let Some(shape) = ambient.binding_shape.clone() {
                binding_shapes.insert(ambient.symbol, shape);
            }
            if !ambient.portable_type_parameters.is_empty() {
                portable_type_parameters
                    .insert(ambient.symbol, ambient.portable_type_parameters.clone());
            }
            if !ambient.portable_shape_texts.is_empty() {
                portable_shape_texts.insert(ambient.symbol, ambient.portable_shape_texts.clone());
            }
            if let Some(shape) = ambient.receiver_shape.clone() {
                receiver_binding_shapes.insert(ambient.symbol, shape);
            }
            if !ambient.callable_signatures.is_empty() {
                callable_signatures.insert(ambient.symbol, ambient.callable_signatures.clone());
            }
            if !ambient.receiver_members.is_empty() {
                receiver_members.insert(ambient.symbol, ambient.receiver_members.clone());
            }
            if !ambient.receiver_properties.is_empty() {
                receiver_properties.insert(ambient.symbol, ambient.receiver_properties.clone());
            }
            if !ambient.receiver_callable_signatures.is_empty() {
                receiver_callable_signatures
                    .insert(ambient.symbol, ambient.receiver_callable_signatures.clone());
            }
        }
        Self {
            source,
            parsed,
            bound,
            declaration_symbols: declaration_symbols.clone(),
            callable_signatures,
            predicate_signatures: BTreeMap::new(),
            call_target_aliases: BTreeMap::new(),
            binding_shapes,
            portable_type_parameters,
            portable_shape_texts,
            receiver_members,
            receiver_properties,
            receiver_callable_signatures,
            receiver_bindings: BTreeMap::new(),
            receiver_binding_shapes,
            direct_eval_host_scopes: BTreeSet::new(),
            return_type_stack: Vec::new(),
            break_targets: Vec::new(),
            continue_targets: Vec::new(),
            checked,
        }
    }

    fn check(mut self) -> CheckedSource {
        self.collect_declared_types(self.parsed.root.as_ref(), self.bound.root_scope);
        self.collect_callable_signatures(self.parsed.root.as_ref(), self.bound.root_scope);
        for _ in 0..4 {
            let mut changed = false;
            self.refine_inferred_callable_signatures(
                self.parsed.root.as_ref(),
                self.bound.root_scope,
                &mut changed,
            );
            if !changed {
                break;
            }
        }
        self.collect_receiver_metadata(self.parsed.root.as_ref(), self.bound.root_scope);
        self.collect_import_equals_metadata();
        self.collect_function_predicate_signatures(
            self.parsed.root.as_ref(),
            self.bound.root_scope,
        );
        self.collect_direct_eval_host_scopes(self.parsed.root.as_ref(), self.bound.root_scope);
        let state =
            FlowState::reachable(self.seed_scope(self.bound.root_scope, Environment::new()));
        let _ = self.analyze_sequence(
            direct_child_nodes(self.parsed.root.as_ref()).collect(),
            self.bound.root_scope,
            state,
        );
        for (symbol, receiver_type) in &self.receiver_bindings {
            if let Some(slot) = self.checked.receiver_types.get_mut(symbol.raw()) {
                *slot = Some(*receiver_type);
            }
        }
        for (symbol, shape) in &self.receiver_binding_shapes {
            if let Some(slot) = self.checked.receiver_binding_shapes.get_mut(symbol.raw()) {
                *slot = Some(shape.clone());
            }
        }
        self.checked
    }

    fn namespace_declaration_scope(&self, node: &GreenNode, parent_scope: ScopeId) -> ScopeId {
        let mut scope = parent_scope;
        let mut saw_segment = false;
        let mut names = direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .filter_map(|child| identifier_text(self.source, child))
            .collect::<Vec<_>>();
        if names.is_empty()
            && let Some(name) = node.children().iter().find_map(|element| match element {
                GreenElement::Token(token)
                    if token.kind == TokenKind::StringLiteral && !token.missing =>
                {
                    token_text(self.source, token)
                        .map(|text| unquote_string_literal(&text).to_string())
                }
                _ => None,
            })
        {
            names.push(name);
        }
        for name in names {
            let Some(symbol) = self.bound.lookup_symbol(scope, &name) else {
                return parent_scope;
            };
            let Some(namespace_scope) = self.bound.symbol(symbol).namespace_scope else {
                return parent_scope;
            };
            scope = namespace_scope;
            saw_segment = true;
        }
        if saw_segment { scope } else { parent_scope }
    }

    fn collect_import_equals_metadata(&mut self) {
        let aliases = self
            .bound
            .imports
            .iter()
            .filter(|entry| matches!(entry.kind, ImportEntryKind::Equals))
            .map(|entry| entry.local_symbol)
            .collect::<Vec<_>>();
        for symbol in aliases {
            let Some(target) = self.resolve_import_equals_target_symbol(symbol) else {
                continue;
            };
            if target == symbol {
                continue;
            }
            let target_type = self.checked.declared_type(target);
            if !matches!(target_type, CheckedType::Unknown) {
                let slot = &mut self.checked.symbol_types[symbol.raw()];
                *slot = match (*slot, target_type) {
                    (CheckedType::Unknown, next) => next,
                    (current, CheckedType::Unknown) => current,
                    (current, next) => current.join(next),
                };
            }
            let shape = self.static_shape_for_symbol(target);
            if !matches!(
                shape.ty(),
                CheckedType::Unknown | CheckedType::UnknownNonNull | CheckedType::Any
            ) {
                self.binding_shapes.insert(symbol, shape);
            }
            let receiver_shape = self.static_receiver_binding_shape(target);
            if !receiver_shape.is_unknown() {
                if let Some(receiver_type) = receiver_shape.exact_symbol {
                    self.receiver_bindings.insert(symbol, receiver_type);
                }
                self.receiver_binding_shapes.insert(symbol, receiver_shape);
            }
            if let Some(call_target) = self.static_call_target_alias(target) {
                self.call_target_aliases.insert(symbol, call_target);
            }
        }
    }

    fn collect_declared_types(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_declared_types(child, scope);
                }
            }
            SyntaxNodeKind::CatchClause => {
                self.collect_catch_clause_types(node, parent_scope);
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_declared_types(child, scope);
                }
            }
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => {
                self.collect_function_like_types(node, parent_scope)
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                self.collect_class_like_types(node, parent_scope)
            }
            SyntaxNodeKind::EnumDeclaration => self.collect_enum_like_types(node, parent_scope),
            SyntaxNodeKind::NamespaceDeclaration => {
                let scope = self.namespace_declaration_scope(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_declared_types(child, scope);
                }
                self.collect_namespace_like_types(node);
            }
            SyntaxNodeKind::VariableDeclaration => {
                self.collect_variable_declaration_types(node, parent_scope)
            }
            SyntaxNodeKind::Parameter => self.collect_parameter_types(node, parent_scope),
            _ => {
                for child in direct_child_nodes(node) {
                    self.collect_declared_types(child, parent_scope);
                }
            }
        }
    }

    fn collect_variable_declaration_types(&mut self, node: &GreenNode, scope: ScopeId) {
        let annotation = self.extract_declared_type(node);
        let inferred = if matches!(annotation, CheckedType::Unknown) {
            self.inferred_variable_declaration_type(node, scope)
        } else {
            annotation
        };
        let inferred_shape = if matches!(annotation, CheckedType::Unknown) {
            self.inferred_variable_declaration_shape(node, scope)
        } else {
            None
        };
        if let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) {
            match target.kind() {
                SyntaxNodeKind::BindingIdentifier => {
                    self.set_declared_type_for_binding(target, inferred);
                    let shape = inferred_shape
                        .clone()
                        .unwrap_or_else(|| self.binding_shape_from_annotation(node, scope));
                    self.record_binding_shape(target, shape);
                }
                _ => {
                    let shape = inferred_shape
                        .unwrap_or_else(|| self.binding_shape_from_annotation(node, scope));
                    self.set_pattern_binding_types_from_shape(target, shape, scope);
                }
            }
        }
        for child in direct_child_nodes(node) {
            self.collect_declared_types(child, scope);
        }
    }

    fn collect_parameter_types(&mut self, node: &GreenNode, scope: ScopeId) {
        let annotation = self.extract_declared_type(node);
        let declared = if matches!(annotation, CheckedType::Unknown) {
            CheckedType::Any
        } else {
            annotation
        };
        if let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) {
            match target.kind() {
                SyntaxNodeKind::BindingIdentifier => {
                    self.set_declared_type_for_binding(target, declared);
                    let shape = if matches!(annotation, CheckedType::Unknown) {
                        PatternBindingShape::from_type(declared)
                    } else {
                        self.binding_shape_from_annotation(node, scope)
                    };
                    self.record_binding_shape(target, shape);
                }
                _ => {
                    let shape = if matches!(annotation, CheckedType::Unknown) {
                        PatternBindingShape::from_type(declared)
                    } else {
                        self.binding_shape_from_annotation(node, scope)
                    };
                    self.set_pattern_binding_types_from_shape(target, shape, scope);
                }
            }
        }
        for child in direct_child_nodes(node) {
            self.collect_declared_types(child, scope);
        }
    }

    fn collect_catch_clause_types(&mut self, node: &GreenNode, scope: ScopeId) {
        let annotation = self.extract_declared_type(node);
        if let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) {
            match target.kind() {
                SyntaxNodeKind::BindingIdentifier => {
                    self.set_declared_type_for_binding(target, annotation);
                    let shape = self.binding_shape_from_annotation(node, scope);
                    self.record_binding_shape(target, shape);
                }
                _ => {
                    let shape = self.binding_shape_from_annotation(node, scope);
                    self.set_pattern_binding_types_from_shape(target, shape, scope);
                }
            }
        }
    }

    fn collect_function_like_types(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        if let Some(name) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
        {
            self.set_declared_type_for_binding(name, CheckedType::Known(TrackedTypeSet::FUNCTION));
        }
        let scope = self
            .find_child_scope(parent_scope, ScopeKind::Function, node.span())
            .unwrap_or(parent_scope);
        for child in direct_child_nodes(node) {
            self.collect_declared_types(child, scope);
        }
    }

    fn collect_class_like_types(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        if let Some(name) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
        {
            self.set_declared_type_for_binding(name, CheckedType::Known(TrackedTypeSet::FUNCTION));
        }
        let scope = self
            .find_child_scope(parent_scope, ScopeKind::Class, node.span())
            .unwrap_or(parent_scope);
        for child in direct_child_nodes(node) {
            self.collect_declared_types(child, scope);
        }
    }

    fn collect_enum_like_types(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        if let Some(name) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
        {
            self.set_declared_type_for_binding(name, CheckedType::Known(TrackedTypeSet::OBJECT));
        }
        for child in direct_child_nodes(node) {
            self.collect_declared_types(child, parent_scope);
        }
    }

    fn collect_namespace_like_types(&mut self, node: &GreenNode) {
        for binding in direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
        {
            self.set_declared_type_for_binding(binding, CheckedType::Known(TrackedTypeSet::OBJECT));
            let Some(symbol) = self.binding_symbol(binding) else {
                continue;
            };
            let mut visiting = BTreeSet::new();
            let shape = self.namespace_value_binding_shape_for_symbol(symbol, &mut visiting);
            self.record_binding_shape(binding, shape);
            let mut visiting = BTreeSet::new();
            let receiver_shape =
                self.namespace_value_receiver_shape_for_symbol(symbol, &mut visiting);
            self.record_receiver_binding_shape(binding, &receiver_shape);
        }
    }

    fn collect_function_predicate_signatures(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_function_predicate_signatures(child, scope);
                }
            }
            SyntaxNodeKind::CatchClause => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_function_predicate_signatures(child, scope);
                }
            }
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => {
                self.collect_function_predicate_signature(node);
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Function, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_function_predicate_signatures(child, scope);
                }
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Class, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_function_predicate_signatures(child, scope);
                }
            }
            _ => {
                for child in direct_child_nodes(node) {
                    self.collect_function_predicate_signatures(child, parent_scope);
                }
            }
        }
    }

    fn collect_function_predicate_signature(&mut self, node: &GreenNode) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let Some(signature) = self.extract_predicate_signature(node) else {
            return;
        };
        self.predicate_signatures.insert(symbol, signature);
    }

    fn collect_direct_eval_host_scopes(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        let scope = match node.kind() {
            SyntaxNodeKind::BlockStatement => self
                .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                .unwrap_or(parent_scope),
            SyntaxNodeKind::CatchClause => self
                .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                .unwrap_or(parent_scope),
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => self
                .find_child_scope(parent_scope, ScopeKind::Function, node.span())
                .unwrap_or(parent_scope),
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => self
                .find_child_scope(parent_scope, ScopeKind::Class, node.span())
                .unwrap_or(parent_scope),
            SyntaxNodeKind::NamespaceDeclaration => {
                self.namespace_declaration_scope(node, parent_scope)
            }
            _ => parent_scope,
        };
        if self.is_direct_eval_call(node, scope) {
            self.direct_eval_host_scopes
                .insert(self.direct_eval_host_scope(scope));
        }
        for child in direct_child_nodes(node) {
            self.collect_direct_eval_host_scopes(child, scope);
        }
    }

    fn is_direct_eval_call(&self, node: &GreenNode, scope: ScopeId) -> bool {
        if node.kind() != SyntaxNodeKind::CallExpression {
            return false;
        }
        let Some((callee, _)) = call_parts(node) else {
            return false;
        };
        let callee = transparent_expression_root(callee);
        identifier_text(self.source, callee).as_deref() == Some("eval")
            && self.identifier_symbol(callee, scope).is_none()
    }

    fn is_delete_expression(&self, node: &GreenNode) -> bool {
        node.kind() == SyntaxNodeKind::UnaryExpression
            && first_direct_significant_token(node).map(|token| token.kind)
                == Some(TokenKind::DeleteKeyword)
    }

    fn is_descriptor_mutation_call(&self, node: &GreenNode, scope: ScopeId) -> bool {
        self.is_builtin_global_member_call(
            node,
            scope,
            "Object",
            &["defineProperty", "defineProperties"],
        ) || self.is_builtin_global_member_call(
            node,
            scope,
            "Reflect",
            &["defineProperty", "deleteProperty"],
        )
    }

    fn is_prototype_mutation_call(&self, node: &GreenNode, scope: ScopeId) -> bool {
        self.is_builtin_global_member_call(node, scope, "Object", &["setPrototypeOf"])
            || self.is_builtin_global_member_call(node, scope, "Reflect", &["setPrototypeOf"])
    }

    fn is_builtin_global_member_call(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_name: &str,
        member_names: &[&str],
    ) -> bool {
        if node.kind() != SyntaxNodeKind::CallExpression {
            return false;
        }
        let Some((callee, _)) = call_parts(node) else {
            return false;
        };
        let callee = transparent_expression_root(callee);
        let Some((receiver, member_name)) = member_expression_parts(self.source, callee) else {
            return false;
        };
        let receiver = transparent_expression_root(receiver);
        let Some(symbol) = self.identifier_symbol(receiver, scope) else {
            return false;
        };
        member_names
            .iter()
            .any(|candidate| *candidate == member_name)
            && self.checked.builtin_symbol_name(symbol) == Some(receiver_name)
    }

    fn member_slot_boundary(&self, node: &GreenNode, scope: ScopeId) -> Option<MemberSlotBoundary> {
        self.member_slot_boundary_for_delete(node, scope)
            .or_else(|| self.member_slot_boundary_for_descriptor_mutation_call(node, scope))
            .or_else(|| self.member_slot_boundary_for_prototype_mutation_call(node, scope))
            .or_else(|| self.member_slot_boundary_for_prototype_assignment(node, scope))
    }

    fn member_slot_boundary_for_delete(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<MemberSlotBoundary> {
        if !self.is_delete_expression(node) {
            return None;
        }
        let target = direct_child_nodes(node).next()?;
        let target = transparent_expression_root(target);
        let (receiver, property) = member_expression_access(self.source, target)?;
        Some(self.member_slot_boundary_for_receiver(
            receiver,
            scope,
            static_member_property_name(self.source, property),
            ReceiverSlotGuardRequirement::descriptor_version(),
        ))
    }

    fn member_slot_boundary_for_descriptor_mutation_call(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<MemberSlotBoundary> {
        if !self.is_descriptor_mutation_call(node, scope) {
            return None;
        }
        let (callee, arguments) = call_parts(node)?;
        let callee = transparent_expression_root(callee);
        let (_, member_name) = member_expression_parts(self.source, callee)?;
        let target = transparent_expression_root(*arguments.first()?);
        let property = match member_name.as_str() {
            "defineProperty" | "deleteProperty" => arguments
                .get(1)
                .and_then(|property| static_property_name_expression(self.source, property)),
            "defineProperties" => None,
            _ => None,
        };
        Some(self.member_slot_boundary_for_receiver(
            target,
            scope,
            property,
            ReceiverSlotGuardRequirement::descriptor_version(),
        ))
    }

    fn member_slot_boundary_for_prototype_mutation_call(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<MemberSlotBoundary> {
        if !self.is_prototype_mutation_call(node, scope) {
            return None;
        }
        let (_, arguments) = call_parts(node)?;
        let target = transparent_expression_root(*arguments.first()?);
        Some(self.member_slot_boundary_for_receiver(
            target,
            scope,
            None,
            ReceiverSlotGuardRequirement::prototype_version(),
        ))
    }

    fn member_slot_boundary_for_prototype_assignment(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<MemberSlotBoundary> {
        let (lhs, _, _) = assignment_parts(node)?;
        let lhs = transparent_expression_root(lhs);
        if let Some((receiver, property)) = member_expression_access(self.source, lhs) {
            if static_member_property_name(self.source, property).as_deref() == Some("__proto__") {
                return Some(self.member_slot_boundary_for_receiver(
                    receiver,
                    scope,
                    None,
                    ReceiverSlotGuardRequirement::prototype_version(),
                ));
            }
            if let Some(receiver_type) = self.prototype_object_type_symbol(receiver, scope) {
                return Some(MemberSlotBoundary::Targeted {
                    boundary: MemberBoundaryKey {
                        target: MemberBoundaryTarget::ReceiverType(receiver_type),
                        member_name: static_member_property_name(self.source, property),
                    },
                    requirement: ReceiverSlotGuardRequirement::prototype_version(),
                });
            }
        }
        if let Some(receiver_type) = self.prototype_object_type_symbol(lhs, scope) {
            return Some(MemberSlotBoundary::Targeted {
                boundary: MemberBoundaryKey {
                    target: MemberBoundaryTarget::ReceiverType(receiver_type),
                    member_name: None,
                },
                requirement: ReceiverSlotGuardRequirement::prototype_version(),
            });
        }
        self.member_expression_chain_contains(lhs, "prototype")
            .then_some(MemberSlotBoundary::HostWide)
    }

    fn member_slot_boundary_for_receiver(
        &self,
        receiver: &GreenNode,
        scope: ScopeId,
        member_name: Option<String>,
        requirement: ReceiverSlotGuardRequirement,
    ) -> MemberSlotBoundary {
        let receiver = transparent_expression_root(receiver);
        if let Some(receiver_type) = self.prototype_object_type_symbol(receiver, scope) {
            return MemberSlotBoundary::Targeted {
                boundary: MemberBoundaryKey {
                    target: MemberBoundaryTarget::ReceiverType(receiver_type),
                    member_name,
                },
                requirement,
            };
        }
        if let Some(symbol) = self.identifier_symbol(receiver, scope) {
            return MemberSlotBoundary::Targeted {
                boundary: MemberBoundaryKey {
                    target: MemberBoundaryTarget::Symbol(symbol),
                    member_name,
                },
                requirement,
            };
        }
        MemberSlotBoundary::HostWide
    }

    fn prototype_object_type_symbol(&self, node: &GreenNode, scope: ScopeId) -> Option<SymbolId> {
        let node = transparent_expression_root(node);
        let (receiver, member_name) = member_expression_parts(self.source, node)?;
        if member_name != "prototype" {
            return None;
        }
        self.identifier_symbol(transparent_expression_root(receiver), scope)
    }

    fn member_expression_chain_contains(&self, node: &GreenNode, member_name: &str) -> bool {
        let mut current = transparent_expression_root(node);
        loop {
            let Some((receiver, current_member)) = member_expression_parts(self.source, current)
            else {
                return false;
            };
            if current_member == member_name {
                return true;
            }
            current = transparent_expression_root(receiver);
        }
    }

    fn collect_callable_signatures(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, scope);
                }
            }
            SyntaxNodeKind::CatchClause => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                    .unwrap_or(parent_scope);
                self.collect_binding_callable_signature(node, scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, scope);
                }
            }
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => {
                self.collect_function_callable_signature(node, parent_scope);
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Function, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, scope);
                }
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Class, node.span())
                    .unwrap_or(parent_scope);
                self.collect_class_callable_signature(node, scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, scope);
                }
            }
            SyntaxNodeKind::InterfaceDeclaration => {
                self.collect_interface_callable_signatures(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, parent_scope);
                }
            }
            SyntaxNodeKind::TypeAliasDeclaration => {
                self.collect_type_alias_callable_signatures(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, parent_scope);
                }
            }
            SyntaxNodeKind::NamespaceDeclaration => {
                let scope = self.namespace_declaration_scope(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, scope);
                }
            }
            SyntaxNodeKind::VariableDeclaration | SyntaxNodeKind::Parameter => {
                self.collect_binding_callable_signature(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, parent_scope);
                }
            }
            _ => {
                for child in direct_child_nodes(node) {
                    self.collect_callable_signatures(child, parent_scope);
                }
            }
        }
    }

    fn collect_function_callable_signature(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let Some(signature) = self.callable_signature_record_from_function_like(node, scope) else {
            return;
        };
        self.callable_signatures
            .entry(symbol)
            .or_default()
            .push(signature);
    }

    fn collect_class_callable_signature(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let records = self.class_constructor_signature_records(node, scope);
        self.callable_signatures
            .entry(symbol)
            .or_default()
            .extend(records);
    }

    fn collect_binding_callable_signature(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return;
        };
        if target.kind() != SyntaxNodeKind::BindingIdentifier {
            return;
        }
        let Some(symbol) = self.binding_symbol(target) else {
            return;
        };
        let signatures = if let Some(type_node) = declared_type_node(node) {
            self.callable_signature_records_from_type_node(type_node, scope)
        } else {
            self.callable_signature_records_from_initializer(node, scope)
        };
        if signatures.is_empty() {
            return;
        }
        self.callable_signatures
            .entry(symbol)
            .or_default()
            .extend(signatures);
    }

    fn collect_interface_callable_signatures(&mut self, node: &GreenNode, scope: ScopeId) {
        let symbol = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
            .or_else(|| {
                direct_child_nodes(node)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                    .and_then(|child| identifier_text(self.source, child))
                    .and_then(|name| self.bound.resolve_symbol(scope, &name))
            });
        let Some(symbol) = symbol else {
            return;
        };
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
        else {
            return;
        };
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let mut signatures = self
            .callable_signatures
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        for member in direct_child_nodes(body).filter(|member| {
            matches!(
                member.kind(),
                SyntaxNodeKind::CallSignature | SyntaxNodeKind::ConstructSignature
            )
        }) {
            signatures.extend(
                self.callable_signature_records_from_type_node_with_receiver_type_parameters(
                    member,
                    scope,
                    &outer_type_parameters,
                ),
            );
        }
        if !signatures.is_empty() {
            self.callable_signatures.insert(symbol, signatures);
        }
    }

    fn collect_type_alias_callable_signatures(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let Some(target) = type_alias_target_node(node) else {
            return;
        };
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let signatures = self
            .callable_signature_records_from_type_node_with_receiver_type_parameters(
                target,
                scope,
                &outer_type_parameters,
            );
        if !signatures.is_empty() {
            self.callable_signatures.insert(symbol, signatures);
        }
    }

    fn collect_receiver_metadata(&mut self, node: &GreenNode, parent_scope: ScopeId) {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, scope);
                }
            }
            SyntaxNodeKind::CatchClause => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                    .unwrap_or(parent_scope);
                self.collect_receiver_binding(node, scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, scope);
                }
            }
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Function, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, scope);
                }
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Class, node.span())
                    .unwrap_or(parent_scope);
                self.collect_class_receiver_members(node, scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, scope);
                }
            }
            SyntaxNodeKind::NamespaceDeclaration => {
                let scope = self.namespace_declaration_scope(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, scope);
                }
            }
            SyntaxNodeKind::InterfaceDeclaration => {
                self.collect_interface_receiver_members(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, parent_scope);
                }
            }
            SyntaxNodeKind::TypeAliasDeclaration => {
                self.collect_type_alias_receiver_members(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, parent_scope);
                }
            }
            SyntaxNodeKind::VariableDeclaration | SyntaxNodeKind::Parameter => {
                self.collect_call_target_binding(node, parent_scope);
                self.collect_receiver_binding(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, parent_scope);
                }
            }
            _ => {
                for child in direct_child_nodes(node) {
                    self.collect_receiver_metadata(child, parent_scope);
                }
            }
        }
    }

    fn collect_class_receiver_members(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        else {
            return;
        };
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let mut members = self
            .receiver_members
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut properties = self
            .receiver_properties
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut signatures = self
            .receiver_callable_signatures
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut blocked = BTreeSet::new();
        for member in direct_child_nodes(body) {
            let Some(name) = simple_member_name(self.source, member) else {
                continue;
            };
            if is_static_member(member) {
                continue;
            }
            match member.kind() {
                SyntaxNodeKind::MethodDeclaration => {
                    if blocked.contains(&name) {
                        continue;
                    }
                    let signature = self
                        .callable_signature_record_from_function_like_with_receiver_type_parameters(
                            member,
                            scope,
                            &outer_type_parameters,
                        );
                    if properties.contains_key(&name)
                        || members
                            .get(&name)
                            .is_some_and(|kind| *kind != ReceiverMethodProofKind::ClassMethod)
                    {
                        blocked.insert(name.clone());
                        members.remove(&name);
                        properties.remove(&name);
                        signatures.remove(&name);
                    } else {
                        members.insert(name.clone(), ReceiverMethodProofKind::ClassMethod);
                        if let Some(signature) = signature {
                            signatures.entry(name.clone()).or_default().push(signature);
                        }
                    }
                }
                SyntaxNodeKind::PropertyDeclaration => {
                    if blocked.contains(&name) {
                        continue;
                    }
                    if members.contains_key(&name)
                        || properties
                            .insert(name.clone(), ReceiverPropertyProofKind::ClassDataProperty)
                            .is_some()
                    {
                        blocked.insert(name.clone());
                        members.remove(&name);
                        properties.remove(&name);
                        signatures.remove(&name);
                    }
                }
                SyntaxNodeKind::AccessorDeclaration => {
                    blocked.insert(name.clone());
                    members.remove(&name);
                    properties.remove(&name);
                    signatures.remove(&name);
                }
                _ => {}
            }
        }
        if !members.is_empty() {
            self.receiver_members.insert(symbol, members);
        }
        if !properties.is_empty() {
            self.receiver_properties.insert(symbol, properties);
        }
        if !signatures.is_empty() {
            self.receiver_callable_signatures.insert(symbol, signatures);
        }
    }

    fn collect_interface_receiver_members(&mut self, node: &GreenNode, scope: ScopeId) {
        let symbol = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
            .or_else(|| {
                direct_child_nodes(node)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
                    .and_then(|child| identifier_text(self.source, child))
                    .and_then(|name| self.bound.resolve_symbol(scope, &name))
            });
        let Some(symbol) = symbol else {
            return;
        };
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
        else {
            return;
        };
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let mut members = self
            .receiver_members
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut properties = self
            .receiver_properties
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut signatures = self
            .receiver_callable_signatures
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut blocked = BTreeSet::new();
        for member in direct_child_nodes(body) {
            let Some(name) = simple_member_name(self.source, member) else {
                continue;
            };
            let entry = match member.kind() {
                SyntaxNodeKind::MethodSignature => (
                    Some(ReceiverMethodProofKind::InterfaceMethod),
                    None,
                    self.callable_signature_record_from_function_like_with_receiver_type_parameters(
                        member,
                        scope,
                        &outer_type_parameters,
                    ),
                ),
                SyntaxNodeKind::PropertySignature if interface_property_is_callable(member) => (
                    Some(ReceiverMethodProofKind::InterfaceFunctionProperty),
                    None,
                    declared_type_node(member).and_then(|type_node| {
                        self.callable_signature_record_from_type_node_with_receiver_type_parameters(
                            type_node,
                            scope,
                            &outer_type_parameters,
                        )
                    }),
                ),
                SyntaxNodeKind::PropertySignature => (
                    None,
                    Some(ReceiverPropertyProofKind::InterfaceDataProperty),
                    None,
                ),
                _ => {
                    blocked.insert(name.clone());
                    members.remove(&name);
                    properties.remove(&name);
                    signatures.remove(&name);
                    continue;
                }
            };
            if blocked.contains(&name) {
                continue;
            }
            let (method_kind, property_kind, signature) = entry;
            let duplicate = match (method_kind, property_kind) {
                (Some(method_kind), None) => {
                    properties.contains_key(&name)
                        || members
                            .get(&name)
                            .is_some_and(|existing| *existing != method_kind)
                }
                (None, Some(property_kind)) => {
                    members.contains_key(&name)
                        || properties
                            .get(&name)
                            .is_some_and(|existing| *existing != property_kind)
                }
                _ => true,
            };
            if duplicate {
                blocked.insert(name.clone());
                members.remove(&name);
                properties.remove(&name);
                signatures.remove(&name);
            } else {
                if let Some(method_kind) = method_kind {
                    members.insert(name.clone(), method_kind);
                }
                if let Some(property_kind) = property_kind {
                    properties.insert(name.clone(), property_kind);
                }
                if let Some(signature) = signature {
                    signatures.entry(name.clone()).or_default().push(signature);
                }
            }
        }
        if !members.is_empty() {
            self.receiver_members.insert(symbol, members);
        }
        if !properties.is_empty() {
            self.receiver_properties.insert(symbol, properties);
        }
        if !signatures.is_empty() {
            self.receiver_callable_signatures.insert(symbol, signatures);
        }
    }

    fn collect_type_alias_receiver_members(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let Some(target) = type_alias_target_node(node) else {
            return;
        };
        let Some(body) = type_alias_exact_receiver_body_node(target) else {
            return;
        };
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let mut members = self
            .receiver_members
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut properties = self
            .receiver_properties
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut signatures = self
            .receiver_callable_signatures
            .get(&symbol)
            .cloned()
            .unwrap_or_default();
        let mut blocked = BTreeSet::new();
        for member in direct_child_nodes(body) {
            let Some(name) = binding_property_name(self.source, member) else {
                continue;
            };
            let entry = match member.kind() {
                SyntaxNodeKind::MethodSignature => (
                    Some(ReceiverMethodProofKind::InterfaceMethod),
                    None,
                    self.callable_signature_record_from_function_like_with_receiver_type_parameters(
                        member,
                        scope,
                        &outer_type_parameters,
                    ),
                ),
                SyntaxNodeKind::PropertySignature if interface_property_is_callable(member) => (
                    Some(ReceiverMethodProofKind::InterfaceFunctionProperty),
                    None,
                    declared_type_node(member).and_then(|type_node| {
                        self.callable_signature_record_from_type_node_with_receiver_type_parameters(
                            type_node,
                            scope,
                            &outer_type_parameters,
                        )
                    }),
                ),
                SyntaxNodeKind::PropertySignature => (
                    None,
                    Some(ReceiverPropertyProofKind::InterfaceDataProperty),
                    None,
                ),
                _ => {
                    blocked.insert(name.clone());
                    members.remove(&name);
                    properties.remove(&name);
                    signatures.remove(&name);
                    continue;
                }
            };
            if blocked.contains(&name) {
                continue;
            }
            let (method_kind, property_kind, signature) = entry;
            let duplicate = match (method_kind, property_kind) {
                (Some(method_kind), None) => {
                    properties.contains_key(&name)
                        || members
                            .get(&name)
                            .is_some_and(|existing| *existing != method_kind)
                }
                (None, Some(property_kind)) => {
                    members.contains_key(&name)
                        || properties
                            .get(&name)
                            .is_some_and(|existing| *existing != property_kind)
                }
                _ => true,
            };
            if duplicate {
                blocked.insert(name.clone());
                members.remove(&name);
                properties.remove(&name);
                signatures.remove(&name);
            } else {
                if let Some(method_kind) = method_kind {
                    members.insert(name.clone(), method_kind);
                }
                if let Some(property_kind) = property_kind {
                    properties.insert(name.clone(), property_kind);
                }
                if let Some(signature) = signature {
                    signatures.entry(name.clone()).or_default().push(signature);
                }
            }
        }
        if !members.is_empty() {
            self.receiver_members.insert(symbol, members);
        }
        if !properties.is_empty() {
            self.receiver_properties.insert(symbol, properties);
        }
        if !signatures.is_empty() {
            self.receiver_callable_signatures.insert(symbol, signatures);
        }
    }

    fn collect_receiver_binding(&mut self, node: &GreenNode, scope: ScopeId) {
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return;
        };
        let shape = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
            .and_then(|annotation| {
                direct_child_nodes(annotation).next().map(|type_node| {
                    let mut visiting = BTreeSet::new();
                    self.receiver_binding_shape_from_type_node(type_node, scope, &mut visiting)
                })
            })
            .or_else(|| {
                declaration_initializer(node).map(|initializer| {
                    self.receiver_binding_shape_from_expression(initializer, scope)
                })
            })
            .unwrap_or_else(ExactReceiverBindingShape::unknown);
        if !shape.is_unknown() {
            self.record_receiver_binding_shape(target, &shape);
        }
    }

    fn record_receiver_binding_shape(
        &mut self,
        target: &GreenNode,
        shape: &ExactReceiverBindingShape,
    ) {
        match target.kind() {
            SyntaxNodeKind::BindingIdentifier => {
                let Some(symbol) = self.binding_symbol(target) else {
                    return;
                };
                self.receiver_binding_shapes.insert(symbol, shape.clone());
                if let Some(receiver_type) = shape.exact_symbol {
                    self.receiver_bindings.insert(symbol, receiver_type);
                }
            }
            SyntaxNodeKind::BindingPattern => {
                if let Some(child) = binding_target_child(target) {
                    self.record_receiver_binding_shape(child, shape);
                }
            }
            SyntaxNodeKind::BindingElement => {
                if let Some(child) = binding_target_child(target) {
                    self.record_receiver_binding_shape(child, shape);
                }
            }
            SyntaxNodeKind::ArrayBindingPattern => {
                let mut index = 0usize;
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::BindingElement => {
                            self.record_receiver_binding_shape(child, &shape.element(index));
                            index += 1;
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(rest_target) = binding_target_child(child) {
                                self.record_receiver_binding_shape(
                                    rest_target,
                                    &shape.element(index),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::ObjectBindingPattern => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::BindingProperty => {
                            let Some(name) = binding_property_name(self.source, child) else {
                                continue;
                            };
                            let property_shape = shape.property(&name);
                            if let Some(binding_element) = direct_child_nodes(child)
                                .find(|member| member.kind() == SyntaxNodeKind::BindingElement)
                            {
                                self.record_receiver_binding_shape(
                                    binding_element,
                                    &property_shape,
                                );
                            } else {
                                self.record_receiver_binding_shape(child, &property_shape);
                            }
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(rest_target) = binding_target_child(child) {
                                self.record_receiver_binding_shape(
                                    rest_target,
                                    &ExactReceiverBindingShape::unknown(),
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::BindingProperty => {
                let Some(symbol) = self.binding_symbol(target) else {
                    return;
                };
                self.receiver_binding_shapes.insert(symbol, shape.clone());
                if let Some(receiver_type) = shape.exact_symbol {
                    self.receiver_bindings.insert(symbol, receiver_type);
                }
            }
            _ => {}
        }
    }

    fn collect_call_target_binding(&mut self, node: &GreenNode, scope: ScopeId) {
        if node.kind() != SyntaxNodeKind::VariableDeclaration {
            return;
        }
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return;
        };
        if target.kind() != SyntaxNodeKind::BindingIdentifier {
            return;
        }
        let Some(symbol) = self.binding_symbol(target) else {
            return;
        };
        if !self.symbol_is_const_binding(symbol) {
            return;
        }
        let Some(initializer) = declaration_initializer(node) else {
            return;
        };
        let Some(target_symbol) = self
            .exact_local_call_target_symbol(initializer, scope)
            .or_else(|| self.static_namespace_callable_member_symbol(initializer, scope))
        else {
            return;
        };
        self.call_target_aliases.insert(symbol, target_symbol);
    }

    fn resolve_type_name_symbol(&self, node: &GreenNode, scope: ScopeId) -> Option<SymbolId> {
        match node.kind() {
            SyntaxNodeKind::BindingIdentifier | SyntaxNodeKind::IdentifierExpression => {
                let name = identifier_text(self.source, node)?;
                let symbol = self.resolve_entity_name_symbol(&name, scope)?;
                self.bound
                    .symbol(symbol)
                    .spaces
                    .contains(SymbolSpaces::TYPE)
                    .then_some(symbol)
            }
            SyntaxNodeKind::QualifiedName => {
                if let Some(text) = self.source.text_for_span(node.span())
                    && let Some(symbol) = self.resolve_type_name_symbol_text(&text, scope)
                {
                    return Some(symbol);
                }
                let segments = direct_child_nodes(node)
                    .filter_map(|segment| self.source.text_for_span(segment.span()))
                    .map(|text| text.trim().to_string())
                    .collect::<Vec<_>>();
                if segments.is_empty() {
                    return None;
                }
                if let Some(symbol) = self
                    .bound
                    .resolve_symbol(scope, &segments.join("."))
                    .filter(|symbol| {
                        self.bound
                            .symbol(*symbol)
                            .spaces
                            .contains(SymbolSpaces::TYPE)
                    })
                {
                    return Some(symbol);
                }
                let mut visiting = BTreeSet::new();
                let mut iter = segments.iter();
                let first_name = iter.next()?;
                let mut symbol = self.bound.resolve_symbol(scope, first_name)?;
                symbol = self
                    .resolve_import_equals_target_symbol_with_visiting(symbol, &mut visiting)
                    .unwrap_or(symbol);
                for segment in iter {
                    let namespace_scope = self.bound.symbol(symbol).namespace_scope?;
                    symbol = self
                        .bound
                        .lookup_symbol(namespace_scope, segment)
                        .or_else(|| next_namespace_symbol(self.bound, namespace_scope, segment))?;
                    symbol = self
                        .resolve_import_equals_target_symbol_with_visiting(symbol, &mut visiting)
                        .unwrap_or(symbol);
                }
                self.bound
                    .symbol(symbol)
                    .spaces
                    .contains(SymbolSpaces::TYPE)
                    .then_some(symbol)
            }
            _ => None,
        }
    }

    fn extract_predicate_signature(&self, node: &GreenNode) -> Option<PredicateSignature> {
        let return_type = declared_type_node(node).or_else(|| callable_return_type_node(node))?;
        let text = self.source.text_for_span(return_type.span())?;
        let text = text.trim();
        let text = text.strip_prefix(':').unwrap_or(text).trim();
        let (kind, text) = if let Some(rest) = text.strip_prefix("asserts ") {
            (PredicateFunctionKind::Assertion, rest.trim())
        } else {
            (PredicateFunctionKind::Boolean, text)
        };
        let (parameter_name, refinement) = if let Some((parameter, ty)) = text.split_once(" is ") {
            (
                parameter.trim(),
                PredicateRefinement::Type(parse_union_type_text(ty.trim())?),
            )
        } else if kind == PredicateFunctionKind::Assertion {
            (text, PredicateRefinement::Truthy)
        } else {
            return None;
        };
        if parameter_name == "this" {
            return None;
        }
        let parameter_index = self.function_parameter_index(node, parameter_name)?;
        Some(PredicateSignature {
            parameter_index,
            kind,
            refinement,
        })
    }

    fn function_parameter_index(&self, node: &GreenNode, parameter_name: &str) -> Option<usize> {
        let parameters =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ParameterList)?;
        direct_child_nodes(parameters)
            .filter(|child| child.kind() == SyntaxNodeKind::Parameter)
            .enumerate()
            .find_map(|(index, parameter)| {
                let target = direct_child_nodes(parameter).find(is_binding_target_kind)?;
                (target.kind() == SyntaxNodeKind::BindingIdentifier
                    && identifier_text(self.source, target).as_deref() == Some(parameter_name))
                .then_some(index)
            })
    }

    fn set_pattern_binding_types_from_shape(
        &mut self,
        node: &GreenNode,
        shape: PatternBindingShape,
        scope: ScopeId,
    ) {
        match node.kind() {
            SyntaxNodeKind::BindingIdentifier | SyntaxNodeKind::IdentifierExpression => {
                self.set_declared_type_for_binding(node, shape.ty())
            }
            SyntaxNodeKind::BindingElement => {
                if let Some(target) = binding_target_child(node) {
                    let shape = binding_element_default(node)
                        .map(|default| {
                            shape.clone().with_default(self.infer_expression_type(
                                default,
                                scope,
                                &Environment::new(),
                            ))
                        })
                        .unwrap_or(shape);
                    self.set_pattern_binding_types_from_shape(target, shape, scope);
                }
            }
            SyntaxNodeKind::ArrayBindingPattern => {
                let mut index = 0usize;
                for child in direct_child_nodes(node) {
                    match child.kind() {
                        SyntaxNodeKind::BindingElement => {
                            self.set_pattern_binding_types_from_shape(
                                child,
                                shape.element(index),
                                scope,
                            );
                            index += 1;
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(target) = binding_target_child(child) {
                                self.set_pattern_binding_types_from_shape(
                                    target,
                                    shape.rest_binding(index),
                                    scope,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::ObjectBindingPattern => {
                for child in direct_child_nodes(node) {
                    match child.kind() {
                        SyntaxNodeKind::BindingProperty => {
                            let property_shape = binding_property_name(self.source, child)
                                .map(|name| shape.property(&name))
                                .unwrap_or_else(PatternBindingShape::unknown);
                            if let Some(binding_element) = direct_child_nodes(child)
                                .find(|member| member.kind() == SyntaxNodeKind::BindingElement)
                            {
                                self.set_pattern_binding_types_from_shape(
                                    binding_element,
                                    property_shape,
                                    scope,
                                );
                            } else {
                                let property_shape = binding_property_default(child)
                                    .map(|default| {
                                        property_shape.clone().with_default(
                                            self.infer_expression_type(
                                                default,
                                                scope,
                                                &Environment::new(),
                                            ),
                                        )
                                    })
                                    .unwrap_or(property_shape);
                                self.set_declared_type_for_binding(child, property_shape.ty());
                            }
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(target) = binding_target_child(child) {
                                self.set_pattern_binding_types_from_shape(
                                    target,
                                    PatternBindingShape::from_type(CheckedType::Known(
                                        TrackedTypeSet::OBJECT,
                                    )),
                                    scope,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn set_declared_type_for_binding(&mut self, node: &GreenNode, ty: CheckedType) {
        let span = match first_direct_significant_token(node) {
            Some(token) if !token.missing => token.span,
            _ => return,
        };
        if let Some(symbol) = self
            .declaration_symbols
            .get(&(span.start().raw(), span.end().raw()))
            .copied()
        {
            let slot = &mut self.checked.symbol_types[symbol.raw()];
            *slot = match (*slot, ty) {
                (CheckedType::Unknown, next) => next,
                (current, CheckedType::Unknown) => current,
                (current, next) => current.join(next),
            };
        }
    }

    fn import_equals_entry(&self, symbol: SymbolId) -> Option<&super::binder::ImportEntry> {
        self.bound.imports.iter().find(|entry| {
            entry.local_symbol == symbol && matches!(entry.kind, ImportEntryKind::Equals)
        })
    }

    fn resolve_import_equals_target_symbol(&self, symbol: SymbolId) -> Option<SymbolId> {
        let mut visiting = BTreeSet::new();
        self.resolve_import_equals_target_symbol_with_visiting(symbol, &mut visiting)
    }

    fn resolve_import_equals_target_symbol_with_visiting(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Option<SymbolId> {
        if !visiting.insert(symbol) {
            return None;
        }
        let entry = self.import_equals_entry(symbol)?;
        let target = if entry.target.as_deref() == Some("require") {
            self.resolve_external_module_symbol(entry.module_specifier.as_deref()?)
        } else {
            self.resolve_entity_name_symbol_with_visiting(
                entry.target.as_deref()?,
                entry.scope,
                visiting,
            )
        }?;
        visiting.remove(&symbol);
        if target == symbol {
            Some(target)
        } else {
            self.resolve_import_equals_target_symbol_with_visiting(target, visiting)
                .or(Some(target))
        }
    }

    fn resolve_external_module_symbol(&self, module_specifier: &str) -> Option<SymbolId> {
        self.bound
            .resolve_symbol(self.bound.root_scope, module_specifier)
            .or_else(|| {
                self.bound
                    .symbols
                    .iter()
                    .enumerate()
                    .find(|(_, symbol)| symbol.name == module_specifier)
                    .map(|(index, _)| SymbolId::new(index))
            })
            .or_else(|| {
                let quoted = format!("\"{module_specifier}\"");
                self.bound
                    .symbols
                    .iter()
                    .enumerate()
                    .find(|(_, symbol)| symbol.name == quoted)
                    .map(|(index, _)| SymbolId::new(index))
            })
    }

    fn resolve_entity_name_symbol(&self, text: &str, scope: ScopeId) -> Option<SymbolId> {
        let mut visiting = BTreeSet::new();
        self.resolve_entity_name_symbol_with_visiting(text, scope, &mut visiting)
    }

    fn resolve_entity_name_symbol_with_visiting(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Option<SymbolId> {
        let mut segments = text
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty());
        let first = segments.next()?;
        let mut symbol = self.bound.resolve_symbol(scope, first)?;
        symbol = self
            .resolve_import_equals_target_symbol_with_visiting(symbol, visiting)
            .unwrap_or(symbol);
        for segment in segments {
            symbol = self
                .namespace_exported_value_symbol_candidates(symbol, segment)
                .into_iter()
                .next()?;
            symbol = self
                .resolve_import_equals_target_symbol_with_visiting(symbol, visiting)
                .unwrap_or(symbol);
        }
        Some(symbol)
    }

    fn namespace_exported_value_symbol_candidates(
        &self,
        symbol: SymbolId,
        exported_name: &str,
    ) -> Vec<SymbolId> {
        let Some(namespace_scope) = self.bound.symbol(symbol).namespace_scope else {
            let qualified = format!("{}.{}", self.bound.symbol(symbol).name, exported_name);
            return self
                .bound
                .resolve_symbol(self.bound.root_scope, &qualified)
                .into_iter()
                .collect();
        };
        let mut candidates = BTreeSet::new();
        for export in &self.bound.exports {
            if export.scope != namespace_scope
                || export.type_only
                || export.exported_name != exported_name
            {
                continue;
            }
            if !matches!(
                export.kind,
                ExportEntryKind::Local | ExportEntryKind::Default
            ) {
                continue;
            }
            if let Some(local_symbol) = export.local_symbol {
                candidates.insert(local_symbol);
            }
        }
        candidates.into_iter().collect()
    }

    fn namespace_exported_type_symbol_candidates(
        &self,
        symbol: SymbolId,
        exported_name: &str,
    ) -> Vec<SymbolId> {
        let Some(namespace_scope) = self.bound.symbol(symbol).namespace_scope else {
            let qualified = format!("{}.{}", self.bound.symbol(symbol).name, exported_name);
            return self
                .bound
                .resolve_symbol(self.bound.root_scope, &qualified)
                .filter(|candidate| {
                    self.bound
                        .symbol(*candidate)
                        .spaces
                        .contains(SymbolSpaces::TYPE)
                })
                .into_iter()
                .collect();
        };
        let mut candidates = BTreeSet::new();
        for export in &self.bound.exports {
            if export.scope != namespace_scope || export.exported_name != exported_name {
                continue;
            }
            if !matches!(
                export.kind,
                ExportEntryKind::Local | ExportEntryKind::Default
            ) {
                continue;
            }
            let Some(local_symbol) = export.local_symbol else {
                continue;
            };
            if self
                .bound
                .symbol(local_symbol)
                .spaces
                .contains(SymbolSpaces::TYPE)
            {
                candidates.insert(local_symbol);
            }
        }
        candidates.into_iter().collect()
    }

    fn static_namespace_value_symbol(&self, node: &GreenNode, scope: ScopeId) -> Option<SymbolId> {
        let node = transparent_expression_root(node);
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let symbol = self.identifier_symbol(node, scope)?;
                let symbol = self
                    .resolve_import_equals_target_symbol(symbol)
                    .unwrap_or(symbol);
                (self.bound.symbol(symbol).namespace_scope.is_some()
                    || self
                        .bound
                        .symbol(symbol)
                        .spaces
                        .contains(SymbolSpaces::NAMESPACE))
                .then_some(symbol)
            }
            SyntaxNodeKind::MemberExpression => {
                let (receiver, member_name) = member_expression_parts(self.source, node)?;
                let receiver_symbol = self.static_namespace_value_symbol(receiver, scope)?;
                let mut candidates =
                    self.namespace_exported_value_symbol_candidates(receiver_symbol, &member_name);
                if candidates.len() == 1 {
                    candidates.pop().map(|symbol| {
                        self.resolve_import_equals_target_symbol(symbol)
                            .unwrap_or(symbol)
                    })
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn static_namespace_callable_member_symbol(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<SymbolId> {
        self.static_namespace_member_candidate_symbols(node, scope)
            .into_iter()
            .find(|symbol| self.symbol_has_exact_local_call_target(*symbol))
    }

    fn static_namespace_member_candidate_symbols(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<SymbolId> {
        let node = transparent_expression_root(node);
        let Some((receiver, member_name)) = member_expression_parts(self.source, node) else {
            return Vec::new();
        };
        let Some(receiver_symbol) = self.static_namespace_value_symbol(receiver, scope) else {
            return Vec::new();
        };
        self.namespace_exported_value_symbol_candidates(receiver_symbol, &member_name)
    }

    fn static_namespace_member_call_candidates(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<Vec<CallSignatureCandidate>> {
        let mut candidates = Vec::new();
        for symbol in self.static_namespace_member_candidate_symbols(node, scope) {
            let Some(records) = self.callable_signatures.get(&symbol) else {
                continue;
            };
            candidates.extend(
                records
                    .iter()
                    .cloned()
                    .map(|record| CallSignatureCandidate::new(record, None)),
            );
        }
        (!candidates.is_empty()).then_some(candidates)
    }

    fn namespace_value_symbol_type(&self, symbol: SymbolId) -> CheckedType {
        match self.checked.declared_type(symbol) {
            CheckedType::Unknown => CheckedType::Known(TrackedTypeSet::OBJECT),
            other => other,
        }
    }

    fn namespace_export_binding_shape_for_symbol(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> PatternBindingShape {
        if self.bound.symbol(symbol).namespace_scope.is_some() {
            return self.namespace_value_binding_shape_for_symbol(symbol, visiting);
        }
        self.binding_shapes
            .get(&symbol)
            .cloned()
            .unwrap_or_else(|| PatternBindingShape::from_type(self.checked.declared_type(symbol)))
    }

    fn namespace_export_receiver_shape_for_symbol(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> ExactReceiverBindingShape {
        if self.bound.symbol(symbol).namespace_scope.is_some() {
            return self.namespace_value_receiver_shape_for_symbol(symbol, visiting);
        }
        self.resolve_symbol_receiver_binding_shape(symbol, visiting)
    }

    fn namespace_value_binding_shape_for_symbol(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> PatternBindingShape {
        if !visiting.insert(symbol) {
            return PatternBindingShape::from_type(self.namespace_value_symbol_type(symbol));
        }
        let mut properties = BTreeMap::new();
        let Some(namespace_scope) = self.bound.symbol(symbol).namespace_scope else {
            visiting.remove(&symbol);
            return PatternBindingShape::from_type(self.namespace_value_symbol_type(symbol));
        };
        let mut exported_names = BTreeSet::new();
        for export in &self.bound.exports {
            if export.scope == namespace_scope && !export.type_only {
                exported_names.insert(export.exported_name.clone());
            }
        }
        for exported_name in exported_names {
            let mut merged = None;
            for member_symbol in
                self.namespace_exported_value_symbol_candidates(symbol, &exported_name)
            {
                let shape = self.namespace_export_binding_shape_for_symbol(member_symbol, visiting);
                merged = Some(match merged {
                    Some(current) => merge_pattern_binding_shapes(current, shape),
                    None => shape,
                });
            }
            if let Some(shape) = merged {
                properties.insert(exported_name, shape);
            }
        }
        visiting.remove(&symbol);
        PatternBindingShape::object(properties).with_type(self.namespace_value_symbol_type(symbol))
    }

    fn namespace_value_receiver_shape_for_symbol(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> ExactReceiverBindingShape {
        if !visiting.insert(symbol) {
            return ExactReceiverBindingShape::exact(symbol);
        }
        let mut properties = BTreeMap::new();
        let Some(namespace_scope) = self.bound.symbol(symbol).namespace_scope else {
            visiting.remove(&symbol);
            return ExactReceiverBindingShape::exact(symbol);
        };
        let mut exported_names = BTreeSet::new();
        for export in &self.bound.exports {
            if export.scope == namespace_scope && !export.type_only {
                exported_names.insert(export.exported_name.clone());
            }
        }
        for exported_name in exported_names {
            let mut merged = ExactReceiverBindingShape::unknown();
            let mut saw_shape = false;
            for member_symbol in
                self.namespace_exported_value_symbol_candidates(symbol, &exported_name)
            {
                let shape =
                    self.namespace_export_receiver_shape_for_symbol(member_symbol, visiting);
                if shape.is_unknown() {
                    continue;
                }
                merged = if saw_shape {
                    merge_exact_receiver_binding_shapes(merged, shape)
                } else {
                    saw_shape = true;
                    shape
                };
            }
            if saw_shape {
                properties.insert(exported_name, merged);
            }
        }
        visiting.remove(&symbol);
        ExactReceiverBindingShape::object(Some(symbol), properties)
    }

    fn record_binding_shape(&mut self, node: &GreenNode, shape: PatternBindingShape) {
        if matches!(
            shape.ty(),
            CheckedType::Unknown | CheckedType::UnknownNonNull | CheckedType::Any
        ) {
            return;
        }
        let span = match first_direct_significant_token(node) {
            Some(token) if !token.missing => token.span,
            _ => return,
        };
        let Some(symbol) = self
            .declaration_symbols
            .get(&(span.start().raw(), span.end().raw()))
            .copied()
        else {
            return;
        };
        self.binding_shapes
            .entry(symbol)
            .and_modify(|current| {
                *current = merge_pattern_binding_shapes(current.clone(), shape.clone());
            })
            .or_insert(shape);
    }

    fn binding_shape_from_annotation(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> PatternBindingShape {
        let Some(type_node) = declared_type_node(node) else {
            return PatternBindingShape::from_type(CheckedType::Unknown);
        };
        let mut visiting = BTreeSet::new();
        self.binding_shape_from_type_node_with_bindings(type_node, scope, &mut visiting, &[])
    }

    fn receiver_binding_shape_from_annotation(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> ExactReceiverBindingShape {
        let Some(type_node) = declared_type_node(node) else {
            return ExactReceiverBindingShape::unknown();
        };
        let mut visiting = BTreeSet::new();
        self.receiver_binding_shape_from_type_node_with_bindings(
            type_node,
            scope,
            &mut visiting,
            &[],
        )
    }

    fn binding_shape_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        match node.kind() {
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.binding_shape_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or_else(PatternBindingShape::unknown),
            SyntaxNodeKind::TypeReference => self
                .instantiated_type_argument_for_reference(node, type_arguments)
                .map(|argument| argument.shape.clone())
                .or_else(|| {
                    let symbol =
                        self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
                    if type_arguments.is_empty()
                        && type_reference_argument_texts(self.source, node).is_empty()
                        && self.symbol_type_parameters(symbol).is_empty()
                    {
                        Some(self.resolve_symbol_binding_shape(symbol, visiting))
                    } else {
                        self.resolve_symbol_binding_shape_reference_with_bindings(
                            node,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    }
                })
                .unwrap_or_else(|| PatternBindingShape::from_type(self.parse_type_reference(node))),
            SyntaxNodeKind::UnionType | SyntaxNodeKind::IntersectionType => {
                let mut members = direct_child_nodes(node).map(|child| {
                    self.binding_shape_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                });
                let Some(first) = members.next() else {
                    return PatternBindingShape::unknown();
                };
                members.fold(first, merge_pattern_binding_shapes)
            }
            SyntaxNodeKind::TupleType => self.binding_shape_from_tuple_type_with_bindings(
                node,
                scope,
                visiting,
                type_arguments,
            ),
            SyntaxNodeKind::ArrayType => {
                let element_shape = direct_child_nodes(node)
                    .next()
                    .map(|child| {
                        self.binding_shape_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(PatternBindingShape::unknown);
                PatternBindingShape::array_with_runtime_length(
                    Vec::new(),
                    Some(element_shape),
                    Some(IndexedLengthMetadataKind::ArrayObjectLength),
                )
            }
            SyntaxNodeKind::IndexedAccessType => self
                .indexed_access_pattern_shape_from_type_node_with_bindings(
                    node,
                    scope,
                    visiting,
                    type_arguments,
                ),
            SyntaxNodeKind::ConditionalType | SyntaxNodeKind::MappedType => self
                .source
                .text_for_span(node.span())
                .map(|text| {
                    self.binding_shape_from_type_text_with_bindings(
                        text,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or_else(PatternBindingShape::unknown),
            SyntaxNodeKind::TypeLiteral => self.binding_shape_from_type_members_with_bindings(
                node,
                scope,
                visiting,
                type_arguments,
            ),
            SyntaxNodeKind::LiteralType => PatternBindingShape::from_type(literal_type(node)),
            SyntaxNodeKind::FunctionType | SyntaxNodeKind::ConstructorType => {
                PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::FUNCTION))
            }
            SyntaxNodeKind::TypeOperator => {
                PatternBindingShape::from_type(self.parse_type_node_with_symbols_and_bindings(
                    node,
                    scope,
                    visiting,
                    type_arguments,
                ))
            }
            _ => PatternBindingShape::from_type(self.parse_type_node_with_symbols_and_bindings(
                node,
                scope,
                visiting,
                type_arguments,
            )),
        }
    }

    fn binding_shape_from_tuple_type_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let mut elements = Vec::new();
        let mut rest_element = None;
        for element in direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::TupleTypeElement)
        {
            let mut element_shape = direct_child_nodes(element)
                .find(|child| is_type_syntax_kind(child.kind()))
                .map(|child| {
                    self.binding_shape_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or_else(PatternBindingShape::unknown);
            if direct_significant_tokens(element).any(|token| token.kind == TokenKind::Question) {
                element_shape = element_shape.with_optional();
            }
            if direct_significant_tokens(element).any(|token| token.kind == TokenKind::DotDotDot) {
                rest_element = Some(element_shape);
            } else {
                elements.push(element_shape);
            }
        }
        let length_metadata = rest_element
            .as_ref()
            .map(|_| IndexedLengthMetadataKind::ArrayObjectLength);
        PatternBindingShape::array_with_runtime_length(elements, rest_element, length_metadata)
    }

    fn binding_shape_from_type_members_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for member in direct_child_nodes(node) {
            let mut shape = match member.kind() {
                SyntaxNodeKind::PropertySignature => member
                    .children()
                    .iter()
                    .filter_map(|element| match element {
                        GreenElement::Node(child)
                            if child.kind() == SyntaxNodeKind::TypeAnnotation =>
                        {
                            direct_child_nodes(child.as_ref()).next()
                        }
                        _ => None,
                    })
                    .next()
                    .map(|child| {
                        self.binding_shape_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(PatternBindingShape::unknown),
                SyntaxNodeKind::MethodSignature => {
                    PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::FUNCTION))
                }
                SyntaxNodeKind::IndexSignature => {
                    let Some(text) = self.source.text_for_span(member.span()) else {
                        continue;
                    };
                    let Some((kind, value_text)) = parse_type_literal_index_signature_text(text)
                    else {
                        continue;
                    };
                    let shape = self.binding_shape_from_type_text_with_bindings(
                        value_text,
                        scope,
                        visiting,
                        type_arguments,
                    );
                    match kind {
                        TypeLiteralIndexKind::String => {
                            string_index = merge_indexed_pattern_shape(string_index, shape);
                        }
                        TypeLiteralIndexKind::Number => {
                            numeric_index = merge_indexed_pattern_shape(numeric_index, shape);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            let Some(name) = binding_property_name(self.source, member) else {
                continue;
            };
            if direct_significant_tokens(member).any(|token| token.kind == TokenKind::Question) {
                shape = shape.with_optional();
            }
            let merged = properties
                .remove(&name)
                .map(|current| merge_pattern_binding_shapes(current, shape.clone()))
                .unwrap_or(shape);
            properties.insert(name, merged);
        }
        PatternBindingShape::object_with_indexes(properties, string_index, numeric_index)
    }

    fn binding_shape_from_class_members_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        else {
            return PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::OBJECT));
        };
        let mut properties = BTreeMap::new();
        for member in direct_child_nodes(body) {
            if is_static_member(member) {
                continue;
            }
            let Some(name) = simple_member_name(self.source, member) else {
                continue;
            };
            let shape = match member.kind() {
                SyntaxNodeKind::MethodDeclaration => {
                    PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::FUNCTION))
                }
                SyntaxNodeKind::PropertyDeclaration => declared_type_node(member)
                    .map(|type_node| {
                        self.binding_shape_from_type_node_with_bindings(
                            type_node,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(PatternBindingShape::unknown),
                SyntaxNodeKind::AccessorDeclaration => declared_type_node(member)
                    .map(|type_node| {
                        self.binding_shape_from_type_node_with_bindings(
                            type_node,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(PatternBindingShape::unknown),
                _ => continue,
            };
            let merged = properties
                .remove(&name)
                .map(|current| merge_pattern_binding_shapes(current, shape.clone()))
                .unwrap_or(shape);
            properties.insert(name, merged);
        }
        PatternBindingShape::object(properties)
    }

    fn receiver_binding_shape_from_type_node(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> ExactReceiverBindingShape {
        self.receiver_binding_shape_from_type_node_with_bindings(node, scope, visiting, &[])
    }

    fn receiver_binding_shape_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        match node.kind() {
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.receiver_binding_shape_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or_else(ExactReceiverBindingShape::unknown),
            SyntaxNodeKind::TypeReference => self
                .instantiated_type_argument_for_reference(node, type_arguments)
                .map(|argument| argument.receiver_shape.clone())
                .or_else(|| {
                    let symbol =
                        self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
                    if type_arguments.is_empty()
                        && type_reference_argument_texts(self.source, node).is_empty()
                        && self.symbol_type_parameters(symbol).is_empty()
                    {
                        Some(self.resolve_symbol_receiver_binding_shape(symbol, visiting))
                    } else {
                        self.resolve_symbol_receiver_binding_shape_reference_with_bindings(
                            node,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    }
                })
                .unwrap_or_else(ExactReceiverBindingShape::unknown),
            SyntaxNodeKind::UnionType | SyntaxNodeKind::IntersectionType => {
                let mut members = direct_child_nodes(node)
                    .map(|child| {
                        self.receiver_binding_shape_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .filter(|shape| !shape.is_unknown());
                let Some(first) = members.next() else {
                    return ExactReceiverBindingShape::unknown();
                };
                members.fold(first, merge_exact_receiver_binding_shapes)
            }
            SyntaxNodeKind::TupleType => {
                let mut elements = Vec::new();
                let mut rest_element = None;
                for element in direct_child_nodes(node)
                    .filter(|child| child.kind() == SyntaxNodeKind::TupleTypeElement)
                {
                    let element_shape = direct_child_nodes(element)
                        .find(|child| is_type_syntax_kind(child.kind()))
                        .map(|child| {
                            self.receiver_binding_shape_from_type_node_with_bindings(
                                child,
                                scope,
                                visiting,
                                type_arguments,
                            )
                        })
                        .unwrap_or_else(ExactReceiverBindingShape::unknown);
                    if direct_significant_tokens(element)
                        .any(|token| token.kind == TokenKind::DotDotDot)
                    {
                        rest_element = Some(element_shape);
                    } else {
                        elements.push(element_shape);
                    }
                }
                ExactReceiverBindingShape::array(None, elements, rest_element)
            }
            SyntaxNodeKind::ArrayType => {
                let element_shape = direct_child_nodes(node)
                    .next()
                    .map(|child| {
                        self.receiver_binding_shape_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(ExactReceiverBindingShape::unknown);
                ExactReceiverBindingShape::array(None, Vec::new(), Some(element_shape))
            }
            SyntaxNodeKind::IndexedAccessType => self
                .indexed_access_receiver_shape_from_type_node_with_bindings(
                    node,
                    scope,
                    visiting,
                    type_arguments,
                ),
            SyntaxNodeKind::ConditionalType | SyntaxNodeKind::MappedType => self
                .source
                .text_for_span(node.span())
                .map(|text| {
                    self.receiver_binding_shape_from_type_text_with_bindings(
                        text,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or_else(ExactReceiverBindingShape::unknown),
            SyntaxNodeKind::TypeLiteral => self
                .receiver_binding_shape_from_type_members_with_bindings(
                    node,
                    scope,
                    visiting,
                    type_arguments,
                ),
            _ => ExactReceiverBindingShape::unknown(),
        }
    }

    fn receiver_binding_shape_from_type_members_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for member in direct_child_nodes(node) {
            let shape = match member.kind() {
                SyntaxNodeKind::PropertySignature => member
                    .children()
                    .iter()
                    .filter_map(|element| match element {
                        GreenElement::Node(child)
                            if child.kind() == SyntaxNodeKind::TypeAnnotation =>
                        {
                            direct_child_nodes(child.as_ref()).next()
                        }
                        _ => None,
                    })
                    .next()
                    .map(|child| {
                        self.receiver_binding_shape_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    })
                    .unwrap_or_else(ExactReceiverBindingShape::unknown),
                SyntaxNodeKind::IndexSignature => {
                    let Some(text) = self.source.text_for_span(member.span()) else {
                        continue;
                    };
                    let Some((kind, value_text)) = parse_type_literal_index_signature_text(text)
                    else {
                        continue;
                    };
                    let shape = self.receiver_binding_shape_from_type_text_with_bindings(
                        value_text,
                        scope,
                        visiting,
                        type_arguments,
                    );
                    match kind {
                        TypeLiteralIndexKind::String => {
                            string_index = merge_indexed_receiver_shape(string_index, shape);
                        }
                        TypeLiteralIndexKind::Number => {
                            numeric_index = merge_indexed_receiver_shape(numeric_index, shape);
                        }
                    }
                    continue;
                }
                _ => continue,
            };
            let Some(name) = binding_property_name(self.source, member) else {
                continue;
            };
            let merged = properties
                .remove(&name)
                .map(|current| merge_exact_receiver_binding_shapes(current, shape.clone()))
                .unwrap_or(shape);
            properties.insert(name, merged);
        }
        ExactReceiverBindingShape::object_with_indexes(
            None,
            properties,
            string_index,
            numeric_index,
        )
    }

    fn receiver_binding_shape_from_class_members_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        else {
            return ExactReceiverBindingShape::exact(symbol).with_type_arguments(
                type_arguments
                    .iter()
                    .map(ReceiverTypeArgumentBinding::from_instantiated)
                    .collect(),
            );
        };
        let mut properties = BTreeMap::new();
        for member in direct_child_nodes(body) {
            if is_static_member(member) {
                continue;
            }
            let Some(name) = simple_member_name(self.source, member) else {
                continue;
            };
            let shape = match member.kind() {
                SyntaxNodeKind::PropertyDeclaration | SyntaxNodeKind::AccessorDeclaration => {
                    declared_type_node(member)
                        .map(|type_node| {
                            self.receiver_binding_shape_from_type_node_with_bindings(
                                type_node,
                                scope,
                                visiting,
                                type_arguments,
                            )
                        })
                        .unwrap_or_else(ExactReceiverBindingShape::unknown)
                }
                _ => continue,
            };
            let merged = properties
                .remove(&name)
                .map(|current| merge_exact_receiver_binding_shapes(current, shape.clone()))
                .unwrap_or(shape);
            properties.insert(name, merged);
        }
        ExactReceiverBindingShape::object(Some(symbol), properties).with_type_arguments(
            type_arguments
                .iter()
                .map(ReceiverTypeArgumentBinding::from_instantiated)
                .collect(),
        )
    }

    fn resolve_symbol_receiver_binding_shape(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> ExactReceiverBindingShape {
        self.resolve_symbol_receiver_binding_shape_with_bindings(symbol, visiting, &[])
    }

    fn resolve_symbol_receiver_binding_shape_reference_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<ExactReceiverBindingShape> {
        let symbol = self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let instantiated = self.instantiated_type_arguments_from_reference(
            node,
            scope,
            &symbol_type_parameters,
            visiting,
            type_arguments,
        );
        Some(self.resolve_symbol_receiver_binding_shape_with_bindings(
            symbol,
            visiting,
            &instantiated,
        ))
    }

    fn resolve_symbol_receiver_binding_shape_with_bindings(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        if !visiting.insert(symbol) {
            return ExactReceiverBindingShape::unknown();
        }

        let mut resolved = None;
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let Some(shape) = self.declaration_receiver_binding_shape(
                symbol,
                declaration,
                visiting,
                type_arguments,
            ) else {
                continue;
            };
            resolved = Some(match resolved {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape),
                None => shape,
            });
        }

        visiting.remove(&symbol);
        let portable =
            self.portable_receiver_binding_shape_from_texts(symbol, visiting, type_arguments);
        resolved
            .or(portable)
            .or_else(|| self.receiver_binding_shapes.get(&symbol).cloned())
            .unwrap_or_else(|| {
                ExactReceiverBindingShape::exact(symbol).with_type_arguments(
                    type_arguments
                        .iter()
                        .map(ReceiverTypeArgumentBinding::from_instantiated)
                        .collect(),
                )
            })
    }

    fn portable_receiver_binding_shape_from_texts(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<ExactReceiverBindingShape> {
        let texts = self.portable_shape_texts.get(&symbol)?;
        let mut merged = None;
        for text in texts {
            let shape = self.receiver_binding_shape_from_type_text_with_bindings(
                text,
                self.bound.root_scope,
                visiting,
                type_arguments,
            );
            merged = Some(match merged {
                Some(current) => merge_exact_receiver_binding_shapes(current, shape),
                None => shape,
            });
        }
        merged
    }

    fn inherited_receiver_binding_shape_from_heritage(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
        keyword: TokenKind,
    ) -> ExactReceiverBindingShape {
        let mut inherited = ExactReceiverBindingShape::unknown();
        for heritage in self.heritage_type_nodes(node, keyword) {
            inherited = merge_exact_receiver_binding_shapes(
                inherited,
                self.receiver_binding_shape_from_type_node_with_bindings(
                    heritage,
                    scope,
                    visiting,
                    type_arguments,
                ),
            );
        }
        inherited
    }

    fn declaration_receiver_binding_shape(
        &self,
        symbol: SymbolId,
        declaration: &super::binder::Declaration,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<ExactReceiverBindingShape> {
        match declaration.kind {
            DeclarationKind::Interface => self
                .find_named_declaration_node(
                    SyntaxNodeKind::InterfaceDeclaration,
                    &declaration.name,
                )
                .map(|node| {
                    let direct = direct_child_nodes(node)
                        .find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
                        .map(|body| {
                            let mut shape = self
                                .receiver_binding_shape_from_type_members_with_bindings(
                                    body,
                                    declaration.scope,
                                    visiting,
                                    type_arguments,
                                );
                            shape.exact_symbol = Some(symbol);
                            shape.type_arguments = type_arguments
                                .iter()
                                .map(ReceiverTypeArgumentBinding::from_instantiated)
                                .collect();
                            shape
                        })
                        .unwrap_or_else(|| {
                            ExactReceiverBindingShape::exact(symbol).with_type_arguments(
                                type_arguments
                                    .iter()
                                    .map(ReceiverTypeArgumentBinding::from_instantiated)
                                    .collect(),
                            )
                        });
                    let inherited = self.inherited_receiver_binding_shape_from_heritage(
                        node,
                        declaration.scope,
                        visiting,
                        type_arguments,
                        TokenKind::ExtendsKeyword,
                    );
                    overlay_exact_receiver_binding_shape(inherited, direct)
                }),
            DeclarationKind::TypeAlias => self
                .find_named_declaration_node(
                    SyntaxNodeKind::TypeAliasDeclaration,
                    &declaration.name,
                )
                .and_then(type_alias_target_node)
                .map(|target| {
                    let mut shape = self.receiver_binding_shape_from_type_node_with_bindings(
                        target,
                        declaration.scope,
                        visiting,
                        type_arguments,
                    );
                    if shape.exact_symbol.is_none() && alias_target_supports_exact_receiver(target)
                    {
                        shape.exact_symbol = Some(symbol);
                    }
                    if shape.exact_symbol == Some(symbol) {
                        shape.type_arguments = type_arguments
                            .iter()
                            .map(ReceiverTypeArgumentBinding::from_instantiated)
                            .collect();
                    }
                    shape
                }),
            DeclarationKind::Class => self
                .find_named_declaration_node(SyntaxNodeKind::ClassDeclaration, &declaration.name)
                .or_else(|| {
                    self.find_named_declaration_node(
                        SyntaxNodeKind::ClassExpression,
                        &declaration.name,
                    )
                })
                .map(|node| {
                    let inherited = self.inherited_receiver_binding_shape_from_heritage(
                        node,
                        declaration.scope,
                        visiting,
                        type_arguments,
                        TokenKind::ExtendsKeyword,
                    );
                    let direct = self.receiver_binding_shape_from_class_members_with_bindings(
                        node,
                        declaration.scope,
                        symbol,
                        visiting,
                        type_arguments,
                    );
                    overlay_exact_receiver_binding_shape(inherited, direct)
                })
                .or_else(|| self.receiver_binding_shapes.get(&symbol).cloned())
                .or_else(|| {
                    Some(
                        ExactReceiverBindingShape::exact(symbol).with_type_arguments(
                            type_arguments
                                .iter()
                                .map(ReceiverTypeArgumentBinding::from_instantiated)
                                .collect(),
                        ),
                    )
                }),
            DeclarationKind::Namespace => {
                let mut namespace_visiting = visiting.clone();
                namespace_visiting.remove(&symbol);
                Some(
                    self.namespace_value_receiver_shape_for_symbol(symbol, &mut namespace_visiting),
                )
            }
            _ => None,
        }
    }

    fn receiver_binding_shape_from_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> ExactReceiverBindingShape {
        self.receiver_binding_shape_from_expression_in_env(node, scope, None)
    }

    fn receiver_binding_shape_from_expression_in_env(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: Option<&Environment>,
    ) -> ExactReceiverBindingShape {
        if let Some(child) = transparent_expression_child(node) {
            return self.receiver_binding_shape_from_expression_in_env(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let Some(symbol) = self.identifier_symbol(node, scope) else {
                    return ExactReceiverBindingShape::unknown();
                };
                if let Some(env) = env {
                    return self.current_receiver_binding_shape(symbol, env);
                }
                if let Some(shape) = self.receiver_binding_shapes.get(&symbol) {
                    return shape.clone();
                }
                if let Some(receiver_type) = self.receiver_bindings.get(&symbol).copied() {
                    let mut visiting = BTreeSet::new();
                    return self
                        .resolve_symbol_receiver_binding_shape(receiver_type, &mut visiting);
                }
                ExactReceiverBindingShape::unknown()
            }
            SyntaxNodeKind::MemberExpression => {
                let Some((receiver, property)) = member_expression_access(self.source, node) else {
                    return ExactReceiverBindingShape::unknown();
                };
                let receiver_shape =
                    self.receiver_binding_shape_from_expression_in_env(receiver, scope, env);
                if receiver_shape.rest_element.is_some()
                    && static_member_property_index(self.source, property).is_none()
                    && env.is_some_and(|env| {
                        self.member_property_is_numeric_index(property, scope, env)
                    })
                {
                    return receiver_shape.element(0);
                }
                member_receiver_binding_shape_from_access(self.source, &receiver_shape, property)
            }
            SyntaxNodeKind::NewExpression => {
                let Some((constructor, arguments)) = new_parts(node) else {
                    return ExactReceiverBindingShape::unknown();
                };
                let constructor = transparent_expression_root(constructor);
                let empty_env;
                let env = if let Some(env) = env {
                    env
                } else {
                    empty_env = Environment::new();
                    &empty_env
                };
                let Some(symbol) = self.constructor_target_symbol_in_env(constructor, scope, env)
                else {
                    return ExactReceiverBindingShape::unknown();
                };
                let mut visiting = BTreeSet::new();
                if let Some((_, instantiated)) = self.generic_class_bindings_for_new_expression(
                    constructor,
                    &arguments,
                    &new_type_argument_nodes(node),
                    &new_type_argument_texts(self.source, node),
                    scope,
                    env,
                ) {
                    self.resolve_symbol_receiver_binding_shape_with_bindings(
                        symbol,
                        &mut visiting,
                        &instantiated,
                    )
                } else {
                    self.resolve_symbol_receiver_binding_shape(symbol, &mut visiting)
                }
            }
            SyntaxNodeKind::CallExpression => {
                let Some((callee, arguments)) = call_parts(node) else {
                    return ExactReceiverBindingShape::unknown();
                };
                let explicit_type_arguments = call_type_argument_texts(self.source, node);
                let empty_env;
                let env = if let Some(env) = env {
                    env
                } else {
                    empty_env = Environment::new();
                    &empty_env
                };
                self.call_signature_for_callee(
                    callee,
                    &arguments,
                    &explicit_type_arguments,
                    scope,
                    env,
                )
                .and_then(|candidate| {
                    self.instantiated_call_return_shapes(
                        &candidate.record,
                        &arguments,
                        &explicit_type_arguments,
                        scope,
                        env,
                        candidate.receiver_shape.as_ref(),
                    )
                })
                .map(|(_, receiver_shape)| receiver_shape)
                .unwrap_or_else(ExactReceiverBindingShape::unknown)
            }
            SyntaxNodeKind::ObjectExpression => {
                let mut properties = BTreeMap::new();
                for member in direct_child_nodes(node) {
                    if member.kind() != SyntaxNodeKind::ObjectProperty {
                        continue;
                    }
                    let Some(name) = binding_property_name(self.source, member) else {
                        continue;
                    };
                    let value = direct_child_nodes(member)
                        .filter(|child| !is_property_name_node(child.kind()))
                        .last()
                        .map(|child| {
                            self.receiver_binding_shape_from_expression_in_env(child, scope, env)
                        })
                        .or_else(|| {
                            direct_child_nodes(member).next().map(|child| {
                                self.receiver_binding_shape_from_expression_in_env(
                                    child, scope, env,
                                )
                            })
                        })
                        .unwrap_or_else(ExactReceiverBindingShape::unknown);
                    properties.insert(name, value);
                }
                ExactReceiverBindingShape::object(None, properties)
            }
            SyntaxNodeKind::ArrayExpression => {
                let elements = direct_child_nodes(node)
                    .map(|child| {
                        self.receiver_binding_shape_from_expression_in_env(child, scope, env)
                    })
                    .collect::<Vec<_>>();
                ExactReceiverBindingShape::array(None, elements, None)
            }
            _ => ExactReceiverBindingShape::unknown(),
        }
    }

    fn resolve_symbol_binding_shape_reference_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<PatternBindingShape> {
        let symbol = self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let instantiated = self.instantiated_type_arguments_from_reference(
            node,
            scope,
            &symbol_type_parameters,
            visiting,
            type_arguments,
        );
        Some(self.resolve_symbol_binding_shape_with_bindings(symbol, visiting, &instantiated))
    }

    fn resolve_symbol_binding_shape(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> PatternBindingShape {
        self.resolve_symbol_binding_shape_with_bindings(symbol, visiting, &[])
    }

    fn resolve_symbol_binding_shape_with_bindings(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        if !visiting.insert(symbol) {
            return PatternBindingShape::unknown();
        }

        let mut resolved = None;
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let Some(shape) = self.declaration_binding_shape(
                *declaration_id,
                declaration,
                visiting,
                type_arguments,
            ) else {
                continue;
            };
            resolved = Some(match resolved {
                Some(current) => merge_pattern_binding_shapes(current, shape),
                None => shape,
            });
        }

        visiting.remove(&symbol);
        let portable = self.portable_binding_shape_from_texts(symbol, visiting, type_arguments);
        resolved
            .or(portable)
            .or_else(|| self.binding_shapes.get(&symbol).cloned())
            .unwrap_or_else(|| PatternBindingShape::from_type(self.checked.declared_type(symbol)))
    }

    fn portable_binding_shape_from_texts(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<PatternBindingShape> {
        let texts = self.portable_shape_texts.get(&symbol)?;
        let mut merged = None;
        for text in texts {
            let shape = self.binding_shape_from_type_text_with_bindings(
                text,
                self.bound.root_scope,
                visiting,
                type_arguments,
            );
            merged = Some(match merged {
                Some(current) => merge_pattern_binding_shapes(current, shape),
                None => shape,
            });
        }
        merged
    }

    fn inherited_binding_shape_from_heritage(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
        keyword: TokenKind,
    ) -> PatternBindingShape {
        let mut inherited = None;
        for heritage in self.heritage_type_nodes(node, keyword) {
            let shape = self.binding_shape_from_type_node_with_bindings(
                heritage,
                scope,
                visiting,
                type_arguments,
            );
            inherited = Some(match inherited {
                Some(current) => merge_pattern_binding_shapes(current, shape),
                None => shape,
            });
        }
        inherited.unwrap_or_else(PatternBindingShape::unknown)
    }

    fn declaration_binding_shape(
        &self,
        _declaration_id: super::binder::DeclarationId,
        declaration: &super::binder::Declaration,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<PatternBindingShape> {
        match declaration.kind {
            DeclarationKind::Interface => self
                .find_named_declaration_node(
                    SyntaxNodeKind::InterfaceDeclaration,
                    &declaration.name,
                )
                .map(|node| {
                    let direct = direct_child_nodes(node)
                        .find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
                        .map(|body| {
                            self.binding_shape_from_type_members_with_bindings(
                                body,
                                declaration.scope,
                                visiting,
                                type_arguments,
                            )
                        })
                        .unwrap_or_else(PatternBindingShape::unknown);
                    let inherited = self.inherited_binding_shape_from_heritage(
                        node,
                        declaration.scope,
                        visiting,
                        type_arguments,
                        TokenKind::ExtendsKeyword,
                    );
                    overlay_pattern_binding_shape(inherited, direct)
                }),
            DeclarationKind::TypeAlias => self
                .find_named_declaration_node(
                    SyntaxNodeKind::TypeAliasDeclaration,
                    &declaration.name,
                )
                .and_then(type_alias_target_node)
                .map(|body| {
                    self.binding_shape_from_type_node_with_bindings(
                        body,
                        declaration.scope,
                        visiting,
                        type_arguments,
                    )
                }),
            DeclarationKind::Class => self
                .find_named_declaration_node(SyntaxNodeKind::ClassDeclaration, &declaration.name)
                .or_else(|| {
                    self.find_named_declaration_node(
                        SyntaxNodeKind::ClassExpression,
                        &declaration.name,
                    )
                })
                .map(|node| {
                    let inherited = self.inherited_binding_shape_from_heritage(
                        node,
                        declaration.scope,
                        visiting,
                        type_arguments,
                        TokenKind::ExtendsKeyword,
                    );
                    let direct = self.binding_shape_from_class_members_with_bindings(
                        node,
                        declaration.scope,
                        visiting,
                        type_arguments,
                    );
                    overlay_pattern_binding_shape(inherited, direct)
                })
                .or_else(|| self.binding_shapes.get(&declaration.symbol).cloned())
                .or_else(|| {
                    Some(PatternBindingShape::from_type(CheckedType::Known(
                        TrackedTypeSet::OBJECT,
                    )))
                }),
            DeclarationKind::Enum => Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::NUMBER,
            ))),
            DeclarationKind::Namespace => {
                let mut namespace_visiting = visiting.clone();
                namespace_visiting.remove(&declaration.symbol);
                Some(self.namespace_value_binding_shape_for_symbol(
                    declaration.symbol,
                    &mut namespace_visiting,
                ))
            }
            _ => None,
        }
    }

    fn binding_shape_from_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> PatternBindingShape {
        if let Some(child) = transparent_expression_child(node) {
            return self.binding_shape_from_expression(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let Some(symbol) = self.identifier_symbol(node, scope) else {
                    return PatternBindingShape::from_type(
                        self.infer_expression_type(node, scope, env),
                    );
                };
                self.shape_for_symbol(symbol, env)
            }
            SyntaxNodeKind::MemberExpression => {
                let Some((receiver, property)) = member_expression_access(self.source, node) else {
                    return PatternBindingShape::unknown();
                };
                if matches!(property, MemberExpressionProperty::Named(_)) {
                    if let Some(path) = self.property_path_for_expression(node, scope) {
                        return self.shape_for_property_path(&path, env);
                    }
                }
                let receiver_shape = self.binding_shape_from_expression(receiver, scope, env);
                if receiver_shape.runtime_length_metadata().is_some()
                    && static_member_property_index(self.source, property).is_none()
                    && self.member_property_is_numeric_index(property, scope, env)
                {
                    return receiver_shape.element(0);
                }
                member_binding_shape_from_access(self.source, &receiver_shape, property)
            }
            SyntaxNodeKind::ObjectExpression => {
                let mut properties = BTreeMap::new();
                for member in direct_child_nodes(node) {
                    match member.kind() {
                        SyntaxNodeKind::ObjectProperty => {
                            let Some(name) = binding_property_name(self.source, member) else {
                                continue;
                            };
                            let value = direct_child_nodes(member)
                                .filter(|child| !is_property_name_node(child.kind()))
                                .last()
                                .map(|child| self.binding_shape_from_expression(child, scope, env))
                                .or_else(|| {
                                    direct_child_nodes(member).next().map(|child| {
                                        self.binding_shape_from_expression(child, scope, env)
                                    })
                                })
                                .unwrap_or_else(PatternBindingShape::unknown);
                            properties.insert(name, value);
                        }
                        SyntaxNodeKind::MethodDeclaration | SyntaxNodeKind::AccessorDeclaration => {
                            if let Some(name) = binding_property_name(self.source, member) {
                                properties.insert(
                                    name,
                                    PatternBindingShape::from_type(CheckedType::Known(
                                        TrackedTypeSet::FUNCTION,
                                    )),
                                );
                            }
                        }
                        _ => {}
                    }
                }
                PatternBindingShape::object(properties)
            }
            SyntaxNodeKind::ArrayExpression => {
                let mut elements = Vec::new();
                for child in direct_child_nodes(node) {
                    match child.kind() {
                        SyntaxNodeKind::SpreadElement => {
                            let spread_shape = direct_child_nodes(child)
                                .next()
                                .map(|value| self.binding_shape_from_expression(value, scope, env))
                                .unwrap_or_else(PatternBindingShape::unknown);
                            elements.push(spread_shape);
                        }
                        _ => elements.push(self.binding_shape_from_expression(child, scope, env)),
                    }
                }
                PatternBindingShape::array(elements, None)
            }
            SyntaxNodeKind::NewExpression => {
                let shape = new_parts(node)
                    .and_then(|(constructor, arguments)| {
                        let constructor = transparent_expression_root(constructor);
                        let (symbol, instantiated) = self
                            .generic_class_bindings_for_new_expression(
                                constructor,
                                &arguments,
                                &new_type_argument_nodes(node),
                                &new_type_argument_texts(self.source, node),
                                scope,
                                env,
                            )
                            .or_else(|| {
                                self.constructor_target_symbol_in_env(constructor, scope, env)
                                    .map(|symbol| (symbol, Vec::new()))
                            })?;
                        let mut visiting = BTreeSet::new();
                        Some(if instantiated.is_empty() {
                            self.resolve_symbol_binding_shape(symbol, &mut visiting)
                        } else {
                            self.resolve_symbol_binding_shape_with_bindings(
                                symbol,
                                &mut visiting,
                                &instantiated,
                            )
                        })
                    })
                    .unwrap_or_else(|| {
                        PatternBindingShape::from_type(
                            self.infer_new_expression_type(node, scope, env),
                        )
                    });
                self.narrow_shape_to_type(shape, self.infer_new_expression_type(node, scope, env))
            }
            SyntaxNodeKind::CallExpression => {
                let call_type = self.infer_call_expression_type(node, scope, env);
                let shape = call_parts(node)
                    .and_then(|(callee, arguments)| {
                        let explicit_type_arguments = call_type_argument_texts(self.source, node);
                        let record = self.call_signature_for_callee(
                            callee,
                            &arguments,
                            &explicit_type_arguments,
                            scope,
                            env,
                        )?;
                        self.instantiated_call_return_shapes(
                            &record.record,
                            &arguments,
                            &explicit_type_arguments,
                            scope,
                            env,
                            record.receiver_shape.as_ref(),
                        )
                        .map(|(shape, _)| shape)
                    })
                    .unwrap_or_else(|| PatternBindingShape::from_type(call_type));
                self.narrow_shape_to_type(shape, call_type)
            }
            _ => PatternBindingShape::from_type(self.infer_expression_type(node, scope, env)),
        }
    }

    fn analyze_sequence(
        &mut self,
        nodes: Vec<&GreenNode>,
        scope: ScopeId,
        mut state: FlowState,
    ) -> FlowState {
        for node in nodes {
            state = self.analyze_statement(node, scope, state);
        }
        state
    }

    fn analyze_expression_completion(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: Environment,
    ) -> FlowState {
        let mut env = env;
        self.analyze_expression(node, scope, &mut env);
        if self.expression_is_non_returning(node, scope, &env) {
            FlowState::unreachable(env)
        } else {
            FlowState::reachable(env)
        }
    }

    fn analyze_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        if !state.reachable {
            return state;
        }
        match node.kind() {
            SyntaxNodeKind::BlockStatement => self.analyze_block(node, scope, state),
            SyntaxNodeKind::LabeledStatement => self.analyze_labeled_statement(node, scope, state),
            SyntaxNodeKind::IfStatement => self.analyze_if_statement(node, scope, state),
            SyntaxNodeKind::SwitchStatement => self.analyze_switch_statement(node, scope, state),
            SyntaxNodeKind::TryStatement => self.analyze_try_statement(node, scope, state),
            SyntaxNodeKind::WhileStatement => {
                self.analyze_while_statement(node, scope, state, None)
            }
            SyntaxNodeKind::DoWhileStatement => {
                self.analyze_do_while_statement(node, scope, state, None)
            }
            SyntaxNodeKind::ForStatement => self.analyze_for_statement(node, scope, state, None),
            SyntaxNodeKind::ForInStatement | SyntaxNodeKind::ForOfStatement => {
                self.analyze_for_in_or_of_statement(node, scope, state, None)
            }
            SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::VariableDeclarationList => {
                self.analyze_variable_declaration_list(node, scope, state)
            }
            SyntaxNodeKind::FunctionDeclaration => {
                self.analyze_function_like(node, scope, &state.env);
                state
            }
            SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression
            | SyntaxNodeKind::ClassDeclaration
            | SyntaxNodeKind::ClassExpression => {
                self.analyze_expression(node, scope, &mut state.env.clone());
                state
            }
            SyntaxNodeKind::BreakStatement | SyntaxNodeKind::ContinueStatement => {
                let env = state.env;
                let label = jump_statement_label(self.source, node);
                if node.kind() == SyntaxNodeKind::BreakStatement {
                    self.record_break_target(&env, label.as_deref());
                } else {
                    self.record_continue_target(&env, label.as_deref());
                }
                FlowState::unreachable(env)
            }
            SyntaxNodeKind::ReturnStatement => {
                let mut env = state.env;
                let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
                for child in &children {
                    self.analyze_expression(child, scope, &mut env);
                }
                let return_type = children
                    .first()
                    .copied()
                    .map(|child| self.infer_expression_type(child, scope, &env))
                    .unwrap_or(CheckedType::Known(TrackedTypeSet::UNDEFINED));
                let return_span = children
                    .first()
                    .map(|child| child.span())
                    .unwrap_or_else(|| node.span());
                self.check_return_type(return_span, return_type);
                FlowState::unreachable(env)
            }
            SyntaxNodeKind::ThrowStatement => {
                let mut env = state.env;
                for child in direct_child_nodes(node) {
                    self.analyze_expression(child, scope, &mut env);
                }
                FlowState::unreachable(env)
            }
            SyntaxNodeKind::ExpressionStatement => {
                let env = state.env;
                if let Some(child) = direct_child_nodes(node).next() {
                    self.analyze_expression_completion(child, scope, env)
                } else {
                    FlowState::reachable(env)
                }
            }
            _ => {
                let mut env = state.env;
                self.analyze_children(node, scope, &mut env);
                FlowState::reachable(env)
            }
        }
    }

    fn analyze_switch_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        let env = state.env;
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        let Some(discriminant) = children.first().copied() else {
            return FlowState::reachable(env);
        };

        let discriminant_state = self.analyze_expression_completion(discriminant, scope, env);
        if !discriminant_state.reachable {
            return FlowState::unreachable(discriminant_state.env);
        }
        let discriminant_env = discriminant_state.env;
        self.push_break_target(None);

        let mut remaining_env = Some(discriminant_env.clone());
        let mut fallthrough_env = None;
        let mut has_default = false;

        for clause in children.iter().copied().skip(1) {
            let outcome = self.analyze_switch_clause(
                clause,
                discriminant,
                scope,
                remaining_env,
                fallthrough_env,
            );
            remaining_env = outcome.remaining_env;
            fallthrough_env = outcome.fallthrough_env;
            has_default |= outcome.has_default;
        }

        let break_env = self.pop_break_target();
        let exit_env = self.join_optional_env(
            self.join_optional_env(break_env, fallthrough_env),
            (!has_default).then_some(remaining_env).flatten(),
        );
        match exit_env {
            Some(env) => FlowState::reachable(env),
            None => FlowState::unreachable(discriminant_env),
        }
    }

    fn analyze_switch_clause(
        &mut self,
        clause: &GreenNode,
        discriminant: &GreenNode,
        scope: ScopeId,
        remaining_env: Option<Environment>,
        fallthrough_env: Option<Environment>,
    ) -> SwitchClauseOutcome {
        match clause.kind() {
            SyntaxNodeKind::CaseClause => {
                let children: Vec<&GreenNode> = direct_child_nodes(clause).collect();
                let Some(test) = children.first().copied() else {
                    return SwitchClauseOutcome {
                        remaining_env,
                        fallthrough_env,
                        has_default: false,
                    };
                };

                let (matched_env, next_remaining_env) = if let Some(unmatched_env) = remaining_env {
                    let test_state = self.analyze_expression_completion(test, scope, unmatched_env);
                    if test_state.reachable {
                        self.switch_case_flow(discriminant, test, scope, &test_state.env)
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
                let entry_env = self.join_optional_env(fallthrough_env.clone(), matched_env);
                let Some(entry_env) = entry_env else {
                    self.checked.diagnostics.push(CheckDiagnostic {
                        span: clause.span(),
                        message: "switch case is unreachable in this flow".to_string(),
                    });
                    return SwitchClauseOutcome {
                        remaining_env: next_remaining_env,
                        fallthrough_env: None,
                        has_default: false,
                    };
                };

                let state = self.analyze_sequence(
                    children.into_iter().skip(1).collect(),
                    scope,
                    FlowState::reachable(entry_env),
                );
                SwitchClauseOutcome {
                    remaining_env: next_remaining_env,
                    fallthrough_env: state.reachable.then_some(state.env),
                    has_default: false,
                }
            }
            SyntaxNodeKind::DefaultClause => {
                let entry_env = self.join_optional_env(fallthrough_env, remaining_env.clone());
                let Some(entry_env) = entry_env else {
                    return SwitchClauseOutcome {
                        remaining_env,
                        fallthrough_env: None,
                        has_default: true,
                    };
                };
                let state = self.analyze_sequence(
                    direct_child_nodes(clause).collect(),
                    scope,
                    FlowState::reachable(entry_env),
                );
                SwitchClauseOutcome {
                    remaining_env,
                    fallthrough_env: state.reachable.then_some(state.env),
                    has_default: true,
                }
            }
            _ => {
                let mut env = self
                    .join_optional_env(remaining_env.clone(), fallthrough_env.clone())
                    .unwrap_or_default();
                self.analyze_expression(clause, scope, &mut env);
                SwitchClauseOutcome {
                    remaining_env,
                    fallthrough_env,
                    has_default: false,
                }
            }
        }
    }

    fn analyze_children(&mut self, node: &GreenNode, scope: ScopeId, env: &mut Environment) {
        for child in direct_child_nodes(node) {
            if is_statement_kind(child.kind()) {
                let state = self.analyze_statement(child, scope, FlowState::reachable(env.clone()));
                *env = state.env;
            } else {
                self.analyze_expression(child, scope, env);
            }
        }
    }

    fn analyze_block(
        &mut self,
        node: &GreenNode,
        parent_scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        let Some(scope) = self.find_child_scope(parent_scope, ScopeKind::Block, node.span()) else {
            return state;
        };
        let env = self.seed_scope(scope, state.env);
        let state = self.analyze_sequence(
            direct_child_nodes(node).collect(),
            scope,
            FlowState::reachable(env),
        );
        if state.reachable {
            FlowState::reachable(self.strip_scope(scope, state.env))
        } else {
            FlowState::unreachable(self.strip_scope(scope, state.env))
        }
    }

    fn analyze_while_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
        continue_label: Option<&str>,
    ) -> FlowState {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        let Some(condition) = children.first().copied() else {
            return FlowState::reachable(state.env);
        };
        let Some(body) = children.get(1).copied() else {
            return FlowState::reachable(state.env);
        };

        let condition_state = self.analyze_expression_completion(condition, scope, state.env);
        if !condition_state.reachable {
            return FlowState::unreachable(condition_state.env);
        }
        let condition_env = condition_state.env;
        let initial_exit_env = self.narrow_condition(condition, scope, &condition_env, false);
        let outcome = self.analyze_loop_body(
            body,
            scope,
            self.narrow_condition(condition, scope, &condition_env, true),
            continue_label,
        );
        let repeated_exit_env = self
            .join_optional_env(outcome.normal_env, outcome.continue_env)
            .and_then(|backedge_env| self.narrow_condition(condition, scope, &backedge_env, false));
        let exit_env = self.join_optional_env(
            self.join_optional_env(initial_exit_env, repeated_exit_env),
            outcome.break_env,
        );

        match exit_env {
            Some(env) => FlowState::reachable(env),
            None => FlowState::unreachable(condition_env),
        }
    }

    fn analyze_do_while_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
        continue_label: Option<&str>,
    ) -> FlowState {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        let Some(body) = children.first().copied() else {
            return FlowState::reachable(state.env);
        };
        let Some(condition) = children.get(1).copied() else {
            return FlowState::reachable(state.env);
        };

        let outcome = self.analyze_loop_body(body, scope, Some(state.env), continue_label);
        let condition_env = self
            .join_optional_env(outcome.normal_env, outcome.continue_env)
            .unwrap_or_default();
        let condition_state = self.analyze_expression_completion(condition, scope, condition_env);
        if !condition_state.reachable {
            return FlowState::unreachable(condition_state.env);
        }
        let exit_env = self.join_optional_env(
            self.narrow_condition(condition, scope, &condition_state.env, false),
            outcome.break_env,
        );

        match exit_env {
            Some(env) => FlowState::reachable(env),
            None => FlowState::unreachable(condition_state.env),
        }
    }

    fn analyze_for_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
        continue_label: Option<&str>,
    ) -> FlowState {
        let parts = for_statement_parts(node);
        let Some(body) = parts.body else {
            return FlowState::reachable(state.env);
        };

        let mut env = state.env;
        if let Some(initializer) = parts.initializer {
            let initializer_state = self.analyze_loop_header_node(initializer, scope, env);
            if !initializer_state.reachable {
                return FlowState::unreachable(initializer_state.env);
            }
            env = initializer_state.env;
        }

        let (body_entry_env, initial_exit_env, fallback_unreachable_env) =
            if let Some(condition) = parts.condition {
                let mut evaluated_env = env.clone();
                self.analyze_expression(condition, scope, &mut evaluated_env);
                (
                    self.narrow_condition(condition, scope, &evaluated_env, true),
                    self.narrow_condition(condition, scope, &evaluated_env, false),
                    evaluated_env,
                )
            } else {
                (Some(env.clone()), None, env.clone())
            };

        let outcome = self.analyze_loop_body(body, scope, body_entry_env, continue_label);
        let backedge_env = self
            .join_optional_env(outcome.normal_env, outcome.continue_env)
            .and_then(|backedge_env| {
                if let Some(update) = parts.update {
                    let update_state = self.analyze_loop_header_node(update, scope, backedge_env);
                    update_state.reachable.then_some(update_state.env)
                } else {
                    Some(backedge_env)
                }
            });
        let repeated_exit_env = parts.condition.and_then(|condition| {
            backedge_env.as_ref().and_then(|backedge_env| {
                self.narrow_condition(condition, scope, backedge_env, false)
            })
        });
        let exit_env = self.join_optional_env(
            self.join_optional_env(initial_exit_env, repeated_exit_env),
            outcome.break_env,
        );

        match exit_env {
            Some(env) => FlowState::reachable(env),
            None => FlowState::unreachable(fallback_unreachable_env),
        }
    }

    fn analyze_for_in_or_of_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
        continue_label: Option<&str>,
    ) -> FlowState {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        let Some(iteration_target) = children.first().copied() else {
            return FlowState::reachable(state.env);
        };
        let Some(iterable) = children.get(1).copied() else {
            return FlowState::reachable(state.env);
        };
        let Some(body) = children.get(2).copied() else {
            return FlowState::reachable(state.env);
        };

        let iteration_target_state =
            self.analyze_loop_header_node(iteration_target, scope, state.env);
        if !iteration_target_state.reachable {
            return FlowState::unreachable(iteration_target_state.env);
        }
        let iterable_state =
            self.analyze_expression_completion(iterable, scope, iteration_target_state.env);
        if !iterable_state.reachable {
            return FlowState::unreachable(iterable_state.env);
        }

        let zero_iteration_env = iterable_state.env.clone();
        let body_entry_env = self.prepare_iteration_body_env(
            node.kind(),
            iteration_target,
            iterable,
            scope,
            iterable_state.env,
        );
        let outcome = self.analyze_loop_body(body, scope, Some(body_entry_env), continue_label);
        let exit_env = self
            .join_optional_env(
                Some(zero_iteration_env),
                self.join_optional_env(
                    outcome.break_env,
                    self.join_optional_env(outcome.normal_env, outcome.continue_env),
                ),
            )
            .unwrap_or_default();
        FlowState::reachable(exit_env)
    }

    fn prepare_iteration_body_env(
        &mut self,
        loop_kind: SyntaxNodeKind,
        iteration_target: &GreenNode,
        iterable: &GreenNode,
        scope: ScopeId,
        mut env: Environment,
    ) -> Environment {
        self.refine_iteration_iterable_for_body(iterable, scope, &mut env);
        let iteration_type = self.iteration_value_type(loop_kind, iterable, scope, &env);
        self.apply_iteration_target_type(
            iteration_target,
            iteration_type,
            iterable.span(),
            scope,
            &mut env,
        );
        env
    }

    fn refine_iteration_iterable_for_body(
        &self,
        iterable: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        let Some(target) = self.comparison_target(iterable, scope) else {
            return;
        };
        let current = self.current_target_type(env, &target);
        let refined = current.remove_nullish();
        if !matches!(refined, CheckedType::Never) {
            self.write_target_type(env, &target, refined);
        }
    }

    fn iteration_value_type(
        &self,
        loop_kind: SyntaxNodeKind,
        iterable: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        match loop_kind {
            SyntaxNodeKind::ForInStatement => CheckedType::Known(TrackedTypeSet::STRING),
            SyntaxNodeKind::ForOfStatement => {
                let iterable_type = self
                    .infer_expression_type(iterable, scope, env)
                    .remove_nullish();
                match iterable_type {
                    CheckedType::Known(types) if types == TrackedTypeSet::STRING => {
                        CheckedType::Known(TrackedTypeSet::STRING)
                    }
                    CheckedType::Any => CheckedType::Any,
                    CheckedType::Unknown | CheckedType::UnknownNonNull => CheckedType::Unknown,
                    _ => CheckedType::Unknown,
                }
            }
            _ => CheckedType::Unknown,
        }
    }

    fn apply_iteration_target_type(
        &mut self,
        iteration_target: &GreenNode,
        iteration_type: CheckedType,
        iteration_span: TextSpan,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        match iteration_target.kind() {
            SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::VariableDeclarationList => {
                for declaration in direct_child_nodes(iteration_target)
                    .filter(|child| child.kind() == SyntaxNodeKind::VariableDeclaration)
                {
                    if let Some(target) =
                        direct_child_nodes(declaration).find(is_binding_target_kind)
                    {
                        self.assign_binding_target_from_shape(
                            target,
                            PatternBindingShape::from_type(iteration_type),
                            ExactReceiverBindingShape::unknown(),
                            Some(iteration_span),
                            scope,
                            env,
                            "iteration value",
                            None,
                            false,
                        );
                    }
                }
            }
            SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::ArrayBindingPattern
            | SyntaxNodeKind::ObjectBindingPattern => {
                self.assign_binding_target_from_shape(
                    iteration_target,
                    PatternBindingShape::from_type(iteration_type),
                    ExactReceiverBindingShape::unknown(),
                    Some(iteration_span),
                    scope,
                    env,
                    "iteration value",
                    None,
                    false,
                );
            }
            SyntaxNodeKind::IdentifierExpression => {
                self.assign_binding_target_from_shape(
                    iteration_target,
                    PatternBindingShape::from_type(iteration_type),
                    ExactReceiverBindingShape::unknown(),
                    Some(iteration_span),
                    scope,
                    env,
                    "iteration value",
                    None,
                    false,
                );
            }
            _ => {}
        }
    }

    fn analyze_if_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        let env = state.env;
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        if children.len() < 2 {
            return FlowState::reachable(env);
        }
        let condition = children[0];
        let then_branch = children[1];
        let else_branch = children
            .get(2)
            .and_then(|else_clause| direct_child_nodes(else_clause).next());

        let condition_state = self.analyze_expression_completion(condition, scope, env);
        if !condition_state.reachable {
            return FlowState::unreachable(condition_state.env);
        }
        let env = condition_state.env;

        let then_env = self.narrow_condition(condition, scope, &env, true);
        let else_env = self.narrow_condition(condition, scope, &env, false);

        if then_env.is_none() {
            self.checked.diagnostics.push(CheckDiagnostic {
                span: condition.span(),
                message: "condition is always false in this flow".to_string(),
            });
        }
        if else_env.is_none() {
            self.checked.diagnostics.push(CheckDiagnostic {
                span: condition.span(),
                message: "condition is always true in this flow".to_string(),
            });
        }

        let then_state = then_env
            .map(|env| self.analyze_statement(then_branch, scope, FlowState::reachable(env)));
        let else_state = match (else_branch, else_env) {
            (Some(branch), Some(env)) => {
                Some(self.analyze_statement(branch, scope, FlowState::reachable(env)))
            }
            (None, Some(env)) => Some(FlowState::reachable(env)),
            _ => None,
        };

        match (then_state, else_state) {
            (Some(then_state), Some(else_state)) => self.join_flow_states(then_state, else_state),
            (Some(state), None) | (None, Some(state)) => state,
            (None, None) => FlowState::unreachable(env),
        }
    }

    fn analyze_variable_declaration_list(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        if matches!(
            node.kind(),
            SyntaxNodeKind::VariableStatement | SyntaxNodeKind::UsingDeclaration
        ) {
            if let Some(list) = direct_child_nodes(node)
                .find(|child| child.kind() == SyntaxNodeKind::VariableDeclarationList)
            {
                return self.analyze_variable_declaration_list(list, scope, state);
            }
            return state;
        }

        let mut env = state.env;
        for declaration in direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::VariableDeclaration)
        {
            if !self.analyze_variable_declaration(declaration, scope, &mut env) {
                return FlowState::unreachable(env);
            }
        }
        FlowState::reachable(env)
    }

    fn analyze_try_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        let try_state = children
            .iter()
            .copied()
            .find(|child| child.kind() == SyntaxNodeKind::BlockStatement)
            .map(|block| {
                self.analyze_statement(block, scope, FlowState::reachable(state.env.clone()))
            })
            .unwrap_or_else(|| FlowState::reachable(state.env.clone()));
        let catch_state = children
            .iter()
            .copied()
            .find(|child| child.kind() == SyntaxNodeKind::CatchClause)
            .map(|catch_clause| {
                let catch_env = self.join_env(&state.env, &try_state.env);
                self.analyze_catch_clause(catch_clause, scope, catch_env)
            });
        let combined_state = catch_state
            .map(|catch_state| self.join_flow_states(try_state.clone(), catch_state))
            .unwrap_or_else(|| try_state.clone());
        if let Some(finally_clause) = children
            .iter()
            .copied()
            .find(|child| child.kind() == SyntaxNodeKind::FinallyClause)
        {
            let finally_state =
                self.analyze_finally_clause(finally_clause, scope, combined_state.env);
            if combined_state.reachable && finally_state.reachable {
                FlowState::reachable(finally_state.env)
            } else {
                FlowState::unreachable(finally_state.env)
            }
        } else if combined_state.reachable {
            FlowState::reachable(combined_state.env)
        } else {
            FlowState::unreachable(combined_state.env)
        }
    }

    fn analyze_catch_clause(
        &mut self,
        node: &GreenNode,
        parent_scope: ScopeId,
        env: Environment,
    ) -> FlowState {
        let Some(scope) = self.find_child_scope(parent_scope, ScopeKind::Catch, node.span()) else {
            return FlowState::reachable(env);
        };
        let mut state = FlowState::reachable(self.seed_scope(scope, env));
        for child in direct_child_nodes(node) {
            match child.kind() {
                SyntaxNodeKind::BlockStatement => {
                    state = self.analyze_statement(child, scope, state);
                }
                SyntaxNodeKind::BindingIdentifier
                | SyntaxNodeKind::ArrayBindingPattern
                | SyntaxNodeKind::ObjectBindingPattern
                | SyntaxNodeKind::TypeAnnotation => {}
                _ => {
                    let mut env = state.env;
                    self.analyze_expression(child, scope, &mut env);
                    state = FlowState::reachable(env);
                }
            }
        }
        if state.reachable {
            FlowState::reachable(self.strip_scope(scope, state.env))
        } else {
            FlowState::unreachable(self.strip_scope(scope, state.env))
        }
    }

    fn analyze_finally_clause(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: Environment,
    ) -> FlowState {
        let mut state = FlowState::reachable(env);
        for child in direct_child_nodes(node) {
            state = self.analyze_statement(child, scope, state);
        }
        state
    }

    fn analyze_variable_declaration(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) -> bool {
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return true;
        };

        let initializer = direct_child_nodes(node)
            .filter(|child| {
                !matches!(
                    child.kind(),
                    SyntaxNodeKind::BindingIdentifier
                        | SyntaxNodeKind::ArrayBindingPattern
                        | SyntaxNodeKind::ObjectBindingPattern
                        | SyntaxNodeKind::TypeAnnotation
                )
            })
            .last();

        if let Some(initializer) = initializer {
            let initializer_state =
                self.analyze_expression_completion(initializer, scope, env.clone());
            *env = initializer_state.env;
            if !initializer_state.reachable {
                return false;
            }
        }

        let initializer_is_proxy_tainted = initializer
            .map(|expression| self.expression_is_proxy_tainted(expression, scope, env))
            .unwrap_or(false);

        let assignment_type = initializer
            .map(|expression| self.infer_expression_type(expression, scope, env))
            .unwrap_or(CheckedType::Unknown);
        let assignment_shape = initializer
            .map(|expression| self.binding_shape_from_expression(expression, scope, env))
            .unwrap_or_else(|| PatternBindingShape::from_type(assignment_type));
        let initializer_receiver =
            initializer.and_then(|expression| self.exact_receiver_evidence(expression, scope, env));
        let initializer_receiver_shape = initializer_receiver
            .zip(initializer)
            .map(|(_, expression)| {
                self.receiver_binding_shape_from_expression_in_env(expression, scope, Some(env))
            })
            .unwrap_or_else(ExactReceiverBindingShape::unknown);
        let initializer_call_target = initializer.and_then(|expression| {
            self.exact_local_call_target_symbol_for_evidence(expression, scope, env)
        });

        if target.kind() == SyntaxNodeKind::BindingIdentifier {
            if let Some(symbol) = self.binding_symbol(target) {
                if initializer_is_proxy_tainted {
                    env.mark_symbol_proxied(symbol);
                } else {
                    env.clear_symbol_proxied(symbol);
                }
                if self.symbol_is_const_binding(symbol) {
                    self.binding_shapes
                        .entry(symbol)
                        .or_insert_with(|| assignment_shape.clone());
                }
            }
        }

        if initializer_receiver_shape.exact_symbol.is_some() {
            self.record_binding_target_slot_evidence_from_shape(
                target,
                &initializer_receiver_shape,
                initializer_receiver.and_then(|receiver| receiver.symbol),
                scope,
                env,
            );
        }

        self.assign_binding_target_from_shape(
            target,
            assignment_shape,
            initializer_receiver_shape,
            initializer.map(GreenNode::span),
            scope,
            env,
            "initializer",
            initializer_call_target,
            initializer_is_proxy_tainted,
        );
        true
    }

    fn analyze_labeled_statement(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        state: FlowState,
    ) -> FlowState {
        let Some((label, statement)) = labeled_statement_parts(self.source, node) else {
            return state;
        };
        self.push_break_target(Some(label.clone()));
        let body_state = match statement.kind() {
            SyntaxNodeKind::WhileStatement => {
                self.analyze_while_statement(statement, scope, state, Some(label.as_str()))
            }
            SyntaxNodeKind::DoWhileStatement => {
                self.analyze_do_while_statement(statement, scope, state, Some(label.as_str()))
            }
            SyntaxNodeKind::ForStatement => {
                self.analyze_for_statement(statement, scope, state, Some(label.as_str()))
            }
            SyntaxNodeKind::ForInStatement | SyntaxNodeKind::ForOfStatement => {
                self.analyze_for_in_or_of_statement(statement, scope, state, Some(label.as_str()))
            }
            _ => self.analyze_statement(statement, scope, state),
        };
        let fallback_env = body_state.env.clone();
        let labeled_break_env = self.pop_break_target();
        let exit_env = self.join_optional_env(
            body_state.reachable.then_some(body_state.env),
            labeled_break_env,
        );
        match exit_env {
            Some(env) => FlowState::reachable(env),
            None => FlowState::unreachable(fallback_env),
        }
    }

    fn analyze_loop_body(
        &mut self,
        body: &GreenNode,
        scope: ScopeId,
        entry_env: Option<Environment>,
        continue_label: Option<&str>,
    ) -> LoopBodyOutcome {
        let Some(entry_env) = entry_env else {
            return LoopBodyOutcome::default();
        };

        self.push_break_target(None);
        self.push_continue_target(continue_label.map(str::to_string));
        let body_state = self.analyze_statement(body, scope, FlowState::reachable(entry_env));
        LoopBodyOutcome {
            normal_env: body_state.reachable.then_some(body_state.env),
            break_env: self.pop_break_target(),
            continue_env: self.pop_continue_target(),
        }
    }

    fn analyze_loop_header_node(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: Environment,
    ) -> FlowState {
        match node.kind() {
            SyntaxNodeKind::VariableDeclarationList
            | SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration => {
                self.analyze_variable_declaration_list(node, scope, FlowState::reachable(env))
            }
            _ => self.analyze_expression_completion(node, scope, env),
        }
    }

    fn assign_binding_target_from_shape(
        &mut self,
        target: &GreenNode,
        shape: PatternBindingShape,
        receiver_shape: ExactReceiverBindingShape,
        assignment_span: Option<TextSpan>,
        scope: ScopeId,
        env: &mut Environment,
        value_kind: &str,
        exact_call_target: Option<SymbolId>,
        proxy_tainted: bool,
    ) {
        if let Some(child) = transparent_expression_child(target) {
            self.assign_binding_target_from_shape(
                child,
                shape,
                receiver_shape,
                assignment_span,
                scope,
                env,
                value_kind,
                exact_call_target,
                proxy_tainted,
            );
            return;
        }
        match target.kind() {
            SyntaxNodeKind::BindingIdentifier | SyntaxNodeKind::IdentifierExpression => {
                let symbol = if target.kind() == SyntaxNodeKind::BindingIdentifier {
                    self.binding_symbol(target)
                } else {
                    self.identifier_symbol(target, scope)
                };
                if let Some(symbol) = symbol {
                    let assigned_type =
                        self.assignment_result_type(self.checked.declared_type(symbol), shape.ty());
                    self.apply_assignment_to_target(
                        FlowTarget::Symbol(symbol),
                        shape.ty(),
                        assignment_span.unwrap_or_else(|| target.span()),
                        env,
                        value_kind,
                    );
                    self.update_symbol_assignment_facts(
                        env,
                        symbol,
                        self.narrow_shape_to_type(shape, assigned_type),
                        receiver_shape,
                        exact_call_target,
                        proxy_tainted,
                    );
                }
            }
            SyntaxNodeKind::MemberExpression => {
                if let Some(flow_target) = self.flow_target_for_expression(target, scope) {
                    self.apply_assignment_to_target(
                        flow_target,
                        shape.ty(),
                        assignment_span.unwrap_or_else(|| target.span()),
                        env,
                        value_kind,
                    );
                }
            }
            SyntaxNodeKind::BindingElement => {
                if let Some(binding_target) = binding_target_child(target) {
                    let shape = binding_element_default(target)
                        .map(|default| {
                            shape
                                .clone()
                                .with_default(self.infer_expression_type(default, scope, env))
                        })
                        .unwrap_or(shape);
                    self.assign_binding_target_from_shape(
                        binding_target,
                        shape,
                        receiver_shape,
                        assignment_span,
                        scope,
                        env,
                        value_kind,
                        None,
                        false,
                    );
                }
            }
            SyntaxNodeKind::ArrayBindingPattern => {
                let mut index = 0usize;
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::BindingElement => {
                            self.assign_binding_target_from_shape(
                                child,
                                shape.element(index),
                                receiver_shape.element(index),
                                assignment_span,
                                scope,
                                env,
                                value_kind,
                                None,
                                false,
                            );
                            index += 1;
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(binding_target) = binding_target_child(child) {
                                self.assign_binding_target_from_shape(
                                    binding_target,
                                    shape.rest_binding(index),
                                    receiver_shape.element(index),
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::ObjectBindingPattern => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::BindingProperty => {
                            let property_name = binding_property_name(self.source, child);
                            let property_shape = property_name
                                .as_deref()
                                .map(|name| shape.property(name))
                                .unwrap_or_else(PatternBindingShape::unknown);
                            let property_receiver_shape = property_name
                                .as_deref()
                                .map(|name| receiver_shape.property(name))
                                .unwrap_or_else(ExactReceiverBindingShape::unknown);
                            if let Some(binding_element) = direct_child_nodes(child)
                                .find(|member| member.kind() == SyntaxNodeKind::BindingElement)
                            {
                                self.assign_binding_target_from_shape(
                                    binding_element,
                                    property_shape,
                                    property_receiver_shape,
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            } else {
                                let property_shape = binding_property_default(child)
                                    .map(|default| {
                                        property_shape.clone().with_default(
                                            self.infer_expression_type(default, scope, env),
                                        )
                                    })
                                    .unwrap_or(property_shape);
                                self.assign_binding_target_from_shape(
                                    child,
                                    property_shape,
                                    property_receiver_shape,
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        SyntaxNodeKind::RestBindingElement => {
                            if let Some(binding_target) = binding_target_child(child) {
                                self.assign_binding_target_from_shape(
                                    binding_target,
                                    PatternBindingShape::from_type(CheckedType::Known(
                                        TrackedTypeSet::OBJECT,
                                    )),
                                    ExactReceiverBindingShape::unknown(),
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::BindingProperty => {
                if let Some(binding_element) = direct_child_nodes(target)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingElement)
                {
                    self.assign_binding_target_from_shape(
                        binding_element,
                        shape,
                        receiver_shape,
                        assignment_span,
                        scope,
                        env,
                        value_kind,
                        None,
                        false,
                    );
                } else if let Some(symbol) = self.binding_symbol(target) {
                    let assigned_type =
                        self.assignment_result_type(self.checked.declared_type(symbol), shape.ty());
                    self.apply_assignment_to_target(
                        FlowTarget::Symbol(symbol),
                        shape.ty(),
                        assignment_span.unwrap_or_else(|| target.span()),
                        env,
                        value_kind,
                    );
                    self.update_symbol_assignment_facts(
                        env,
                        symbol,
                        self.narrow_shape_to_type(shape, assigned_type),
                        receiver_shape,
                        None,
                        false,
                    );
                }
            }
            SyntaxNodeKind::ArrayExpression => {
                let mut index = 0usize;
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.assign_binding_target_from_shape(
                                    rest_target,
                                    shape.rest_binding(index),
                                    receiver_shape.element(index),
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        _ => {
                            self.assign_binding_target_from_shape(
                                child,
                                shape.element(index),
                                receiver_shape.element(index),
                                assignment_span,
                                scope,
                                env,
                                value_kind,
                                None,
                                false,
                            );
                            index += 1;
                        }
                    }
                }
            }
            SyntaxNodeKind::ObjectExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::ObjectProperty => {
                            let Some(name) = binding_property_name(self.source, child) else {
                                continue;
                            };
                            if let Some(property_target) = object_assignment_target(child) {
                                self.assign_binding_target_from_shape(
                                    property_target,
                                    shape.property(&name),
                                    receiver_shape.property(&name),
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.assign_binding_target_from_shape(
                                    rest_target,
                                    PatternBindingShape::from_type(CheckedType::Known(
                                        TrackedTypeSet::OBJECT,
                                    )),
                                    ExactReceiverBindingShape::unknown(),
                                    assignment_span,
                                    scope,
                                    env,
                                    value_kind,
                                    None,
                                    false,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::AssignmentExpression => {
                let Some((lhs, operator, rhs)) = assignment_parts(target) else {
                    return;
                };
                if operator.kind != TokenKind::Equals {
                    return;
                }
                self.assign_binding_target_from_shape(
                    lhs,
                    shape.with_default(self.infer_expression_type(rhs, scope, env)),
                    receiver_shape,
                    assignment_span,
                    scope,
                    env,
                    value_kind,
                    None,
                    false,
                );
            }
            _ => {
                for child in direct_child_nodes(target) {
                    self.assign_binding_target_from_shape(
                        child,
                        PatternBindingShape::unknown(),
                        ExactReceiverBindingShape::unknown(),
                        assignment_span,
                        scope,
                        env,
                        value_kind,
                        None,
                        false,
                    );
                }
            }
        }
    }

    fn analyze_expression(&mut self, node: &GreenNode, scope: ScopeId, env: &mut Environment) {
        match node.kind() {
            SyntaxNodeKind::BinaryExpression => {
                self.analyze_binary_expression(node, scope, env);
            }
            SyntaxNodeKind::ConditionalExpression => {
                self.analyze_conditional_expression(node, scope, env);
            }
            SyntaxNodeKind::IdentifierExpression => {
                let (name, symbol) = self.resolve_identifier(node, scope);
                let ty = match symbol {
                    Some(symbol) => self.current_symbol_type(env, symbol),
                    None if name.as_deref() == Some("undefined") => {
                        CheckedType::Known(TrackedTypeSet::UNDEFINED)
                    }
                    None => CheckedType::Unknown,
                };
                if let Some(name) = name {
                    self.checked.references.push(CheckedReference {
                        name,
                        span: node.span(),
                        symbol,
                        ty,
                    });
                }
            }
            SyntaxNodeKind::MemberExpression => {
                if let Some((receiver, property)) = member_expression_access(self.source, node) {
                    self.analyze_expression(receiver, scope, env);
                    if let MemberExpressionProperty::Computed(property) = property {
                        self.analyze_expression(property, scope, env);
                    }
                    if let Some(name) = self
                        .source
                        .text_for_span(significant_span(node))
                        .map(|text| text.trim().to_string())
                    {
                        self.checked.references.push(CheckedReference {
                            name,
                            span: significant_span(node),
                            symbol: None,
                            ty: self.infer_expression_type(node, scope, env),
                        });
                    }
                } else {
                    for child in direct_child_nodes(node) {
                        self.analyze_expression(child, scope, env);
                    }
                }
            }
            SyntaxNodeKind::AssignmentExpression => {
                self.analyze_assignment_expression(node, scope, env);
            }
            SyntaxNodeKind::UpdateExpression => {
                self.analyze_update_expression(node, scope, env);
            }
            SyntaxNodeKind::CallExpression => {
                self.analyze_call_expression(node, scope, env);
            }
            SyntaxNodeKind::UnaryExpression
                if first_direct_significant_token(node).map(|token| token.kind)
                    == Some(TokenKind::DeleteKeyword) =>
            {
                if let Some(target) = direct_child_nodes(node).next() {
                    if let Some((receiver, _)) = member_expression_parts(self.source, target) {
                        self.analyze_expression(receiver, scope, env);
                    } else {
                        self.analyze_expression(target, scope, env);
                    }
                    if let Some(FlowTarget::Path(path)) =
                        self.flow_target_for_expression(target, scope)
                    {
                        let deleted_type = self
                            .current_path_type(env, &path)
                            .join(CheckedType::Known(TrackedTypeSet::UNDEFINED));
                        env.invalidate_overlapping_path_facts(&path);
                        env.insert_path(path, deleted_type);
                    }
                }
            }
            SyntaxNodeKind::NewExpression => {
                self.analyze_new_expression(node, scope, env);
            }
            SyntaxNodeKind::FunctionDeclaration => {
                self.analyze_function_like(node, scope, env);
            }
            SyntaxNodeKind::FunctionExpression | SyntaxNodeKind::ArrowFunctionExpression => {
                self.analyze_function_like(node, scope, env);
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                self.analyze_class_like(node, scope, env);
            }
            _ => {
                for child in direct_child_nodes(node) {
                    self.analyze_expression(child, scope, env);
                }
            }
        }
        self.record_specialization_evidence(node, scope, env);
        self.record_bounds_check_evidence(node, scope, env);
        self.record_call_target_evidence(node, scope, env);
        self.record_member_slot_evidence(node, scope, env);
        self.record_exact_receiver_evidence(node, scope, env);
        self.record_source_array_representation_evidence(node, scope, env);
        let inferred_type = self.infer_expression_type(node, scope, env);
        self.checked.expression_types.insert(
            (node.span().start().raw(), node.span().end().raw()),
            inferred_type,
        );
        let significant = significant_span(node);
        self.checked.expression_types.insert(
            (significant.start().raw(), significant.end().raw()),
            inferred_type,
        );
        if let Some(boundary) = self.member_slot_boundary(node, scope) {
            match boundary {
                MemberSlotBoundary::Targeted {
                    boundary,
                    requirement,
                } => env.mark_member_slot_boundary(boundary, requirement),
                MemberSlotBoundary::HostWide => {
                    env.mark_member_slot_boundary_host(self.direct_eval_host_scope(scope))
                }
            }
        }
    }

    fn record_specialization_evidence(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(evidence) = self.specialization_evidence_for_expression(node, scope, env) else {
            return;
        };
        let fact = CheckedSpecializationEvidence {
            span: significant_span(node),
            evidence,
        };
        if self.checked.specialization_evidence.contains(&fact) {
            return;
        }
        self.checked.specialization_evidence.push(fact);
    }

    fn record_bounds_check_evidence(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(kind) = self.bounds_check_evidence_for_expression(node, scope, env) else {
            return;
        };
        let fact = CheckedBoundsCheckEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.bounds_check_evidence.contains(&fact) {
            return;
        }
        self.checked.bounds_check_evidence.push(fact);
    }

    fn specialization_evidence_for_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<SpecializationEvidence> {
        if let Some(child) = transparent_expression_child(node) {
            return self.specialization_evidence_for_expression(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::LiteralExpression => literal_specialization_evidence(self.source, node),
            SyntaxNodeKind::ArrayExpression => Some(SpecializationEvidence::ObjectFamily(
                AllocationFamily::Array,
            )),
            SyntaxNodeKind::ObjectExpression => Some(SpecializationEvidence::ObjectFamily(
                AllocationFamily::Object,
            )),
            SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression
            | SyntaxNodeKind::ClassExpression => Some(SpecializationEvidence::ObjectFamily(
                AllocationFamily::Callable,
            )),
            _ => specialization_evidence_from_checked_type(
                self.infer_expression_type(node, scope, env),
            ),
        }
    }

    fn bounds_check_evidence_for_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CheckedBoundsCheckEvidenceKind> {
        if let Some(child) = transparent_expression_child(node) {
            return self.bounds_check_evidence_for_expression(child, scope, env);
        }
        if node.kind() != SyntaxNodeKind::MemberExpression {
            return None;
        }
        let (receiver, property) = member_expression_access(self.source, node)?;
        let receiver_shape = self.source_plain_array_binding_shape(receiver, scope, env);
        if let Some(metadata) = receiver_shape.runtime_length_metadata() {
            return self
                .member_property_is_numeric_index(property, scope, env)
                .then_some(CheckedBoundsCheckEvidenceKind::RuntimeLength { metadata });
        }
        let index = static_member_property_index(self.source, property)?;
        let PatternBindingShape::Array {
            elements,
            rest_element,
            ..
        } = receiver_shape
        else {
            return None;
        };
        if rest_element.is_some() || index >= elements.len() {
            return None;
        }
        Some(CheckedBoundsCheckEvidenceKind::FixedLength {
            index: u32::try_from(index).ok()?,
            length: u32::try_from(elements.len()).ok()?,
        })
    }

    fn member_property_is_numeric_index(
        &self,
        property: MemberExpressionProperty<'_>,
        scope: ScopeId,
        env: &Environment,
    ) -> bool {
        match property {
            MemberExpressionProperty::Named(_) => false,
            MemberExpressionProperty::Computed(property) => {
                static_index_expression(self.source, property).is_some()
                    || matches!(
                        self.infer_expression_type(property, scope, env),
                        CheckedType::Known(types)
                            if !types.is_empty()
                                && types.subtract(TrackedTypeSet::NUMBER).is_empty()
                    )
            }
        }
    }

    fn record_call_target_evidence(&mut self, node: &GreenNode, scope: ScopeId, env: &Environment) {
        let Some(kind) = self.call_target_evidence_kind(node, scope, env) else {
            return;
        };
        let fact = CheckedCallTargetEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.call_target_evidence.contains(&fact) {
            return;
        }
        self.checked.call_target_evidence.push(fact);
    }

    fn record_member_slot_evidence(&mut self, node: &GreenNode, scope: ScopeId, env: &Environment) {
        let Some(kind) = self.member_slot_evidence_kind(node, scope, env) else {
            return;
        };
        let fact = CheckedMemberSlotEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.member_slot_evidence.contains(&fact) {
            return;
        }
        self.checked.member_slot_evidence.push(fact);
    }

    fn record_exact_receiver_evidence(&mut self, node: &GreenNode, scope: ScopeId, env: &Environment) {
        let Some(receiver_type) = self
            .exact_receiver_evidence(node, scope, env)
            .map(|evidence| evidence.receiver_type)
        else {
            return;
        };
        let fact = CheckedExactReceiverEvidence {
            span: significant_span(node),
            receiver_type,
        };
        if self.checked.exact_receiver_evidence.contains(&fact) {
            return;
        }
        self.checked.exact_receiver_evidence.push(fact);
    }

    fn record_source_array_representation_evidence(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(kind) = self.source_array_representation_for_expression(node, scope, env) else {
            return;
        };
        let fact = CheckedSourceArrayRepresentationEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.source_array_representation_evidence.contains(&fact) {
            return;
        }
        self.checked.source_array_representation_evidence.push(fact);
    }

    fn record_binding_target_slot_evidence_from_shape(
        &mut self,
        target: &GreenNode,
        shape: &ExactReceiverBindingShape,
        receiver_symbol: Option<SymbolId>,
        scope: ScopeId,
        env: &Environment,
    ) {
        match target.kind() {
            SyntaxNodeKind::BindingPattern | SyntaxNodeKind::BindingElement => {
                if let Some(child) = binding_target_child(target) {
                    self.record_binding_target_slot_evidence_from_shape(
                        child,
                        shape,
                        receiver_symbol,
                        scope,
                        env,
                    );
                }
            }
            SyntaxNodeKind::ObjectBindingPattern => {
                for child in direct_child_nodes(target) {
                    if child.kind() == SyntaxNodeKind::BindingProperty {
                        self.record_binding_target_slot_evidence_from_shape(
                            child,
                            shape,
                            receiver_symbol,
                            scope,
                            env,
                        );
                    }
                }
            }
            SyntaxNodeKind::BindingProperty => {
                self.record_binding_property_slot_evidence(
                    target,
                    shape,
                    receiver_symbol,
                    scope,
                    env,
                );
                let Some(member_name) = binding_property_name(self.source, target) else {
                    return;
                };
                let nested_shape = shape.property(&member_name);
                if let Some(binding_element) = direct_child_nodes(target)
                    .find(|child| child.kind() == SyntaxNodeKind::BindingElement)
                {
                    self.record_binding_target_slot_evidence_from_shape(
                        binding_element,
                        &nested_shape,
                        None,
                        scope,
                        env,
                    );
                }
            }
            _ => {}
        }
    }

    fn record_binding_property_slot_evidence(
        &mut self,
        node: &GreenNode,
        shape: &ExactReceiverBindingShape,
        receiver_symbol: Option<SymbolId>,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(receiver_type) = shape.exact_symbol else {
            return;
        };
        let Some(member_name) = binding_property_name(self.source, node) else {
            return;
        };
        let Some(guard_requirement) = env.member_slot_guard_requirement(
            self.direct_eval_host_scope(scope),
            receiver_symbol,
            receiver_type,
            &member_name,
        ) else {
            return;
        };
        let kind = if let Some(proof_kind) =
            self.receiver_method_proof_kind(receiver_type, &member_name)
        {
            CheckedMemberSlotEvidenceKind::ReceiverMethod {
                receiver_type,
                member_name,
                proof_kind,
                guard_requirement,
            }
        } else if let Some(proof_kind) =
            self.receiver_property_proof_kind(receiver_type, &member_name)
        {
            CheckedMemberSlotEvidenceKind::ReceiverProperty {
                receiver_type,
                member_name,
                proof_kind,
                guard_requirement,
            }
        } else {
            return;
        };
        let fact = CheckedMemberSlotEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.member_slot_evidence.contains(&fact) {
            return;
        }
        self.checked.member_slot_evidence.push(fact);
    }

    fn record_assignment_target_slot_evidence_from_shape(
        &mut self,
        target: &GreenNode,
        shape: &ExactReceiverBindingShape,
        receiver_symbol: Option<SymbolId>,
        scope: ScopeId,
        env: &Environment,
    ) {
        if let Some(child) = transparent_expression_child(target) {
            self.record_assignment_target_slot_evidence_from_shape(
                child,
                shape,
                receiver_symbol,
                scope,
                env,
            );
            return;
        }
        match target.kind() {
            SyntaxNodeKind::ArrayExpression => {
                let mut index = 0usize;
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.record_assignment_target_slot_evidence_from_shape(
                                    rest_target,
                                    &ExactReceiverBindingShape::unknown(),
                                    None,
                                    scope,
                                    env,
                                );
                            }
                        }
                        _ => {
                            self.record_assignment_target_slot_evidence_from_shape(
                                child,
                                &shape.element(index),
                                None,
                                scope,
                                env,
                            );
                            index += 1;
                        }
                    }
                }
            }
            SyntaxNodeKind::ObjectExpression => {
                for child in direct_child_nodes(target) {
                    match child.kind() {
                        SyntaxNodeKind::ObjectProperty => {
                            self.record_assignment_property_slot_evidence(
                                child,
                                shape,
                                receiver_symbol,
                                scope,
                                env,
                            );
                            let Some(member_name) = binding_property_name(self.source, child)
                            else {
                                continue;
                            };
                            let nested_shape = shape.property(&member_name);
                            if let Some(property_target) = object_assignment_target(child) {
                                self.record_assignment_target_slot_evidence_from_shape(
                                    property_target,
                                    &nested_shape,
                                    None,
                                    scope,
                                    env,
                                );
                            }
                        }
                        SyntaxNodeKind::SpreadElement => {
                            if let Some(rest_target) = direct_child_nodes(child).next() {
                                self.record_assignment_target_slot_evidence_from_shape(
                                    rest_target,
                                    &ExactReceiverBindingShape::unknown(),
                                    None,
                                    scope,
                                    env,
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            SyntaxNodeKind::AssignmentExpression => {
                if let Some((lhs, operator, _)) = assignment_parts(target) {
                    if operator.kind == TokenKind::Equals {
                        self.record_assignment_target_slot_evidence_from_shape(
                            lhs,
                            shape,
                            receiver_symbol,
                            scope,
                            env,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    fn record_assignment_property_slot_evidence(
        &mut self,
        node: &GreenNode,
        shape: &ExactReceiverBindingShape,
        receiver_symbol: Option<SymbolId>,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(receiver_type) = shape.exact_symbol else {
            return;
        };
        let Some(member_name) = binding_property_name(self.source, node) else {
            return;
        };
        let Some(guard_requirement) = env.member_slot_guard_requirement(
            self.direct_eval_host_scope(scope),
            receiver_symbol,
            receiver_type,
            &member_name,
        ) else {
            return;
        };
        let kind = if let Some(proof_kind) =
            self.receiver_method_proof_kind(receiver_type, &member_name)
        {
            CheckedMemberSlotEvidenceKind::ReceiverMethod {
                receiver_type,
                member_name,
                proof_kind,
                guard_requirement,
            }
        } else if let Some(proof_kind) =
            self.receiver_property_proof_kind(receiver_type, &member_name)
        {
            CheckedMemberSlotEvidenceKind::ReceiverProperty {
                receiver_type,
                member_name,
                proof_kind,
                guard_requirement,
            }
        } else {
            return;
        };
        let fact = CheckedMemberSlotEvidence {
            span: significant_span(node),
            kind,
        };
        if self.checked.member_slot_evidence.contains(&fact) {
            return;
        }
        self.checked.member_slot_evidence.push(fact);
    }

    fn call_target_evidence_kind(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CheckedCallTargetEvidenceKind> {
        if let Some(child) = transparent_expression_child(node) {
            return self.call_target_evidence_kind(child, scope, env);
        }
        if let Some(symbol) = self.exact_local_call_target_symbol_for_evidence(node, scope, env) {
            return Some(CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol });
        }
        let (receiver, member_name) = member_expression_parts(self.source, node)?;
        let receiver = self.exact_receiver_evidence(receiver, scope, env)?;
        let guard_requirement = env.member_slot_guard_requirement(
            self.direct_eval_host_scope(scope),
            receiver.symbol,
            receiver.receiver_type,
            &member_name,
        )?;
        let proof_kind = self.receiver_method_proof_kind(receiver.receiver_type, &member_name)?;
        Some(CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: receiver.receiver_type,
            member_name,
            proof_kind,
            guard_requirement,
        })
    }

    fn member_slot_evidence_kind(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CheckedMemberSlotEvidenceKind> {
        if let Some(child) = transparent_expression_child(node) {
            return self.member_slot_evidence_kind(child, scope, env);
        }
        let (receiver, member_name) = member_expression_parts(self.source, node)?;
        let receiver = self.exact_receiver_evidence(receiver, scope, env)?;
        let guard_requirement = env.member_slot_guard_requirement(
            self.direct_eval_host_scope(scope),
            receiver.symbol,
            receiver.receiver_type,
            &member_name,
        )?;
        if let Some(proof_kind) =
            self.receiver_method_proof_kind(receiver.receiver_type, &member_name)
        {
            return Some(CheckedMemberSlotEvidenceKind::ReceiverMethod {
                receiver_type: receiver.receiver_type,
                member_name,
                proof_kind,
                guard_requirement,
            });
        }
        let proof_kind = self.receiver_property_proof_kind(receiver.receiver_type, &member_name)?;
        Some(CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: receiver.receiver_type,
            member_name,
            proof_kind,
            guard_requirement,
        })
    }

    fn exact_local_call_target_symbol(&self, node: &GreenNode, scope: ScopeId) -> Option<SymbolId> {
        if let Some(child) = transparent_expression_child(node) {
            return self.exact_local_call_target_symbol(child, scope);
        }
        let symbol = match node.kind() {
            SyntaxNodeKind::IdentifierExpression => self.identifier_symbol(node, scope)?,
            _ => return None,
        };
        if self.symbol_has_exact_local_call_target(symbol) {
            Some(symbol)
        } else {
            self.call_target_aliases.get(&symbol).copied()
        }
    }

    fn exact_local_call_target_symbol_in_env(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<SymbolId> {
        if let Some(child) = transparent_expression_child(node) {
            return self.exact_local_call_target_symbol_in_env(child, scope, env);
        }
        let symbol = match node.kind() {
            SyntaxNodeKind::IdentifierExpression => self.identifier_symbol(node, scope)?,
            _ => return None,
        };
        self.current_symbol_allows_exact_local_call_target(scope, env, symbol)
            .then(|| self.current_call_target_alias(symbol, env))
            .flatten()
    }

    fn exact_local_call_target_symbol_for_evidence(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<SymbolId> {
        if let Some(child) = transparent_expression_child(node) {
            return self.exact_local_call_target_symbol_for_evidence(child, scope, env);
        }
        let symbol = match node.kind() {
            SyntaxNodeKind::IdentifierExpression => self.identifier_symbol(node, scope)?,
            _ => return None,
        };
        self.current_symbol_allows_exact_local_call_target_evidence(scope, env, symbol)
            .then(|| self.current_call_target_alias(symbol, env))
            .flatten()
    }

    fn exact_receiver_type_symbol_in_env(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<SymbolId> {
        if let Some(child) = transparent_expression_child(node) {
            return self.exact_receiver_type_symbol_in_env(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let symbol = self.identifier_symbol(node, scope)?;
                self.current_symbol_allows_exact_receiver(scope, env, symbol)
                    .then(|| {
                        self.current_receiver_binding_shape(symbol, env)
                            .exact_symbol
                    })
                    .flatten()
            }
            SyntaxNodeKind::NewExpression => {
                let constructor = direct_child_nodes(node).next()?;
                self.constructor_target_symbol_in_env(constructor, scope, env)
            }
            SyntaxNodeKind::CallExpression => {
                self.receiver_binding_shape_from_expression_in_env(node, scope, Some(env))
                    .exact_symbol
            }
            _ => None,
        }
    }

    fn exact_receiver_evidence(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<ExactReceiverEvidence> {
        if let Some(child) = transparent_expression_child(node) {
            return self.exact_receiver_evidence(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                let symbol = self.identifier_symbol(node, scope)?;
                let receiver_type = self
                    .current_symbol_allows_receiver_evidence(scope, env, symbol)
                    .then(|| {
                        self.current_receiver_binding_shape(symbol, env)
                            .exact_symbol
                    })
                    .flatten()?;
                Some(ExactReceiverEvidence {
                    symbol: Some(symbol),
                    receiver_type,
                })
            }
            SyntaxNodeKind::MemberExpression => self
                .receiver_binding_shape_from_expression_in_env(node, scope, Some(env))
                .exact_symbol
                .map(|receiver_type| ExactReceiverEvidence {
                    symbol: None,
                    receiver_type,
                }),
            SyntaxNodeKind::NewExpression | SyntaxNodeKind::CallExpression => self
                .exact_receiver_type_symbol_in_env(node, scope, env)
                .map(|receiver_type| ExactReceiverEvidence {
                    symbol: None,
                    receiver_type,
                }),
            _ => None,
        }
    }

    fn constructor_target_symbol_in_env(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<SymbolId> {
        if let Some(child) = transparent_expression_child(node) {
            return self.constructor_target_symbol_in_env(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::CallExpression => {
                let (callee, _) = call_parts(node)?;
                self.constructor_target_symbol_in_env(callee, scope, env)
            }
            SyntaxNodeKind::IdentifierExpression => {
                self.exact_local_call_target_symbol_in_env(node, scope, env)
            }
            SyntaxNodeKind::MemberExpression => {
                self.static_namespace_callable_member_symbol(node, scope)
            }
            _ => None,
        }
    }

    fn current_symbol_allows_exact_local_call_target(
        &self,
        scope: ScopeId,
        env: &Environment,
        symbol: SymbolId,
    ) -> bool {
        !self.scope_has_direct_eval_boundary(scope)
            && current_type_is_exact_callable(self.current_symbol_type(env, symbol))
    }

    fn current_symbol_allows_exact_receiver(
        &self,
        scope: ScopeId,
        env: &Environment,
        symbol: SymbolId,
    ) -> bool {
        !self.scope_has_direct_eval_boundary(scope)
            && current_type_is_exact_receiver(self.current_symbol_type(env, symbol))
    }

    fn current_symbol_allows_exact_local_call_target_evidence(
        &self,
        scope: ScopeId,
        env: &Environment,
        symbol: SymbolId,
    ) -> bool {
        !env.symbol_is_proxied(symbol)
            && self.current_symbol_allows_exact_local_call_target(scope, env, symbol)
    }

    fn current_symbol_allows_receiver_evidence(
        &self,
        scope: ScopeId,
        env: &Environment,
        symbol: SymbolId,
    ) -> bool {
        !env.symbol_is_proxied(symbol)
            && self.current_symbol_allows_exact_receiver(scope, env, symbol)
    }

    fn symbol_is_const_binding(&self, symbol: SymbolId) -> bool {
        let mut declarations = self.bound.symbol(symbol).declarations.iter().copied();
        let Some(first) = declarations.next() else {
            return false;
        };
        if self.bound.declaration(first).kind != DeclarationKind::Const {
            return false;
        }
        declarations
            .all(|declaration| self.bound.declaration(declaration).kind == DeclarationKind::Const)
    }

    fn symbol_has_exact_local_call_target(&self, symbol: SymbolId) -> bool {
        let mut saw_callable = false;
        for declaration_id in &self.bound.symbol(symbol).declarations {
            match self.bound.declaration(*declaration_id).kind {
                DeclarationKind::Function | DeclarationKind::Class => {
                    saw_callable = true;
                }
                DeclarationKind::Namespace => {}
                _ => return false,
            }
        }
        saw_callable
    }

    fn analyze_binary_expression(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        let Some((lhs, operator, rhs)) = binary_parts(node) else {
            for child in direct_child_nodes(node) {
                self.analyze_expression(child, scope, env);
            }
            return;
        };
        match operator.kind {
            TokenKind::AmpersandAmpersand => {
                let lhs_state = self.analyze_expression_completion(lhs, scope, env.clone());
                if !lhs_state.reachable {
                    *env = lhs_state.env;
                    return;
                }
                let evaluated_lhs_env = lhs_state.env;
                let skip_env = self.narrow_condition(lhs, scope, &evaluated_lhs_env, false);
                let rhs_env = self
                    .narrow_condition(lhs, scope, &evaluated_lhs_env, true)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        rhs_state.reachable.then_some(rhs_state.env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            TokenKind::BarBar => {
                let lhs_state = self.analyze_expression_completion(lhs, scope, env.clone());
                if !lhs_state.reachable {
                    *env = lhs_state.env;
                    return;
                }
                let evaluated_lhs_env = lhs_state.env;
                let skip_env = self.narrow_condition(lhs, scope, &evaluated_lhs_env, true);
                let rhs_env = self
                    .narrow_condition(lhs, scope, &evaluated_lhs_env, false)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        rhs_state.reachable.then_some(rhs_state.env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            TokenKind::QuestionQuestion => {
                let lhs_state = self.analyze_expression_completion(lhs, scope, env.clone());
                if !lhs_state.reachable {
                    *env = lhs_state.env;
                    return;
                }
                let evaluated_lhs_env = lhs_state.env;
                let skip_env =
                    self.narrow_nullish_expression(lhs, scope, &evaluated_lhs_env, false);
                let rhs_env = self
                    .narrow_nullish_expression(lhs, scope, &evaluated_lhs_env, true)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        rhs_state.reachable.then_some(rhs_state.env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            _ => {
                self.analyze_expression(lhs, scope, env);
                self.analyze_expression(rhs, scope, env);
            }
        }
    }

    fn analyze_conditional_expression(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        if children.len() < 3 {
            for child in children {
                self.analyze_expression(child, scope, env);
            }
            return;
        }
        let condition = children[0];
        let when_true = children[1];
        let when_false = children[2];
        let condition_state = self.analyze_expression_completion(condition, scope, env.clone());
        if !condition_state.reachable {
            *env = condition_state.env;
            return;
        }
        let evaluated_condition_env = condition_state.env;
        let true_env = self
            .narrow_condition(condition, scope, &evaluated_condition_env, true)
            .and_then(|branch_env| {
                let branch_state = self.analyze_expression_completion(when_true, scope, branch_env);
                branch_state.reachable.then_some(branch_state.env)
            });
        let false_env = self
            .narrow_condition(condition, scope, &evaluated_condition_env, false)
            .and_then(|branch_env| {
                let branch_state =
                    self.analyze_expression_completion(when_false, scope, branch_env);
                branch_state.reachable.then_some(branch_state.env)
            });
        *env = self.join_short_circuit_envs(evaluated_condition_env, true_env, false_env);
    }

    fn analyze_call_expression(&mut self, node: &GreenNode, scope: ScopeId, env: &mut Environment) {
        let Some((callee, arguments)) = call_parts(node) else {
            for child in direct_child_nodes(node) {
                self.analyze_expression(child, scope, env);
            }
            return;
        };
        let explicit_type_arguments = call_type_argument_texts(self.source, node);
        self.analyze_expression(callee, scope, env);
        for argument in &arguments {
            self.analyze_expression(argument, scope, env);
        }
        if self.check_source_array_push_arguments(node, scope, env) {
            return;
        }
        if let Some(signature) = self.source_array_intrinsic_signature_for_callee(callee, scope, env)
        {
            self.check_invocation_arguments(
                "call",
                node.span(),
                &signature,
                &arguments,
                &explicit_type_arguments,
                scope,
                env,
                None,
            );
        } else if let Some(candidates) =
            self.call_signature_candidates_for_callee(callee, scope, env)
        {
            self.check_call_invocation_candidates(
                "call",
                node.span(),
                &candidates,
                &arguments,
                &explicit_type_arguments,
                scope,
                env,
            );
        }
        let Some((signature, argument)) = self.predicate_signature_for_call(node, scope, env)
        else {
            return;
        };
        if signature.kind == PredicateFunctionKind::Assertion {
            if let Some(refined) =
                self.apply_predicate_refinement(argument, scope, env, signature.refinement, true)
            {
                *env = refined;
            }
        }
    }

    fn check_source_array_push_arguments(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> bool {
        let Some((callee, arguments)) = call_parts(node) else {
            return false;
        };
        let callee = transparent_expression_root(callee);
        let Some((receiver, member_name)) = member_expression_parts(self.source, callee) else {
            return false;
        };
        if member_name != "push" {
            return false;
        }
        let receiver_shape = self.binding_shape_from_expression(receiver, scope, env);
        let PatternBindingShape::Array {
            elements,
            rest_element,
            ..
        } = receiver_shape
        else {
            return false;
        };
        if elements.is_empty() && rest_element.is_none() {
            return false;
        }
        let element_type = self.source_plain_array_element_type(receiver, scope, env);
        if matches!(element_type, CheckedType::Unknown) {
            return true;
        }
        for (index, argument) in arguments.iter().enumerate() {
            let argument_type = self.infer_expression_type(argument, scope, env);
            if self.types_are_compatible(element_type, argument_type) {
                continue;
            }
            self.checked.diagnostics.push(CheckDiagnostic {
                span: argument.span(),
                message: format!(
                    "argument {} type `{argument_type}` is not assignable to array element type `{element_type}`",
                    index + 1,
                ),
            });
        }
        true
    }

    fn analyze_new_expression(&mut self, node: &GreenNode, scope: ScopeId, env: &mut Environment) {
        let Some((constructor, arguments)) = new_parts(node) else {
            for child in direct_child_nodes(node) {
                self.analyze_expression(child, scope, env);
            }
            return;
        };
        let explicit_type_arguments = new_type_argument_texts(self.source, node);
        self.analyze_expression(constructor, scope, env);
        for argument in &arguments {
            self.analyze_expression(argument, scope, env);
        }
        if let Some(records) = self
            .construct_signature_records_for_target(constructor, scope, env)
            .map(|records| records.to_vec())
        {
            self.check_invocation_candidates(
                "constructor",
                node.span(),
                &records,
                CallableSignatureKind::Construct,
                &arguments,
                &explicit_type_arguments,
                scope,
                env,
                None,
            );
        }
    }

    fn callable_signature_record_from_function_like(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<CallableSignatureRecord> {
        self.callable_signature_record_from_function_like_with_receiver_type_parameters(
            node,
            scope,
            &[],
        )
    }

    fn callable_signature_records_from_type_node(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<CallableSignatureRecord> {
        self.callable_signature_records_from_type_node_with_receiver_type_parameters(
            node,
            scope,
            &[],
        )
    }

    fn callable_signature_record_from_function_like_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
    ) -> Option<CallableSignatureRecord> {
        let local_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let type_parameters = self
            .combined_signature_type_parameters(receiver_type_parameters, &local_type_parameters);
        let parameters = self.callable_parameters_from_node_with_receiver_type_parameters(
            node,
            scope,
            receiver_type_parameters,
            &local_type_parameters,
        );
        let predicate = self.extract_predicate_signature(node);
        if let Some(predicate) = predicate {
            let signature = match predicate.kind {
                PredicateFunctionKind::Boolean => CallableSignature::call(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::BOOLEAN)),
                    parameters,
                    type_parameters,
                )
                .with_receiver_type_parameter_count(receiver_type_parameters.len()),
                PredicateFunctionKind::Assertion => CallableSignature::call(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::UNDEFINED)),
                    parameters,
                    type_parameters,
                )
                .with_receiver_type_parameter_count(receiver_type_parameters.len()),
            };
            return Some(CallableSignatureRecord::new(
                signature,
                Some(predicate),
                callable_node_has_body(node),
                None,
                scope,
            ));
        }
        let return_type_node = declared_type_node(node).cloned();
        let return_type = return_type_node
            .as_ref()
            .map(|return_type| {
                self.parse_signature_type_node_with_receiver_type_parameters(
                    return_type,
                    scope,
                    receiver_type_parameters,
                    &local_type_parameters,
                )
            })
            .unwrap_or_else(|| SignatureType::concrete(CheckedType::Unknown));
        Some(CallableSignatureRecord::new(
            CallableSignature::call(
                return_type,
                parameters,
                type_parameters,
            )
            .with_receiver_type_parameter_count(receiver_type_parameters.len()),
            None,
            callable_node_has_body(node),
            return_type_node,
            scope,
        ))
    }

    fn callable_signature_records_from_initializer(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<CallableSignatureRecord> {
        let Some(initializer) = declaration_initializer(node) else {
            return Vec::new();
        };
        match initializer.kind() {
            SyntaxNodeKind::FunctionExpression | SyntaxNodeKind::ArrowFunctionExpression => {
                let function_scope = self
                    .find_child_scope(scope, ScopeKind::Function, initializer.span())
                    .unwrap_or(scope);
                self.callable_signature_record_from_function_like(initializer, function_scope)
                    .into_iter()
                    .collect()
            }
            SyntaxNodeKind::ClassExpression => {
                let class_scope = self
                    .find_child_scope(scope, ScopeKind::Class, initializer.span())
                    .unwrap_or(scope);
                self.class_constructor_signature_records(initializer, class_scope)
            }
            _ => Vec::new(),
        }
    }

    fn callable_signature_record_from_type_node_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
    ) -> Option<CallableSignatureRecord> {
        let local_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let type_parameters = self
            .combined_signature_type_parameters(receiver_type_parameters, &local_type_parameters);
        let parameters = self.callable_parameters_from_node_with_receiver_type_parameters(
            node,
            scope,
            receiver_type_parameters,
            &local_type_parameters,
        );
        let predicate = self.extract_predicate_signature(node);
        if let Some(predicate) = predicate {
            let signature = match predicate.kind {
                PredicateFunctionKind::Boolean => CallableSignature::call(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::BOOLEAN)),
                    parameters,
                    type_parameters,
                )
                .with_receiver_type_parameter_count(receiver_type_parameters.len()),
                PredicateFunctionKind::Assertion => CallableSignature::call(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::UNDEFINED)),
                    parameters,
                    type_parameters,
                )
                .with_receiver_type_parameter_count(receiver_type_parameters.len()),
            };
            return Some(CallableSignatureRecord::new(
                signature,
                Some(predicate),
                false,
                None,
                scope,
            ));
        }
        let return_type = callable_return_type_node(node)?;
        let return_type = self.parse_signature_type_node_with_receiver_type_parameters(
            return_type,
            scope,
            receiver_type_parameters,
            &local_type_parameters,
        );
        match node.kind() {
            SyntaxNodeKind::FunctionType | SyntaxNodeKind::CallSignature => {
                Some(CallableSignatureRecord::new(
                    CallableSignature::call(return_type, parameters, type_parameters)
                        .with_receiver_type_parameter_count(receiver_type_parameters.len()),
                    None,
                    false,
                    Some(callable_return_type_node(node)?.clone()),
                    scope,
                ))
            }
            SyntaxNodeKind::ConstructorType | SyntaxNodeKind::ConstructSignature => {
                Some(CallableSignatureRecord::new(
                    CallableSignature::construct(return_type, parameters, type_parameters)
                        .with_receiver_type_parameter_count(receiver_type_parameters.len()),
                    None,
                    false,
                    Some(callable_return_type_node(node)?.clone()),
                    scope,
                ))
            }
            _ => None,
        }
    }

    fn callable_signature_records_from_type_node_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
    ) -> Vec<CallableSignatureRecord> {
        match node.kind() {
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.callable_signature_records_from_type_node_with_receiver_type_parameters(
                        child,
                        scope,
                        receiver_type_parameters,
                    )
                })
                .unwrap_or_default(),
            SyntaxNodeKind::TypeLiteral => direct_child_nodes(node)
                .filter(|member| {
                    matches!(
                        member.kind(),
                        SyntaxNodeKind::CallSignature | SyntaxNodeKind::ConstructSignature
                    )
                })
                .flat_map(|member| {
                    self.callable_signature_records_from_type_node_with_receiver_type_parameters(
                        member,
                        scope,
                        receiver_type_parameters,
                    )
                })
                .collect(),
            SyntaxNodeKind::TypeReference => {
                let Some(name) = type_reference_name_node(node) else {
                    return Vec::new();
                };
                let Some(symbol) = self.resolve_type_name_symbol(name, scope) else {
                    return Vec::new();
                };
                if !type_reference_argument_texts(self.source, node).is_empty()
                    || !self.symbol_type_parameters(symbol).is_empty()
                {
                    return Vec::new();
                }
                self.callable_signatures
                    .get(&symbol)
                    .cloned()
                    .unwrap_or_default()
            }
            _ => self
                .callable_signature_record_from_type_node_with_receiver_type_parameters(
                    node,
                    scope,
                    receiver_type_parameters,
                )
                .into_iter()
                .collect(),
        }
    }

    fn callable_parameters_from_node(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        type_parameters: &[GenericTypeParameter],
    ) -> Vec<CallableParameter> {
        self.callable_parameters_from_node_with_receiver_type_parameters(
            node,
            scope,
            &[],
            type_parameters,
        )
    }

    fn callable_parameters_from_node_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> Vec<CallableParameter> {
        let Some(parameter_list) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ParameterList)
        else {
            return Vec::new();
        };
        self.callable_parameters_from_list_with_receiver_type_parameters(
            parameter_list,
            scope,
            receiver_type_parameters,
            local_type_parameters,
        )
    }

    fn callable_parameters_from_list_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> Vec<CallableParameter> {
        let mut parameters = Vec::new();
        for parameter in
            direct_child_nodes(node).filter(|child| child.kind() == SyntaxNodeKind::Parameter)
        {
            if parameter_is_this_parameter(self.source, parameter) {
                continue;
            }
            parameters.push(
                self.callable_parameter_from_node_with_receiver_type_parameters(
                    parameter,
                    scope,
                    receiver_type_parameters,
                    local_type_parameters,
                ),
            );
        }
        parameters
    }

    fn callable_parameter_from_node_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> CallableParameter {
        let rest = parameter_is_rest(node);
        let optional = rest || parameter_is_optional(node);
        let ty = if rest {
            SignatureType::concrete(CheckedType::Unknown)
        } else {
            match self.extract_signature_type_in_scope_with_receiver_type_parameters(
                node,
                scope,
                receiver_type_parameters,
                local_type_parameters,
            ) {
                SignatureType::Concrete(CheckedType::Unknown) => {
                    SignatureType::concrete(CheckedType::Any)
                }
                other => other,
            }
        };
        CallableParameter::new(ty, optional, rest)
    }

    fn class_constructor_signature_records(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<CallableSignatureRecord> {
        let outer_type_parameters = self.generic_type_parameters_from_node(node, scope);
        let Some(body) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ClassBody)
        else {
            return vec![CallableSignatureRecord::new(
                CallableSignature::construct(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::OBJECT)),
                    Vec::new(),
                    outer_type_parameters,
                ),
                None,
                true,
                None,
                scope,
            )];
        };
        let mut records = Vec::new();
        for member in direct_child_nodes(body) {
            if member.kind() == SyntaxNodeKind::ConstructorDeclaration {
                let mut type_parameters = outer_type_parameters.clone();
                type_parameters.extend(self.generic_type_parameters_from_node(member, scope));
                records.push(CallableSignatureRecord::new(
                    CallableSignature::construct(
                        SignatureType::concrete(CheckedType::Known(TrackedTypeSet::OBJECT)),
                        self.callable_parameters_from_node(member, scope, &type_parameters),
                        type_parameters,
                    ),
                    None,
                    callable_node_has_body(member),
                    None,
                    scope,
                ));
            }
        }
        if records.is_empty() {
            records.push(CallableSignatureRecord::new(
                CallableSignature::construct(
                    SignatureType::concrete(CheckedType::Known(TrackedTypeSet::OBJECT)),
                    Vec::new(),
                    outer_type_parameters,
                ),
                None,
                true,
                None,
                scope,
            ));
        }
        records
    }

    fn generic_type_parameters_from_node(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<GenericTypeParameter> {
        let Some(list) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::TypeParameterList)
        else {
            return Vec::new();
        };
        self.generic_type_parameters_from_list(list, scope)
    }

    fn generic_type_parameters_from_list(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Vec<GenericTypeParameter> {
        let Some(text) = self.source.text_for_span(node.span()) else {
            return Vec::new();
        };
        let text = text.trim();
        let text = text.strip_prefix('<').unwrap_or(text);
        let text = text.strip_suffix('>').unwrap_or(text);
        split_top_level_text(text, b',')
            .into_iter()
            .filter_map(|entry| {
                let entry = entry.trim();
                if entry.is_empty() {
                    return None;
                }
                let (head, default) = split_top_level_char(entry, b'=')
                    .map(|(head, default)| (head.trim(), Some(default.trim())))
                    .unwrap_or((entry, None));
                let (name, constraint) = split_top_level_keyword(head, "extends")
                    .map(|(name, constraint)| (name.trim(), Some(constraint.trim())))
                    .unwrap_or((head, None));
                if name.is_empty() {
                    return None;
                }
                Some(GenericTypeParameter {
                    name: name.to_string(),
                    constraint: constraint.and_then(|text| GenericTypeTemplate::new(text, scope)),
                    default: default.and_then(|text| GenericTypeTemplate::new(text, scope)),
                })
            })
            .collect()
    }

    fn symbol_type_parameters(&self, symbol: SymbolId) -> Vec<GenericTypeParameter> {
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let Some(node) = self.named_declaration_node_for_declaration(declaration) else {
                continue;
            };
            let parameters = self.generic_type_parameters_from_node(node, declaration.scope);
            if !parameters.is_empty() {
                return parameters;
            }
        }
        self.portable_type_parameters
            .get(&symbol)
            .cloned()
            .unwrap_or_default()
    }

    fn named_declaration_node_for_declaration<'b>(
        &'b self,
        declaration: &super::binder::Declaration,
    ) -> Option<&'b GreenNode> {
        match declaration.kind {
            DeclarationKind::Interface => self.find_named_declaration_node(
                SyntaxNodeKind::InterfaceDeclaration,
                &declaration.name,
            ),
            DeclarationKind::TypeAlias => self.find_named_declaration_node(
                SyntaxNodeKind::TypeAliasDeclaration,
                &declaration.name,
            ),
            DeclarationKind::Class => self
                .find_named_declaration_node(SyntaxNodeKind::ClassDeclaration, &declaration.name)
                .or_else(|| {
                    self.find_named_declaration_node(
                        SyntaxNodeKind::ClassExpression,
                        &declaration.name,
                    )
                }),
            _ => None,
        }
    }

    fn instantiated_type_arguments_from_receiver_bindings(
        &self,
        receiver_bindings: &[ReceiverTypeArgumentBinding],
    ) -> Vec<InstantiatedTypeArgument> {
        receiver_bindings
            .iter()
            .map(|binding| {
                InstantiatedTypeArgument::from_parts(
                    binding.name.clone(),
                    binding.ty,
                    binding.shape.clone(),
                    binding.receiver_shape.clone(),
                    IndexedAccessSelection::from_checked_type(binding.ty),
                    Vec::new(),
                )
            })
            .collect()
    }

    fn heritage_type_nodes<'b>(
        &'b self,
        node: &'b GreenNode,
        keyword: TokenKind,
    ) -> Vec<&'b GreenNode> {
        let mut nodes = Vec::new();
        for clause in
            direct_child_nodes(node).filter(|child| child.kind() == SyntaxNodeKind::HeritageClause)
        {
            let Some(token) = first_direct_significant_token(clause) else {
                continue;
            };
            if token.kind != keyword {
                continue;
            }
            let Some(annotation) = direct_child_nodes(clause)
                .find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
            else {
                continue;
            };
            nodes.extend(
                direct_child_nodes(annotation).filter(|child| is_type_syntax_kind(child.kind())),
            );
        }
        nodes
    }

    fn instantiated_type_argument_for_reference<'b>(
        &self,
        node: &GreenNode,
        type_arguments: &'b [InstantiatedTypeArgument],
    ) -> Option<&'b InstantiatedTypeArgument> {
        let type_name = type_reference_name_node(node)?;
        let name = self.source.text_for_span(type_name.span())?;
        type_arguments
            .iter()
            .find(|argument| argument.name == name.trim())
    }

    fn instantiated_type_arguments_from_reference(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        parameters: &[GenericTypeParameter],
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<InstantiatedTypeArgument> {
        let explicit_arguments = type_reference_argument_nodes(node);
        let explicit_argument_texts = type_reference_argument_texts(self.source, node);
        let mut instantiated = Vec::with_capacity(parameters.len());
        for (index, parameter) in parameters.iter().enumerate() {
            let available =
                self.combined_type_argument_bindings(&instantiated, outer_type_arguments);
            let argument = if let Some(argument) = explicit_arguments.get(index).copied() {
                self.instantiated_type_argument_from_type_node(
                    &parameter.name,
                    argument,
                    scope,
                    visiting,
                    &available,
                )
            } else if let Some(argument_text) = explicit_argument_texts.get(index) {
                self.parse_instantiated_type_argument_text(
                    &parameter.name,
                    argument_text,
                    scope,
                    visiting,
                    &available,
                )
            } else {
                self.fallback_type_argument(
                    parameter,
                    visiting,
                    &instantiated,
                    outer_type_arguments,
                )
            };
            instantiated.push(argument);
        }
        instantiated
    }

    fn instantiated_type_arguments_from_inferred_types(
        &self,
        parameters: &[GenericTypeParameter],
        inferred: &[Option<InstantiatedTypeArgument>],
    ) -> Vec<InstantiatedTypeArgument> {
        let mut visiting = BTreeSet::new();
        let mut resolved = Vec::with_capacity(parameters.len());
        for (index, parameter) in parameters.iter().enumerate() {
            let argument = inferred
                .get(index)
                .and_then(|argument| argument.as_ref())
                .cloned()
                .map(|mut argument| {
                    argument.name = parameter.name.clone();
                    argument
                })
                .unwrap_or_else(|| {
                    self.fallback_type_argument(parameter, &mut visiting, &resolved, &[])
                });
            resolved.push(argument);
        }
        resolved
    }

    fn generic_class_bindings_for_new_expression(
        &self,
        constructor: &GreenNode,
        arguments: &[&GreenNode],
        explicit_type_argument_nodes: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<(SymbolId, Vec<InstantiatedTypeArgument>)> {
        let symbol = self.constructor_target_symbol_in_env(constructor, scope, env)?;
        let parameters = self.symbol_type_parameters(symbol);
        if parameters.is_empty() {
            return Some((symbol, Vec::new()));
        }
        let record = self.construct_signature_for_target(
            constructor,
            arguments,
            explicit_type_arguments,
            scope,
            env,
        )?;
        let inferred = self.infer_type_arguments_for_signature(
            &record.signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
        );
        let mut instantiated =
            self.instantiated_type_arguments_from_inferred_types(&parameters, &inferred);
        if !explicit_type_arguments.is_empty() {
            let mut visiting = BTreeSet::new();
            for (index, explicit) in explicit_type_arguments
                .iter()
                .enumerate()
                .take(parameters.len())
            {
                instantiated[index] =
                    if let Some(argument) = explicit_type_argument_nodes.get(index).copied() {
                        self.instantiated_type_argument_from_type_node(
                            &parameters[index].name,
                            argument,
                            scope,
                            &mut visiting,
                            &[],
                        )
                    } else {
                        self.parse_instantiated_type_argument_text(
                            &parameters[index].name,
                            explicit,
                            scope,
                            &mut visiting,
                            &[],
                        )
                    };
            }
        }
        Some((symbol, instantiated))
    }

    fn extract_signature_type_in_scope_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> SignatureType {
        let Some(annotation) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
        else {
            return SignatureType::concrete(CheckedType::Unknown);
        };
        let Some(ty) = direct_child_nodes(annotation).next() else {
            return SignatureType::concrete(CheckedType::Unknown);
        };
        self.parse_signature_type_node_with_receiver_type_parameters(
            ty,
            scope,
            receiver_type_parameters,
            local_type_parameters,
        )
    }

    fn parse_signature_type_node_with_receiver_type_parameters(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> SignatureType {
        match node.kind() {
            SyntaxNodeKind::TypeReference => {
                let Some(type_name) = direct_child_nodes(node).next() else {
                    return SignatureType::concrete(CheckedType::Unknown);
                };
                let Some(text) = self.source.text_for_span(type_name.span()) else {
                    return SignatureType::concrete(CheckedType::Unknown);
                };
                if let Some(index) = self.signature_type_parameter_index(
                    text.trim(),
                    receiver_type_parameters,
                    local_type_parameters,
                ) {
                    return SignatureType::TypeParameter(index);
                }
                let mut visiting = BTreeSet::new();
                SignatureType::concrete(
                    self.resolve_symbol_type_reference_with_bindings(
                        node,
                        scope,
                        &mut visiting,
                        &[],
                    )
                    .unwrap_or_else(|| self.parse_type_reference(node)),
                )
            }
            SyntaxNodeKind::UnionType => SignatureType::Union(
                direct_child_nodes(node)
                    .map(|child| {
                        self.parse_signature_type_node_with_receiver_type_parameters(
                            child,
                            scope,
                            receiver_type_parameters,
                            local_type_parameters,
                        )
                    })
                    .collect(),
            ),
            SyntaxNodeKind::IntersectionType => SignatureType::Intersection(
                direct_child_nodes(node)
                    .map(|child| {
                        self.parse_signature_type_node_with_receiver_type_parameters(
                            child,
                            scope,
                            receiver_type_parameters,
                            local_type_parameters,
                        )
                    })
                    .collect(),
            ),
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.parse_signature_type_node_with_receiver_type_parameters(
                        child,
                        scope,
                        receiver_type_parameters,
                        local_type_parameters,
                    )
                })
                .unwrap_or_else(|| SignatureType::concrete(CheckedType::Unknown)),
            _ => {
                let mut visiting = BTreeSet::new();
                SignatureType::concrete(self.parse_type_node_with_symbols(
                    node,
                    scope,
                    &mut visiting,
                ))
            }
        }
    }

    fn combined_signature_type_parameters(
        &self,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> Vec<GenericTypeParameter> {
        let mut type_parameters = receiver_type_parameters.to_vec();
        type_parameters.extend_from_slice(local_type_parameters);
        type_parameters
    }

    fn signature_type_parameter_index(
        &self,
        name: &str,
        receiver_type_parameters: &[GenericTypeParameter],
        local_type_parameters: &[GenericTypeParameter],
    ) -> Option<usize> {
        local_type_parameters
            .iter()
            .position(|parameter| parameter.name == name)
            .map(|index| receiver_type_parameters.len() + index)
            .or_else(|| {
                receiver_type_parameters
                    .iter()
                    .position(|parameter| parameter.name == name)
            })
    }

    fn callable_records_for_kind<'b>(
        &self,
        records: &'b [CallableSignatureRecord],
        kind: CallableSignatureKind,
    ) -> (Vec<&'b CallableSignatureRecord>, bool) {
        let kind_records: Vec<&CallableSignatureRecord> = records
            .iter()
            .filter(|record| record.signature.kind == kind)
            .collect();
        if kind_records.is_empty() {
            return (Vec::new(), false);
        }
        let overload_surface = kind_records.len() > 1;
        let has_overload_declarations = kind_records.iter().any(|record| !record.has_body);
        let has_implementation = kind_records.iter().any(|record| record.has_body);
        let visible = if has_overload_declarations && has_implementation {
            kind_records
                .into_iter()
                .filter(|record| !record.has_body)
                .collect()
        } else {
            kind_records
        };
        (visible, overload_surface)
    }

    fn infer_type_arguments_for_signature(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Vec<Option<InstantiatedTypeArgument>> {
        self.infer_type_arguments_for_signature_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            None,
        )
    }

    fn infer_type_arguments_for_signature_with_receiver_shape(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Vec<Option<InstantiatedTypeArgument>> {
        let mut inferred = self.receiver_seeded_type_arguments(signature, receiver_shape);
        if arguments
            .iter()
            .any(|argument| argument.kind() == SyntaxNodeKind::SpreadElement)
        {
            return inferred;
        }
        for (index, argument) in arguments.iter().enumerate() {
            let Some(parameter) = signature.parameter_for_argument(index) else {
                break;
            };
            let argument_binding =
                self.instantiated_type_argument_for_expression(argument, scope, env);
            parameter
                .ty
                .infer_from_argument(&argument_binding, &mut inferred);
        }
        if !explicit_type_arguments.is_empty() {
            let outer_type_arguments =
                self.receiver_outer_type_arguments_for_signature(signature, receiver_shape);
            let mut visiting = BTreeSet::new();
            for (offset, explicit) in explicit_type_arguments.iter().enumerate() {
                let index = signature.receiver_type_parameter_count + offset;
                let Some(parameter) = signature.type_parameters.get(index) else {
                    break;
                };
                let instantiated = self.parse_instantiated_type_argument_text(
                    &parameter.name,
                    explicit,
                    scope,
                    &mut visiting,
                    &outer_type_arguments,
                );
                if let Some(slot) = inferred.get_mut(index) {
                    *slot = Some(instantiated);
                }
            }
        }
        inferred
    }

    fn instantiated_type_arguments_for_signature_with_receiver_shape(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Vec<InstantiatedTypeArgument> {
        let inferred = self.infer_type_arguments_for_signature_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
        self.instantiated_type_arguments_from_inferred_types(&signature.type_parameters, &inferred)
    }

    fn signature_constraints_satisfied(
        &self,
        signature: &CallableSignature,
        resolved_type_arguments: &[InstantiatedTypeArgument],
    ) -> bool {
        let mut visiting = BTreeSet::new();
        let mut resolved_prefix = Vec::new();
        for (index, parameter) in signature.type_parameters.iter().enumerate() {
            let Some(inferred_type) = resolved_type_arguments
                .get(index)
                .map(|argument| argument.ty)
            else {
                continue;
            };
            if let Some(constraint) = &parameter.constraint {
                let constraint_type = self
                    .parse_instantiated_type_argument_text(
                        &parameter.name,
                        &constraint.text,
                        constraint.scope,
                        &mut visiting,
                        &resolved_prefix,
                    )
                    .ty;
                if !self.types_are_compatible(constraint_type, inferred_type) {
                    return false;
                }
            }
            resolved_prefix.push(resolved_type_arguments[index].clone());
        }
        true
    }

    fn argument_index_for_type_parameter(
        &self,
        signature: &CallableSignature,
        type_parameter_index: usize,
        argument_count: usize,
    ) -> Option<usize> {
        for index in 0..argument_count {
            let parameter = signature.parameter_for_argument(index)?;
            if parameter.ty.references_type_parameter(type_parameter_index) {
                return Some(index);
            }
        }
        None
    }

    fn receiver_outer_type_arguments_for_signature(
        &self,
        signature: &CallableSignature,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Vec<InstantiatedTypeArgument> {
        let Some(receiver_shape) = receiver_shape else {
            return Vec::new();
        };
        let mut visiting = BTreeSet::new();
        let mut resolved = Vec::with_capacity(signature.receiver_type_parameter_count);
        for parameter in signature
            .type_parameters
            .iter()
            .take(signature.receiver_type_parameter_count)
        {
            let argument = receiver_shape
                .type_arguments
                .iter()
                .find(|binding| binding.name == parameter.name)
                .map(|binding| {
                    InstantiatedTypeArgument::from_parts(
                        binding.name.clone(),
                        binding.ty,
                        binding.shape.clone(),
                        binding.receiver_shape.clone(),
                        IndexedAccessSelection::from_checked_type(binding.ty),
                        Vec::new(),
                    )
                })
                .unwrap_or_else(|| {
                    self.fallback_type_argument(parameter, &mut visiting, &resolved, &[])
                });
            resolved.push(argument);
        }
        resolved
    }

    fn explicit_type_argument_count_mismatch(
        &self,
        signature: &CallableSignature,
        explicit_type_arguments: &[String],
    ) -> Option<(usize, usize, usize)> {
        if explicit_type_arguments.is_empty() {
            return None;
        }
        let min_expected = signature.required_explicit_type_argument_count();
        let max_expected = signature
            .type_parameters
            .len()
            .saturating_sub(signature.receiver_type_parameter_count);
        let actual = explicit_type_arguments.len();
        (actual < min_expected || actual > max_expected).then_some((
            min_expected,
            max_expected,
            actual,
        ))
    }

    fn resolved_signature_for_invocation(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> ResolvedCallableSignature {
        self.resolved_signature_for_invocation_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            None,
        )
    }

    fn resolved_signature_for_invocation_with_receiver_shape(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> ResolvedCallableSignature {
        let inferred = self.infer_type_arguments_for_signature_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
        let resolved_type_arguments = self
            .instantiated_type_arguments_from_inferred_types(&signature.type_parameters, &inferred);
        signature.instantiate(&resolved_type_arguments)
    }

    fn instantiated_call_return_shapes(
        &self,
        record: &CallableSignatureRecord,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Option<(PatternBindingShape, ExactReceiverBindingShape)> {
        let Some(return_type_node) = record.return_type_node.as_ref() else {
            if let Some(return_type_text) = record.portable_return_type_text.as_deref() {
                let instantiated = self.instantiated_type_arguments_for_signature_with_receiver_shape(
                    &record.signature,
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                    receiver_shape,
                );
                let mut visiting = BTreeSet::new();
                let shape = self.binding_shape_from_type_text_with_bindings(
                    return_type_text,
                    record.return_type_scope,
                    &mut visiting,
                    &instantiated,
                );
                let mut visiting = BTreeSet::new();
                let receiver_shape = self.receiver_binding_shape_from_type_text_with_bindings(
                    return_type_text,
                    record.return_type_scope,
                    &mut visiting,
                    &instantiated,
                );
                return Some((shape, receiver_shape));
            }
            let shape = record.portable_return_shape.clone()?;
            let receiver_shape = record
                .portable_return_receiver_shape
                .clone()
                .unwrap_or_else(ExactReceiverBindingShape::unknown);
            return Some((shape, receiver_shape));
        };
        let instantiated = self.instantiated_type_arguments_for_signature_with_receiver_shape(
            &record.signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
        let mut visiting = BTreeSet::new();
        let shape = self.binding_shape_from_type_node_with_bindings(
            return_type_node,
            record.return_type_scope,
            &mut visiting,
            &instantiated,
        );
        let mut visiting = BTreeSet::new();
        let receiver_shape = self.receiver_binding_shape_from_type_node_with_bindings(
            return_type_node,
            record.return_type_scope,
            &mut visiting,
            &instantiated,
        );
        Some((shape, receiver_shape))
    }

    fn invocation_argument_types(
        &self,
        arguments: &[&GreenNode],
        scope: ScopeId,
        env: &Environment,
    ) -> Vec<CheckedType> {
        arguments
            .iter()
            .map(|argument| self.infer_expression_type(argument, scope, env))
            .collect()
    }

    fn analyze_invocation_candidate_with_receiver_shape(
        &self,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> InvocationCandidateAnalysis {
        let inferred = self.infer_type_arguments_for_signature_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
        let resolved_type_arguments = self
            .instantiated_type_arguments_from_inferred_types(&signature.type_parameters, &inferred);
        let resolved = signature.instantiate(&resolved_type_arguments);
        let mut mismatch_score = OverloadMismatchScore {
            explicit_type_argument_mismatches: usize::from(
                self.explicit_type_argument_count_mismatch(signature, explicit_type_arguments)
                    .is_some(),
            ),
            ..OverloadMismatchScore::default()
        };
        let required = resolved.required_parameter_count();
        mismatch_score.missing_arguments = required.saturating_sub(arguments.len());
        if !resolved.accepts_extra_arguments() && arguments.len() > resolved.parameters.len() {
            mismatch_score.extra_arguments = arguments.len() - resolved.parameters.len();
        }
        let mut visiting = BTreeSet::new();
        let mut resolved_prefix = Vec::new();
        for (index, type_parameter) in signature.type_parameters.iter().enumerate() {
            let Some(inferred_type) = resolved_type_arguments
                .get(index)
                .map(|argument| argument.ty)
            else {
                continue;
            };
            if let Some(constraint) = &type_parameter.constraint {
                let constraint_type = self
                    .parse_instantiated_type_argument_text(
                        &type_parameter.name,
                        &constraint.text,
                        constraint.scope,
                        &mut visiting,
                        &resolved_prefix,
                    )
                    .ty;
                if !self.types_are_compatible(constraint_type, inferred_type) {
                    mismatch_score.constraint_violations += 1;
                }
            }
            resolved_prefix.push(resolved_type_arguments[index].clone());
        }
        mismatch_score.incompatible_arguments = arguments
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                let Some(parameter) = resolved.parameter_for_argument(*index) else {
                    return false;
                };
                !matches!(parameter.ty, CheckedType::Unknown)
                    && !self.types_are_compatible(
                        parameter.ty,
                        self.infer_expression_type(arguments[*index], scope, env),
                    )
            })
            .count();
        InvocationCandidateAnalysis {
            exact_arity: !resolved.accepts_extra_arguments()
                && arguments.len() == resolved.parameters.len(),
            accepts_extra_arguments: resolved.accepts_extra_arguments(),
            unused_optional_parameters: resolved.parameters.len().saturating_sub(arguments.len()),
            local_type_parameter_count: signature
                .type_parameters
                .len()
                .saturating_sub(signature.receiver_type_parameter_count),
            unknown_parameter_count: resolved
                .parameters
                .iter()
                .filter(|parameter| matches!(parameter.ty, CheckedType::Unknown))
                .count(),
            resolved,
            mismatch_score,
        }
    }

    fn compare_candidate_parameter_specificity(
        &self,
        left: &ResolvedCallableSignature,
        right: &ResolvedCallableSignature,
        argument_types: &[CheckedType],
    ) -> Ordering {
        let mut left_wins = 0usize;
        let mut right_wins = 0usize;
        for index in 0..argument_types.len() {
            let Some(left_parameter) = left.parameter_for_argument(index) else {
                continue;
            };
            let Some(right_parameter) = right.parameter_for_argument(index) else {
                continue;
            };
            if left_parameter.ty == right_parameter.ty {
                continue;
            }
            let left_more_specific = left_parameter.ty.is_assignable_to(right_parameter.ty)
                && !right_parameter.ty.is_assignable_to(left_parameter.ty);
            let right_more_specific = right_parameter.ty.is_assignable_to(left_parameter.ty)
                && !left_parameter.ty.is_assignable_to(right_parameter.ty);
            if left_more_specific {
                left_wins += 1;
            } else if right_more_specific {
                right_wins += 1;
            }
        }
        match (left_wins, right_wins) {
            (0, 0) => Ordering::Equal,
            (_, 0) => Ordering::Greater,
            (0, _) => Ordering::Less,
            _ => left_wins.cmp(&right_wins),
        }
    }

    fn prefers_applicable_candidate(
        &self,
        candidate: &InvocationCandidateAnalysis,
        incumbent: &InvocationCandidateAnalysis,
        argument_types: &[CheckedType],
    ) -> bool {
        if candidate.exact_arity != incumbent.exact_arity {
            return candidate.exact_arity;
        }
        if candidate.accepts_extra_arguments != incumbent.accepts_extra_arguments {
            return !candidate.accepts_extra_arguments;
        }
        if candidate.unused_optional_parameters != incumbent.unused_optional_parameters {
            return candidate.unused_optional_parameters < incumbent.unused_optional_parameters;
        }
        match self.compare_candidate_parameter_specificity(
            &candidate.resolved,
            &incumbent.resolved,
            argument_types,
        ) {
            Ordering::Greater => return true,
            Ordering::Less => return false,
            Ordering::Equal => {}
        }
        if candidate.local_type_parameter_count != incumbent.local_type_parameter_count {
            return candidate.local_type_parameter_count < incumbent.local_type_parameter_count;
        }
        if candidate.unknown_parameter_count != incumbent.unknown_parameter_count {
            return candidate.unknown_parameter_count < incumbent.unknown_parameter_count;
        }
        false
    }

    fn best_failed_invocation_candidate_with_receiver_shape<'b>(
        &self,
        records: &'b [&CallableSignatureRecord],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Option<&'b CallableSignatureRecord> {
        let argument_types = self.invocation_argument_types(arguments, scope, env);
        let mut best: Option<(&CallableSignatureRecord, InvocationCandidateAnalysis)> = None;
        for record in records {
            let analysis = self.analyze_invocation_candidate_with_receiver_shape(
                &record.signature,
                arguments,
                explicit_type_arguments,
                scope,
                env,
                receiver_shape,
            );
            if analysis.is_applicable() {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((_, best_analysis)) => {
                    analysis.mismatch_score < best_analysis.mismatch_score
                        || (analysis.mismatch_score == best_analysis.mismatch_score
                            && self.prefers_applicable_candidate(
                                &analysis,
                                best_analysis,
                                &argument_types,
                            ))
                }
            };
            if replace {
                best = Some((record, analysis));
            }
        }
        best.map(|(record, _)| record)
    }

    fn select_applicable_signature<'b>(
        &self,
        records: &'b [&CallableSignatureRecord],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<&'b CallableSignatureRecord> {
        self.select_applicable_signature_with_receiver_shape(
            records,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            None,
        )
    }

    fn select_applicable_signature_with_receiver_shape<'b>(
        &self,
        records: &'b [&CallableSignatureRecord],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Option<&'b CallableSignatureRecord> {
        let argument_types = self.invocation_argument_types(arguments, scope, env);
        let mut best: Option<(&CallableSignatureRecord, InvocationCandidateAnalysis)> = None;
        for record in records {
            let analysis = self.analyze_invocation_candidate_with_receiver_shape(
                &record.signature,
                arguments,
                explicit_type_arguments,
                scope,
                env,
                receiver_shape,
            );
            if !analysis.is_applicable() {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((_, best_analysis)) => {
                    self.prefers_applicable_candidate(&analysis, best_analysis, &argument_types)
                }
            };
            if replace {
                best = Some((record, analysis));
            }
        }
        best.map(|(record, _)| record)
    }

    fn receiver_seeded_type_arguments(
        &self,
        signature: &CallableSignature,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Vec<Option<InstantiatedTypeArgument>> {
        let mut inferred = vec![None; signature.type_parameters.len()];
        let Some(receiver_shape) = receiver_shape else {
            return inferred;
        };
        for (index, parameter) in signature
            .type_parameters
            .iter()
            .enumerate()
            .take(signature.receiver_type_parameter_count)
        {
            if let Some(binding) = receiver_shape
                .type_arguments
                .iter()
                .find(|binding| binding.name == parameter.name)
            {
                inferred[index] = Some(InstantiatedTypeArgument::from_parts(
                    binding.name.clone(),
                    binding.ty,
                    binding.shape.clone(),
                    binding.receiver_shape.clone(),
                    IndexedAccessSelection::from_checked_type(binding.ty),
                    Vec::new(),
                ));
            }
        }
        inferred
    }

    fn instantiated_type_argument_for_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> InstantiatedTypeArgument {
        let shape = self.binding_shape_from_expression(node, scope, env);
        let ty = shape.ty();
        InstantiatedTypeArgument::from_parts(
            String::new(),
            ty,
            shape,
            self.receiver_binding_shape_from_expression_in_env(node, scope, Some(env)),
            IndexedAccessSelection::from_checked_type(ty),
            Vec::new(),
        )
    }

    fn analyze_assignment_expression(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        let Some((lhs, operator, rhs)) = assignment_parts(node) else {
            for child in direct_child_nodes(node) {
                self.analyze_expression(child, scope, env);
            }
            return;
        };
        let lhs_state = self.analyze_expression_completion(lhs, scope, env.clone());
        *env = lhs_state.env;
        if !lhs_state.reachable {
            return;
        }
        let target = self.flow_target_for_expression(lhs, scope);
        match operator.kind {
            TokenKind::AmpersandAmpersandEquals => {
                if target.is_none() {
                    let rhs_state = self.analyze_expression_completion(rhs, scope, env.clone());
                    *env = rhs_state.env;
                    return;
                }
                let evaluated_lhs_env = env.clone();
                let skip_env = self.narrow_condition(lhs, scope, &evaluated_lhs_env, false);
                let rhs_env = self
                    .narrow_condition(lhs, scope, &evaluated_lhs_env, true)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        if !rhs_state.reachable {
                            return None;
                        }
                        let mut rhs_env = rhs_state.env;
                        let rhs_shape = self.binding_shape_from_expression(rhs, scope, &rhs_env);
                        let rhs_receiver_shape = self
                            .receiver_binding_shape_from_expression_in_env(
                                rhs,
                                scope,
                                Some(&rhs_env),
                            );
                        let rhs_call_target =
                            self.exact_local_call_target_symbol_for_evidence(rhs, scope, &rhs_env);
                        let rhs_is_proxy_tainted =
                            self.expression_is_proxy_tainted(rhs, scope, &rhs_env);
                        self.assign_binding_target_from_shape(
                            lhs,
                            rhs_shape,
                            rhs_receiver_shape,
                            Some(rhs.span()),
                            scope,
                            &mut rhs_env,
                            "assigned value",
                            rhs_call_target,
                            rhs_is_proxy_tainted,
                        );
                        Some(rhs_env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            TokenKind::BarBarEquals => {
                if target.is_none() {
                    let rhs_state = self.analyze_expression_completion(rhs, scope, env.clone());
                    *env = rhs_state.env;
                    return;
                }
                let evaluated_lhs_env = env.clone();
                let skip_env = self.narrow_condition(lhs, scope, &evaluated_lhs_env, true);
                let rhs_env = self
                    .narrow_condition(lhs, scope, &evaluated_lhs_env, false)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        if !rhs_state.reachable {
                            return None;
                        }
                        let mut rhs_env = rhs_state.env;
                        let rhs_shape = self.binding_shape_from_expression(rhs, scope, &rhs_env);
                        let rhs_receiver_shape = self
                            .receiver_binding_shape_from_expression_in_env(
                                rhs,
                                scope,
                                Some(&rhs_env),
                            );
                        let rhs_call_target =
                            self.exact_local_call_target_symbol_for_evidence(rhs, scope, &rhs_env);
                        let rhs_is_proxy_tainted =
                            self.expression_is_proxy_tainted(rhs, scope, &rhs_env);
                        self.assign_binding_target_from_shape(
                            lhs,
                            rhs_shape,
                            rhs_receiver_shape,
                            Some(rhs.span()),
                            scope,
                            &mut rhs_env,
                            "assigned value",
                            rhs_call_target,
                            rhs_is_proxy_tainted,
                        );
                        Some(rhs_env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            TokenKind::QuestionQuestionEquals => {
                if target.is_none() {
                    let rhs_state = self.analyze_expression_completion(rhs, scope, env.clone());
                    *env = rhs_state.env;
                    return;
                }
                let evaluated_lhs_env = env.clone();
                let skip_env =
                    self.narrow_nullish_expression(lhs, scope, &evaluated_lhs_env, false);
                let rhs_env = self
                    .narrow_nullish_expression(lhs, scope, &evaluated_lhs_env, true)
                    .and_then(|rhs_env| {
                        let rhs_state = self.analyze_expression_completion(rhs, scope, rhs_env);
                        if !rhs_state.reachable {
                            return None;
                        }
                        let mut rhs_env = rhs_state.env;
                        let rhs_shape = self.binding_shape_from_expression(rhs, scope, &rhs_env);
                        let rhs_receiver_shape = self
                            .receiver_binding_shape_from_expression_in_env(
                                rhs,
                                scope,
                                Some(&rhs_env),
                            );
                        let rhs_call_target =
                            self.exact_local_call_target_symbol_for_evidence(rhs, scope, &rhs_env);
                        let rhs_is_proxy_tainted =
                            self.expression_is_proxy_tainted(rhs, scope, &rhs_env);
                        self.assign_binding_target_from_shape(
                            lhs,
                            rhs_shape,
                            rhs_receiver_shape,
                            Some(rhs.span()),
                            scope,
                            &mut rhs_env,
                            "assigned value",
                            rhs_call_target,
                            rhs_is_proxy_tainted,
                        );
                        Some(rhs_env)
                    });
                *env = self.join_short_circuit_envs(evaluated_lhs_env, skip_env, rhs_env);
            }
            TokenKind::Equals => {
                let rhs_state = self.analyze_expression_completion(rhs, scope, env.clone());
                *env = rhs_state.env;
                if !rhs_state.reachable {
                    return;
                }
                if target.is_some()
                    || matches!(
                        transparent_expression_root(lhs).kind(),
                        SyntaxNodeKind::ObjectExpression | SyntaxNodeKind::ArrayExpression
                    )
                {
                    let rhs_is_proxy_tainted = self.expression_is_proxy_tainted(rhs, scope, env);
                    let rhs_shape = self.binding_shape_from_expression(rhs, scope, env);
                    let rhs_receiver_shape =
                        self.receiver_binding_shape_from_expression_in_env(rhs, scope, Some(env));
                    let rhs_call_target =
                        self.exact_local_call_target_symbol_for_evidence(rhs, scope, env);
                    let rhs_receiver = self.exact_receiver_evidence(rhs, scope, env);
                    if rhs_receiver_shape.exact_symbol.is_some() {
                        self.record_assignment_target_slot_evidence_from_shape(
                            transparent_expression_root(lhs),
                            &rhs_receiver_shape,
                            rhs_receiver.and_then(|receiver| receiver.symbol),
                            scope,
                            env,
                        );
                    }
                    self.assign_binding_target_from_shape(
                        lhs,
                        rhs_shape,
                        rhs_receiver_shape,
                        Some(rhs.span()),
                        scope,
                        env,
                        "assigned value",
                        rhs_call_target,
                        rhs_is_proxy_tainted,
                    );
                }
            }
            kind if kind.is_assignment_operator() => {
                let rhs_state = self.analyze_expression_completion(rhs, scope, env.clone());
                *env = rhs_state.env;
                if !rhs_state.reachable {
                    return;
                }
                if target.is_some() {
                    let lhs_type = self.infer_expression_type(lhs, scope, env);
                    let rhs_type = self.infer_expression_type(rhs, scope, env);
                    let assigned_type = compound_assignment_result_type(lhs_type, rhs_type, kind);
                    self.assign_binding_target_from_shape(
                        lhs,
                        PatternBindingShape::from_type(assigned_type),
                        ExactReceiverBindingShape::unknown(),
                        Some(node.span()),
                        scope,
                        env,
                        "assigned value",
                        None,
                        false,
                    );
                }
            }
            _ => {
                self.analyze_expression(rhs, scope, env);
            }
        }
    }

    fn analyze_update_expression(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        let Some((operand, _operator)) = update_expression_parts(node) else {
            for child in direct_child_nodes(node) {
                self.analyze_expression(child, scope, env);
            }
            return;
        };
        self.analyze_expression(operand, scope, env);
        if self.flow_target_for_expression(operand, scope).is_some() {
            self.assign_binding_target_from_shape(
                operand,
                PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::NUMBER)),
                ExactReceiverBindingShape::unknown(),
                Some(node.span()),
                scope,
                env,
                "updated value",
                None,
                false,
            );
        }
    }

    fn expression_is_proxy_tainted(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> bool {
        if let Some(child) = transparent_expression_child(node) {
            return self.expression_is_proxy_tainted(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => self
                .identifier_symbol(node, scope)
                .map(|symbol| env.symbol_is_proxied(symbol))
                .unwrap_or(false),
            SyntaxNodeKind::NewExpression => {
                let Some((constructor, _)) = new_parts(node) else {
                    return false;
                };
                let constructor = transparent_expression_root(constructor);
                identifier_text(self.source, constructor).as_deref() == Some("Proxy")
                    && self.identifier_symbol(constructor, scope).is_none()
            }
            _ => false,
        }
    }

    fn analyze_function_like(
        &mut self,
        node: &GreenNode,
        parent_scope: ScopeId,
        env: &Environment,
    ) {
        let Some(scope) = self.find_child_scope(parent_scope, ScopeKind::Function, node.span())
        else {
            return;
        };
        let declared_return_type = self.extract_declared_type(node);
        self.return_type_stack.push(declared_return_type);
        let env = self.seed_scope(scope, env.clone());
        self.record_parameter_binding_slot_evidence(node, scope, &env);
        let mut state = FlowState::reachable(env);
        let mut saw_block_body = false;
        for child in direct_child_nodes(node) {
            match child.kind() {
                SyntaxNodeKind::BlockStatement => {
                    saw_block_body = true;
                    state =
                        self.analyze_sequence(direct_child_nodes(child).collect(), scope, state);
                }
                SyntaxNodeKind::ParameterList
                | SyntaxNodeKind::BindingIdentifier
                | SyntaxNodeKind::TypeParameterList
                | SyntaxNodeKind::TypeAnnotation => {}
                _ => {
                    let expression_state =
                        self.analyze_expression_completion(child, scope, state.env);
                    if node.kind() == SyntaxNodeKind::ArrowFunctionExpression {
                        let return_type =
                            self.infer_expression_type(child, scope, &expression_state.env);
                        self.check_return_type(child.span(), return_type);
                    }
                    state = expression_state;
                }
            }
        }
        if saw_block_body
            && state.reachable
            && !self.return_type_allows_fallthrough(declared_return_type)
        {
            self.checked.diagnostics.push(CheckDiagnostic {
                span: last_significant_span(node).unwrap_or_else(|| node.span()),
                message: format!(
                    "function may complete without returning a value assignable to declared return type `{declared_return_type}`"
                ),
            });
        }
        self.return_type_stack.pop();
    }

    fn record_parameter_binding_slot_evidence(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) {
        let Some(parameters) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::ParameterList)
        else {
            return;
        };
        for parameter in direct_child_nodes(parameters) {
            if parameter.kind() != SyntaxNodeKind::Parameter {
                continue;
            }
            let Some(target) = direct_child_nodes(parameter).find(is_binding_target_kind) else {
                continue;
            };
            if target.kind() == SyntaxNodeKind::BindingIdentifier {
                continue;
            }
            let receiver_shape = self.receiver_binding_shape_from_annotation(parameter, scope);
            self.record_binding_target_slot_evidence_from_shape(
                target,
                &receiver_shape,
                None,
                scope,
                env,
            );
        }
    }

    fn analyze_class_like(&mut self, node: &GreenNode, parent_scope: ScopeId, env: &Environment) {
        let Some(scope) = self.find_child_scope(parent_scope, ScopeKind::Class, node.span()) else {
            return;
        };
        let mut env = self.seed_scope(scope, env.clone());
        for child in direct_child_nodes(node) {
            self.analyze_expression(child, scope, &mut env);
        }
    }

    fn narrow_condition(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
        assume_true: bool,
    ) -> Option<Environment> {
        if let Some(target) = self.flow_target_for_expression(node, scope) {
            let current = self.current_target_type(env, &target);
            let refined = if assume_true {
                current.truthy()
            } else {
                current.falsy()
            };
            return self.refine_target(env, target, refined);
        }
        match node.kind() {
            SyntaxNodeKind::ParenthesizedExpression | SyntaxNodeKind::NonNullExpression => {
                direct_child_nodes(node)
                    .next()
                    .and_then(|child| self.narrow_condition(child, scope, env, assume_true))
                    .or_else(|| Some(env.clone()))
            }
            SyntaxNodeKind::UnaryExpression => {
                let operator = first_direct_significant_token(node).map(|token| token.kind);
                if operator == Some(TokenKind::Bang) {
                    let child = direct_child_nodes(node).next()?;
                    self.narrow_condition(child, scope, env, !assume_true)
                } else {
                    Some(env.clone())
                }
            }
            SyntaxNodeKind::BinaryExpression => {
                self.narrow_binary_condition(node, scope, env, assume_true)
            }
            SyntaxNodeKind::CallExpression => {
                self.narrow_predicate_call_condition(node, scope, env, assume_true)
            }
            _ => Some(env.clone()),
        }
    }

    fn narrow_nullish_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
        assume_nullish: bool,
    ) -> Option<Environment> {
        match node.kind() {
            SyntaxNodeKind::ParenthesizedExpression
            | SyntaxNodeKind::AsExpression
            | SyntaxNodeKind::SatisfiesExpression => direct_child_nodes(node)
                .next()
                .and_then(|child| self.narrow_nullish_expression(child, scope, env, assume_nullish))
                .or_else(|| Some(env.clone())),
            SyntaxNodeKind::NonNullExpression => {
                if assume_nullish {
                    None
                } else {
                    Some(env.clone())
                }
            }
            _ => {
                if let Some(target) = self.flow_target_for_expression(node, scope) {
                    self.refine_nullish_target(
                        env,
                        target,
                        NullishComparison::Nullish,
                        assume_nullish,
                    )
                } else {
                    Some(env.clone())
                }
            }
        }
    }

    fn narrow_binary_condition(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
        assume_true: bool,
    ) -> Option<Environment> {
        let (lhs, operator, rhs) = binary_parts(node)?;
        match operator.kind {
            TokenKind::AmpersandAmpersand => {
                if assume_true {
                    let lhs_true = self.narrow_condition(lhs, scope, env, true)?;
                    self.narrow_condition(rhs, scope, &lhs_true, true)
                } else {
                    let lhs_false = self.narrow_condition(lhs, scope, env, false);
                    let rhs_false = self
                        .narrow_condition(lhs, scope, env, true)
                        .and_then(|lhs_true| self.narrow_condition(rhs, scope, &lhs_true, false));
                    self.join_optional_env(lhs_false, rhs_false)
                }
            }
            TokenKind::BarBar => {
                if assume_true {
                    let lhs_true = self.narrow_condition(lhs, scope, env, true);
                    let rhs_true = self
                        .narrow_condition(lhs, scope, env, false)
                        .and_then(|lhs_false| self.narrow_condition(rhs, scope, &lhs_false, true));
                    self.join_optional_env(lhs_true, rhs_true)
                } else {
                    let lhs_false = self.narrow_condition(lhs, scope, env, false)?;
                    self.narrow_condition(rhs, scope, &lhs_false, false)
                }
            }
            TokenKind::EqualsEquals
            | TokenKind::EqualsEqualsEquals
            | TokenKind::BangEquals
            | TokenKind::BangEqualsEquals => {
                let equality = matches!(
                    operator.kind,
                    TokenKind::EqualsEquals | TokenKind::EqualsEqualsEquals
                ) == assume_true;
                if let Some((target, comparison)) =
                    self.nullish_comparison(lhs, rhs, scope, operator.kind)
                {
                    return self.refine_nullish_target(env, target, comparison, equality);
                }
                if let Some((target, tag)) = self.typeof_comparison(lhs, rhs, scope) {
                    let current = self.current_target_type(env, &target);
                    let refined = if equality {
                        current.intersect(CheckedType::Known(tag.as_types()))
                    } else {
                        current.exclude(tag.as_types())
                    };
                    return self.refine_target(env, target, refined);
                }
                if equality {
                    if let Some((target, literal_ty)) = self.literal_comparison(lhs, rhs, scope) {
                        let current = self.current_target_type(env, &target);
                        let refined =
                            self.refine_target(env, target.clone(), current.intersect(literal_ty))?;
                        if let Some((discriminator_target, literal)) =
                            self.discriminator_comparison(lhs, rhs, scope)
                            && discriminator_target == target
                        {
                            return self.refine_discriminator_target(
                                &refined,
                                &discriminator_target,
                                &literal,
                                true,
                            );
                        }
                        return Some(refined);
                    }
                    if let Some((lhs_target, rhs_target)) =
                        self.correlated_comparison_targets(lhs, rhs, scope)
                    {
                        let lhs_current = self.current_target_type(env, &lhs_target);
                        let rhs_current = self.current_target_type(env, &rhs_target);
                        let refined = lhs_current.intersect(rhs_current);
                        let env = self.refine_target(env, lhs_target.clone(), refined)?;
                        if lhs_target == rhs_target {
                            return Some(env);
                        }
                        return self.refine_target(&env, rhs_target, refined);
                    }
                }
                if let Some((target, literal)) = self.discriminator_comparison(lhs, rhs, scope) {
                    return self.refine_discriminator_target(env, &target, &literal, equality);
                }
                Some(env.clone())
            }
            TokenKind::InstanceofKeyword => {
                let target = self.comparison_target(lhs, scope)?;
                if !assume_true {
                    return Some(env.clone());
                }
                let current = self.current_target_type(env, &target);
                self.refine_target(
                    env,
                    target,
                    current.intersect(CheckedType::Known(
                        TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION),
                    )),
                )
            }
            TokenKind::InKeyword => {
                let target = self.comparison_target(rhs, scope)?;
                let current = self.current_target_type(env, &target);
                self.refine_target(
                    env,
                    target,
                    current.intersect(CheckedType::Known(
                        TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION),
                    )),
                )
            }
            _ => Some(env.clone()),
        }
    }

    fn nullish_comparison(
        &self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        scope: ScopeId,
        operator: TokenKind,
    ) -> Option<(FlowTarget, NullishComparison)> {
        let loose = matches!(operator, TokenKind::EqualsEquals | TokenKind::BangEquals);
        if let Some(target) = self.comparison_target(lhs, scope) {
            if let Some(literal) = self.nullish_literal(rhs) {
                return Some((
                    target,
                    if loose {
                        NullishComparison::Nullish
                    } else {
                        literal
                    },
                ));
            }
        }
        if let Some(target) = self.comparison_target(rhs, scope) {
            if let Some(literal) = self.nullish_literal(lhs) {
                return Some((
                    target,
                    if loose {
                        NullishComparison::Nullish
                    } else {
                        literal
                    },
                ));
            }
        }
        None
    }

    fn refine_nullish_target(
        &self,
        env: &Environment,
        target: FlowTarget,
        comparison: NullishComparison,
        equality: bool,
    ) -> Option<Environment> {
        let current = self.current_target_type(env, &target);
        let refined = match (comparison, equality) {
            (NullishComparison::Nullish, true) => {
                current.intersect(CheckedType::Known(TrackedTypeSet::nullish()))
            }
            (NullishComparison::Nullish, false) => current.remove_nullish(),
            (NullishComparison::Null, true) => {
                current.intersect(CheckedType::Known(TrackedTypeSet::NULL))
            }
            (NullishComparison::Null, false) => current.exclude(TrackedTypeSet::NULL),
            (NullishComparison::Undefined, true) => {
                current.intersect(CheckedType::Known(TrackedTypeSet::UNDEFINED))
            }
            (NullishComparison::Undefined, false) => current.exclude(TrackedTypeSet::UNDEFINED),
        };
        self.refine_target(env, target, refined)
    }

    fn typeof_comparison(
        &self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        scope: ScopeId,
    ) -> Option<(FlowTarget, TypeofTag)> {
        if let Some(target) = self.typeof_target(lhs, scope) {
            return self.typeof_tag_literal(rhs).map(|tag| (target, tag));
        }
        if let Some(target) = self.typeof_target(rhs, scope) {
            return self.typeof_tag_literal(lhs).map(|tag| (target, tag));
        }
        None
    }

    fn literal_comparison(
        &self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        scope: ScopeId,
    ) -> Option<(FlowTarget, CheckedType)> {
        if let Some(target) = self.comparison_target(lhs, scope) {
            return literal_narrowing_type(self.source, rhs).map(|ty| (target, ty));
        }
        if let Some(target) = self.comparison_target(rhs, scope) {
            return literal_narrowing_type(self.source, lhs).map(|ty| (target, ty));
        }
        None
    }

    fn discriminator_comparison(
        &self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        scope: ScopeId,
    ) -> Option<(FlowTarget, DiscriminatorLiteral)> {
        if let Some(target) = self.comparison_target(lhs, scope) {
            return self
                .discriminator_literal_for_expression(rhs)
                .map(|literal| (target, literal));
        }
        if let Some(target) = self.comparison_target(rhs, scope) {
            return self
                .discriminator_literal_for_expression(lhs)
                .map(|literal| (target, literal));
        }
        None
    }

    fn discriminator_literal_for_expression(
        &self,
        node: &GreenNode,
    ) -> Option<DiscriminatorLiteral> {
        let node = transparent_expression_root(node);
        match node.kind() {
            SyntaxNodeKind::LiteralExpression => {
                let token = first_direct_significant_token(node)?;
                if token.missing {
                    return None;
                }
                let text = token_text(self.source, token)?.trim().to_string();
                match token.kind {
                    TokenKind::StringLiteral => Some(DiscriminatorLiteral::String(
                        unquote_string_literal(&text).to_string(),
                    )),
                    TokenKind::NumericLiteral => Some(DiscriminatorLiteral::Number(text)),
                    TokenKind::TrueKeyword => Some(DiscriminatorLiteral::Boolean(true)),
                    TokenKind::FalseKeyword => Some(DiscriminatorLiteral::Boolean(false)),
                    TokenKind::NullKeyword => Some(DiscriminatorLiteral::Null),
                    _ => None,
                }
            }
            SyntaxNodeKind::IdentifierExpression => (identifier_text(self.source, node).as_deref()
                == Some("undefined"))
            .then_some(DiscriminatorLiteral::Undefined),
            _ => None,
        }
    }

    fn refine_discriminator_target(
        &self,
        env: &Environment,
        target: &FlowTarget,
        literal: &DiscriminatorLiteral,
        equality: bool,
    ) -> Option<Environment> {
        let FlowTarget::Path(path) = target else {
            return Some(env.clone());
        };
        let variants = self.discriminant_variants_for_symbol(path.root);
        if variants.is_empty() {
            return Some(env.clone());
        }
        let retained = variants
            .into_iter()
            .filter(|variant| {
                let matches = variant
                    .discriminator_paths
                    .get(&path.members)
                    .is_some_and(|candidate| candidate == literal);
                if equality { matches } else { !matches }
            })
            .collect::<Vec<_>>();
        if retained.is_empty() {
            return None;
        }

        let mut retained = retained.into_iter();
        let Some(first) = retained.next() else {
            return None;
        };
        let mut merged_type = first.ty;
        let mut merged_shape = first.shape;
        let mut merged_receiver_shape = first.receiver_shape;
        for variant in retained {
            merged_type = merged_type.join(variant.ty);
            merged_shape = merge_pattern_binding_shapes(merged_shape, variant.shape);
            merged_receiver_shape =
                merge_exact_receiver_binding_shapes(merged_receiver_shape, variant.receiver_shape);
        }

        let mut next = env.clone();
        let refined_type = self
            .current_symbol_type(env, path.root)
            .intersect(merged_type);
        next.insert_symbol(path.root, refined_type);
        next.insert_symbol_shape(
            path.root,
            self.narrow_shape_to_type(merged_shape, refined_type),
        );
        if merged_receiver_shape.is_unknown() {
            next.clear_receiver_binding_shape(path.root);
        } else {
            next.set_receiver_binding_shape(path.root, merged_receiver_shape);
        }
        Some(next)
    }

    fn discriminant_variants_for_symbol(&self, symbol: SymbolId) -> Vec<DiscriminantVariant> {
        let mut variants = Vec::new();
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let Some(node) = self.declaration_node_for_discriminator(declaration) else {
                continue;
            };
            let Some(type_node) = declared_type_node(node) else {
                continue;
            };
            let mut visiting = BTreeSet::new();
            for variant in self.discriminant_variants_from_type_node_with_bindings(
                type_node,
                declaration.scope,
                &mut visiting,
                &[],
            ) {
                push_unique_discriminant_variant(&mut variants, variant);
            }
        }
        variants
    }

    fn declaration_node_for_discriminator<'b>(
        &'b self,
        declaration: &super::binder::Declaration,
    ) -> Option<&'b GreenNode> {
        match declaration.kind {
            DeclarationKind::Var | DeclarationKind::Let | DeclarationKind::Const => {
                find_declaration_node_by_name_span(
                    self.parsed.root.as_ref(),
                    SyntaxNodeKind::VariableDeclaration,
                    declaration.name_span,
                )
            }
            DeclarationKind::Parameter => find_declaration_node_by_name_span(
                self.parsed.root.as_ref(),
                SyntaxNodeKind::Parameter,
                declaration.name_span,
            ),
            DeclarationKind::CatchParameter => find_declaration_node_by_name_span(
                self.parsed.root.as_ref(),
                SyntaxNodeKind::CatchClause,
                declaration.name_span,
            ),
            DeclarationKind::Function => self.find_named_declaration_node(
                SyntaxNodeKind::FunctionDeclaration,
                &declaration.name,
            ),
            DeclarationKind::Class | DeclarationKind::Interface | DeclarationKind::TypeAlias => {
                self.named_declaration_node_for_declaration(declaration)
            }
            _ => None,
        }
    }

    fn discriminant_variants_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<DiscriminantVariant> {
        match node.kind() {
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.discriminant_variants_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        outer_type_arguments,
                    )
                })
                .unwrap_or_default(),
            SyntaxNodeKind::UnionType => {
                let mut variants = Vec::new();
                for child in
                    direct_child_nodes(node).filter(|child| is_type_syntax_kind(child.kind()))
                {
                    for variant in self.discriminant_variants_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ) {
                        push_unique_discriminant_variant(&mut variants, variant);
                    }
                }
                variants
            }
            SyntaxNodeKind::TypeReference => {
                let mut variants = Vec::new();
                if let Some(name_node) = type_reference_name_node(node)
                    && let Some(symbol) = self.resolve_type_name_symbol(name_node, scope)
                {
                    let arguments = self.instantiated_type_arguments_from_reference(
                        node,
                        scope,
                        &self.symbol_type_parameters(symbol),
                        visiting,
                        outer_type_arguments,
                    );
                    if let Some((target, target_scope)) = self.type_alias_target_for_symbol(symbol)
                        && target.kind() == SyntaxNodeKind::UnionType
                    {
                        for child in direct_child_nodes(target)
                            .filter(|child| is_type_syntax_kind(child.kind()))
                        {
                            for variant in self.discriminant_variants_from_type_node_with_bindings(
                                child,
                                target_scope,
                                visiting,
                                &arguments,
                            ) {
                                push_unique_discriminant_variant(&mut variants, variant);
                            }
                        }
                    }
                }
                if variants.is_empty() {
                    vec![self.discriminant_variant_from_type_node_with_bindings(
                        node,
                        scope,
                        visiting,
                        outer_type_arguments,
                    )]
                } else {
                    variants
                }
            }
            _ => vec![self.discriminant_variant_from_type_node_with_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            )],
        }
    }

    fn discriminant_variant_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> DiscriminantVariant {
        DiscriminantVariant {
            ty: self.parse_type_node_with_symbols_and_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            ),
            shape: self.binding_shape_from_type_node_with_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            ),
            receiver_shape: self.receiver_binding_shape_from_type_node_with_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            ),
            discriminator_paths: self.discriminator_paths_from_type_node_with_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            ),
        }
    }

    fn discriminator_paths_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> BTreeMap<Vec<String>, DiscriminatorLiteral> {
        if let Some(literal) = discriminator_literal_from_type_node(self.source, node) {
            let mut paths = BTreeMap::new();
            paths.insert(Vec::new(), literal);
            return paths;
        }
        match node.kind() {
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.discriminator_paths_from_type_node_with_bindings(
                        child,
                        scope,
                        visiting,
                        outer_type_arguments,
                    )
                })
                .unwrap_or_default(),
            SyntaxNodeKind::IntersectionType => {
                let mut paths = BTreeMap::new();
                for child in
                    direct_child_nodes(node).filter(|child| is_type_syntax_kind(child.kind()))
                {
                    merge_discriminator_path_maps(
                        &mut paths,
                        self.discriminator_paths_from_type_node_with_bindings(
                            child,
                            scope,
                            visiting,
                            outer_type_arguments,
                        ),
                    );
                }
                paths
            }
            SyntaxNodeKind::TypeLiteral => self
                .discriminator_paths_from_type_members_with_bindings(
                    node,
                    scope,
                    visiting,
                    outer_type_arguments,
                ),
            SyntaxNodeKind::TypeReference => {
                let Some(name_node) = type_reference_name_node(node) else {
                    return BTreeMap::new();
                };
                let Some(symbol) = self.resolve_type_name_symbol(name_node, scope) else {
                    return BTreeMap::new();
                };
                let arguments = self.instantiated_type_arguments_from_reference(
                    node,
                    scope,
                    &self.symbol_type_parameters(symbol),
                    visiting,
                    outer_type_arguments,
                );
                self.discriminator_paths_for_symbol_with_bindings(symbol, visiting, &arguments)
            }
            _ => BTreeMap::new(),
        }
    }

    fn discriminator_paths_from_type_members_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> BTreeMap<Vec<String>, DiscriminatorLiteral> {
        let mut paths = BTreeMap::new();
        for member in direct_child_nodes(node) {
            let Some(name) = discriminator_member_name(self.source, member) else {
                continue;
            };
            let Some(type_node) = declared_type_node(member) else {
                continue;
            };
            let nested = self.discriminator_paths_from_type_node_with_bindings(
                type_node,
                scope,
                visiting,
                outer_type_arguments,
            );
            insert_prefixed_discriminator_paths(&mut paths, &name, nested);
        }
        paths
    }

    fn discriminator_paths_for_symbol_with_bindings(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> BTreeMap<Vec<String>, DiscriminatorLiteral> {
        if !visiting.insert(symbol) {
            return BTreeMap::new();
        }
        let mut paths = BTreeMap::new();
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            match declaration.kind {
                DeclarationKind::TypeAlias => {
                    if let Some(node) = self
                        .named_declaration_node_for_declaration(declaration)
                        .and_then(type_alias_target_node)
                    {
                        merge_discriminator_path_maps(
                            &mut paths,
                            self.discriminator_paths_from_type_node_with_bindings(
                                node,
                                declaration.scope,
                                visiting,
                                outer_type_arguments,
                            ),
                        );
                    }
                }
                DeclarationKind::Interface => {
                    if let Some(node) = self.named_declaration_node_for_declaration(declaration) {
                        if let Some(body) = direct_child_nodes(node)
                            .find(|child| child.kind() == SyntaxNodeKind::InterfaceBody)
                        {
                            merge_discriminator_path_maps(
                                &mut paths,
                                self.discriminator_paths_from_type_members_with_bindings(
                                    body,
                                    declaration.scope,
                                    visiting,
                                    outer_type_arguments,
                                ),
                            );
                        }
                        for heritage in self.heritage_type_nodes(node, TokenKind::ExtendsKeyword) {
                            merge_discriminator_path_maps(
                                &mut paths,
                                self.discriminator_paths_from_type_node_with_bindings(
                                    heritage,
                                    declaration.scope,
                                    visiting,
                                    outer_type_arguments,
                                ),
                            );
                        }
                    }
                }
                DeclarationKind::Class => {
                    if let Some(node) = self.named_declaration_node_for_declaration(declaration) {
                        if let Some(body) = direct_child_nodes(node)
                            .find(|child| child.kind() == SyntaxNodeKind::ClassBody)
                        {
                            merge_discriminator_path_maps(
                                &mut paths,
                                self.discriminator_paths_from_type_members_with_bindings(
                                    body,
                                    declaration.scope,
                                    visiting,
                                    outer_type_arguments,
                                ),
                            );
                        }
                        for heritage in self.heritage_type_nodes(node, TokenKind::ExtendsKeyword) {
                            merge_discriminator_path_maps(
                                &mut paths,
                                self.discriminator_paths_from_type_node_with_bindings(
                                    heritage,
                                    declaration.scope,
                                    visiting,
                                    outer_type_arguments,
                                ),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        visiting.remove(&symbol);
        paths
    }

    fn correlated_comparison_targets(
        &self,
        lhs: &GreenNode,
        rhs: &GreenNode,
        scope: ScopeId,
    ) -> Option<(FlowTarget, FlowTarget)> {
        Some((
            self.comparison_target(lhs, scope)?,
            self.comparison_target(rhs, scope)?,
        ))
    }

    fn switch_case_flow(
        &self,
        discriminant: &GreenNode,
        test: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> (Option<Environment>, Option<Environment>) {
        let Some(target) = self.comparison_target(discriminant, scope) else {
            return (Some(env.clone()), Some(env.clone()));
        };
        let Some(literal_ty) = literal_narrowing_type(self.source, test) else {
            return (Some(env.clone()), Some(env.clone()));
        };
        let current = self.current_target_type(env, &target);
        let matched_env = self
            .refine_target(env, target.clone(), current.intersect(literal_ty))
            .and_then(|next| {
                self.discriminator_literal_for_expression(test)
                    .map(|literal| self.refine_discriminator_target(&next, &target, &literal, true))
                    .unwrap_or(Some(next))
            });
        let remaining_env = match switch_case_residual_type(literal_ty) {
            Some(residual) => self.refine_target(env, target.clone(), current.exclude(residual)),
            None => Some(env.clone()),
        }
        .and_then(|next| {
            self.discriminator_literal_for_expression(test)
                .map(|literal| self.refine_discriminator_target(&next, &target, &literal, false))
                .unwrap_or(Some(next))
        });
        (matched_env, remaining_env)
    }

    fn infer_expression_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        match node.kind() {
            SyntaxNodeKind::LiteralExpression => literal_expression_type(node),
            SyntaxNodeKind::IdentifierExpression => {
                if let Some(symbol) = self.identifier_symbol(node, scope) {
                    self.current_symbol_type(env, symbol)
                } else if identifier_text(self.source, node).as_deref() == Some("undefined") {
                    CheckedType::Known(TrackedTypeSet::UNDEFINED)
                } else {
                    CheckedType::Unknown
                }
            }
            SyntaxNodeKind::ParenthesizedExpression => transparent_expression_child(node)
                .map(|child| self.infer_expression_type(child, scope, env))
                .unwrap_or(CheckedType::Unknown),
            SyntaxNodeKind::AsExpression | SyntaxNodeKind::SatisfiesExpression => {
                self.annotated_expression_type(node, scope, env)
            }
            SyntaxNodeKind::NonNullExpression => transparent_expression_child(node)
                .map(|child| {
                    self.infer_expression_type(child, scope, env)
                        .remove_nullish()
                })
                .unwrap_or(CheckedType::UnknownNonNull),
            SyntaxNodeKind::ObjectExpression | SyntaxNodeKind::ArrayExpression => {
                CheckedType::Known(TrackedTypeSet::OBJECT)
            }
            SyntaxNodeKind::MemberExpression => {
                self.binding_shape_from_expression(node, scope, env).ty()
            }
            SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression
            | SyntaxNodeKind::ClassExpression => CheckedType::Known(TrackedTypeSet::FUNCTION),
            SyntaxNodeKind::UnaryExpression => {
                let operator = first_direct_significant_token(node).map(|token| token.kind);
                let operand_type = direct_child_nodes(node)
                    .next()
                    .map(|child| self.infer_expression_type(child, scope, env))
                    .unwrap_or(CheckedType::Unknown);
                match operator {
                    Some(TokenKind::TypeofKeyword) => CheckedType::Known(TrackedTypeSet::STRING),
                    Some(TokenKind::Bang) => CheckedType::Known(TrackedTypeSet::BOOLEAN),
                    Some(TokenKind::VoidKeyword) => CheckedType::Known(TrackedTypeSet::UNDEFINED),
                    Some(TokenKind::Minus)
                    | Some(TokenKind::Plus)
                    | Some(TokenKind::Tilde) => match operand_type {
                        CheckedType::Any => CheckedType::Any,
                        _ => CheckedType::Known(TrackedTypeSet::NUMBER),
                    },
                    _ => CheckedType::Unknown,
                }
            }
            SyntaxNodeKind::BinaryExpression => {
                let Some((lhs, operator, rhs)) = binary_parts(node) else {
                    return CheckedType::Unknown;
                };
                match operator.kind {
                    TokenKind::AmpersandAmpersand => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_condition(lhs, scope, env, true)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.falsy().join(rhs_type)
                    }
                    TokenKind::BarBar => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_condition(lhs, scope, env, false)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.truthy().join(rhs_type)
                    }
                    TokenKind::QuestionQuestion => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_nullish_expression(lhs, scope, env, true)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.remove_nullish().join(rhs_type)
                    }
                    TokenKind::InstanceofKeyword | TokenKind::InKeyword => {
                        CheckedType::Known(TrackedTypeSet::BOOLEAN)
                    }
                    kind => binary_expression_result_type(
                        self.infer_expression_type(lhs, scope, env),
                        self.infer_expression_type(rhs, scope, env),
                        kind,
                    ),
                }
            }
            SyntaxNodeKind::ConditionalExpression => {
                let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
                if children.len() < 3 {
                    return CheckedType::Unknown;
                }
                let condition = children[0];
                let when_true = children[1];
                let when_false = children[2];
                let true_type = self
                    .narrow_condition(condition, scope, env, true)
                    .map(|branch_env| self.infer_expression_type(when_true, scope, &branch_env))
                    .unwrap_or(CheckedType::Never);
                let false_type = self
                    .narrow_condition(condition, scope, env, false)
                    .map(|branch_env| self.infer_expression_type(when_false, scope, &branch_env))
                    .unwrap_or(CheckedType::Never);
                true_type.join(false_type)
            }
            SyntaxNodeKind::AssignmentExpression => {
                let Some((lhs, operator, rhs)) = assignment_parts(node) else {
                    return CheckedType::Unknown;
                };
                match operator.kind {
                    TokenKind::Equals => self.infer_expression_type(rhs, scope, env),
                    TokenKind::AmpersandAmpersandEquals => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_condition(lhs, scope, env, true)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.falsy().join(rhs_type)
                    }
                    TokenKind::BarBarEquals => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_condition(lhs, scope, env, false)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.truthy().join(rhs_type)
                    }
                    TokenKind::QuestionQuestionEquals => {
                        let lhs_type = self.infer_expression_type(lhs, scope, env);
                        let rhs_type = self
                            .narrow_nullish_expression(lhs, scope, env, true)
                            .map(|rhs_env| self.infer_expression_type(rhs, scope, &rhs_env))
                            .unwrap_or(CheckedType::Never);
                        lhs_type.remove_nullish().join(rhs_type)
                    }
                    kind if kind.is_assignment_operator() => compound_assignment_result_type(
                        self.infer_expression_type(lhs, scope, env),
                        self.infer_expression_type(rhs, scope, env),
                        kind,
                    ),
                    _ => CheckedType::Unknown,
                }
            }
            SyntaxNodeKind::UpdateExpression => CheckedType::Known(TrackedTypeSet::NUMBER),
            SyntaxNodeKind::CallExpression => self.infer_call_expression_type(node, scope, env),
            SyntaxNodeKind::NewExpression => self.infer_new_expression_type(node, scope, env),
            _ => CheckedType::Unknown,
        }
    }

    fn annotated_expression_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        let mut children = direct_child_nodes(node);
        let Some(expression) = children.next() else {
            return CheckedType::Unknown;
        };
        let fallback = self.infer_expression_type(expression, scope, env);
        let Some(type_node) = children.find_map(|child| {
            if child.kind() == SyntaxNodeKind::TypeAnnotation {
                direct_child_nodes(child).next()
            } else if is_type_syntax_kind(child.kind()) {
                Some(child)
            } else {
                None
            }
        }) else {
            return fallback;
        };
        let mut visiting = BTreeSet::new();
        let annotated = self.parse_type_node_with_symbols(type_node, scope, &mut visiting);
        if matches!(annotated, CheckedType::Unknown) {
            fallback
        } else {
            annotated
        }
    }

    fn infer_call_expression_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        if let Some((signature, _)) = self.predicate_signature_for_call(node, scope, env) {
            return match signature.kind {
                PredicateFunctionKind::Boolean => CheckedType::Known(TrackedTypeSet::BOOLEAN),
                PredicateFunctionKind::Assertion => CheckedType::Known(TrackedTypeSet::UNDEFINED),
            };
        }
        if let Some(intrinsic_type) = self.source_intrinsic_call_return_type(node, scope, env) {
            return intrinsic_type;
        }
        if let Some(module_type) = self.module_namespace_call_return_type(node, scope) {
            return module_type;
        }
        let Some((callee, _)) = call_parts(node) else {
            return CheckedType::Unknown;
        };
        let Some((_, arguments)) = call_parts(node) else {
            return CheckedType::Unknown;
        };
        let explicit_type_arguments = call_type_argument_texts(self.source, node);
        self.call_signature_for_callee(callee, &arguments, &explicit_type_arguments, scope, env)
            .map(|candidate| {
                self.resolved_signature_for_invocation_with_receiver_shape(
                    &candidate.record.signature,
                    &arguments,
                    &explicit_type_arguments,
                    scope,
                    env,
                    candidate.receiver_shape.as_ref(),
                )
                .return_type
            })
            .unwrap_or(CheckedType::Unknown)
    }

    fn source_intrinsic_call_return_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CheckedType> {
        let (callee, _) = call_parts(node)?;
        let callee = transparent_expression_root(callee);
        let (receiver, member_name) = member_expression_parts(self.source, callee)?;
        let receiver_type = self.infer_expression_type(receiver, scope, env);
        if self.checked_type_is_exact_string(receiver_type) {
            return self.source_string_intrinsic_return_type(&member_name);
        }
        if self.source_receiver_is_plain_array_like(receiver, scope, env) {
            return self.source_array_intrinsic_return_type(&member_name);
        }
        None
    }

    fn module_namespace_call_return_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<CheckedType> {
        let (callee, _) = call_parts(node)?;
        let callee = transparent_expression_root(callee);
        let (receiver, member_name) = member_expression_parts(self.source, callee)?;
        let module_specifier = self.module_namespace_specifier_for_expression(receiver, scope)?;
        let export = node_builtin_module_descriptor(&module_specifier)
            .and_then(|module| module.named_export(&member_name))
            .or_else(|| {
                native_package_descriptor(&module_specifier).and_then(|module| {
                    module
                        .exports
                        .iter()
                        .copied()
                        .find(|export| export.export_name == member_name)
                })
            })?;
        match export.value {
            NodeBuiltinValueDescriptor::Function(function) => {
                self.node_builtin_function_return_type(function)
            }
            _ => None,
        }
    }

    fn module_namespace_specifier_for_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<String> {
        let node = transparent_expression_root(node);
        if let Some(specifier) = self.imported_module_specifier_for_symbol(
            self.identifier_symbol(node, scope)
                .or_else(|| self.checked.reference_symbol_for_span(node.span()))
                .or_else(|| self.checked.binding_symbol_for_span(node.span())),
        ) {
            return Some(specifier);
        }
        let (callee, arguments) = call_parts(node)?;
        let callee = transparent_expression_root(callee);
        if identifier_text(self.source, callee).as_deref() != Some("require") {
            return None;
        }
        let symbol = self.identifier_symbol(callee, scope)?;
        if !self.checked.is_builtin_symbol(symbol) {
            return None;
        }
        arguments
            .first()
            .and_then(|argument| static_property_name_expression(self.source, argument))
    }

    fn imported_module_specifier_for_symbol(&self, symbol: Option<SymbolId>) -> Option<String> {
        let symbol = symbol?;
        if let Some(entry) = self.bound.imports.iter().find(|entry| {
            entry.local_symbol == symbol
                && matches!(entry.kind, ImportEntryKind::Default | ImportEntryKind::Namespace)
        }) {
            return entry.module_specifier.clone();
        }
        if let Some(entry) = self.import_equals_entry(symbol)
            && entry.target.as_deref() == Some("require")
        {
            return entry.module_specifier.clone();
        }
        None
    }

    fn node_builtin_function_return_type(
        &self,
        function: NodeBuiltinFunction,
    ) -> Option<CheckedType> {
        let ty = match function {
            NodeBuiltinFunction::FsReadFile => CheckedType::Known(TrackedTypeSet::UNDEFINED),
            NodeBuiltinFunction::FsReadFileSync
            | NodeBuiltinFunction::OsPlatform
            | NodeBuiltinFunction::OsArch
            | NodeBuiltinFunction::OsTmpdir
            | NodeBuiltinFunction::OsHomedir
            | NodeBuiltinFunction::OsType
            | NodeBuiltinFunction::OsRelease
            | NodeBuiltinFunction::OsHostname
            | NodeBuiltinFunction::OsEndianness
            | NodeBuiltinFunction::PathBasename
            | NodeBuiltinFunction::PathDirname
            | NodeBuiltinFunction::PathExtname
            | NodeBuiltinFunction::PathJoin
            | NodeBuiltinFunction::PathResolve
            | NodeBuiltinFunction::PathNormalize
            | NodeBuiltinFunction::PathRelative
            | NodeBuiltinFunction::QuerystringStringify
            | NodeBuiltinFunction::QuerystringEscape
            | NodeBuiltinFunction::QuerystringUnescape
            | NodeBuiltinFunction::UrlDomainToAscii
            | NodeBuiltinFunction::UrlDomainToUnicode
            | NodeBuiltinFunction::UrlFileUrlToPath
            | NodeBuiltinFunction::UtilInspect
            | NodeBuiltinFunction::ProcessCwd
            | NodeBuiltinFunction::CryptoRandomUuid
            | NodeBuiltinFunction::CryptoMd5
            | NodeBuiltinFunction::CryptoSha1
            | NodeBuiltinFunction::CryptoSha256
            | NodeBuiltinFunction::CryptoSha512
            | NodeBuiltinFunction::RequireResolve => {
                CheckedType::Known(TrackedTypeSet::STRING)
            }
            NodeBuiltinFunction::FsExistsSync | NodeBuiltinFunction::PathIsAbsolute => {
                CheckedType::Known(TrackedTypeSet::BOOLEAN)
            }
            NodeBuiltinFunction::FsWriteFileSync
            | NodeBuiltinFunction::FsMkdirSync
            | NodeBuiltinFunction::FsUnlinkSync
            | NodeBuiltinFunction::FsRmSync
            | NodeBuiltinFunction::HttpValidateHeaderName
            | NodeBuiltinFunction::HttpValidateHeaderValue
            | NodeBuiltinFunction::AssertOk
            | NodeBuiltinFunction::AssertEqual
            | NodeBuiltinFunction::AssertNotEqual
            | NodeBuiltinFunction::AssertStrictEqual
            | NodeBuiltinFunction::AssertNotStrictEqual
            | NodeBuiltinFunction::AssertFail
            | NodeBuiltinFunction::ProcessChdir => CheckedType::Known(TrackedTypeSet::UNDEFINED),
            NodeBuiltinFunction::FsPromisesReadFile
            | NodeBuiltinFunction::HttpGet
            | NodeBuiltinFunction::HttpRequest
            | NodeBuiltinFunction::QuerystringParse
            | NodeBuiltinFunction::UrlPathToFileUrl
            | NodeBuiltinFunction::DotenvParse => CheckedType::Known(TrackedTypeSet::OBJECT),
            NodeBuiltinFunction::DotenvConfig => {
                CheckedType::Known(TrackedTypeSet::OBJECT.union(TrackedTypeSet::UNDEFINED))
            }
            _ => return None,
        };
        Some(ty)
    }

    fn source_string_intrinsic_return_type(&self, member_name: &str) -> Option<CheckedType> {
        Some(match member_name {
            "charAt" | "slice" | "substring" | "toLowerCase" | "toUpperCase" | "trim" => {
                CheckedType::Known(TrackedTypeSet::STRING)
            }
            "includes" | "startsWith" | "endsWith" => {
                CheckedType::Known(TrackedTypeSet::BOOLEAN)
            }
            "indexOf" => CheckedType::Known(TrackedTypeSet::NUMBER),
            _ => return None,
        })
    }

    fn source_array_intrinsic_return_type(&self, member_name: &str) -> Option<CheckedType> {
        Some(match member_name {
            "push" | "indexOf" => CheckedType::Known(TrackedTypeSet::NUMBER),
            "includes" => CheckedType::Known(TrackedTypeSet::BOOLEAN),
            "join" => CheckedType::Known(TrackedTypeSet::STRING),
            "slice" => CheckedType::Known(TrackedTypeSet::OBJECT),
            "pop" => CheckedType::Unknown,
            _ => return None,
        })
    }

    fn source_plain_array_element_type(
        &self,
        receiver: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        let shape = self.source_plain_array_binding_shape(receiver, scope, env);
        match shape {
            PatternBindingShape::Array {
                elements,
                rest_element,
                ..
            } => {
                let mut merged = CheckedType::Never;
                for element in elements {
                    merged = merged.join(element.ty());
                }
                if let Some(rest_element) = rest_element {
                    merged = merged.join(rest_element.ty());
                }
                if matches!(merged, CheckedType::Never) {
                    CheckedType::Unknown
                } else {
                    merged
                }
            }
            _ => CheckedType::Unknown,
        }
    }

    fn source_plain_array_binding_shape(
        &self,
        receiver: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> PatternBindingShape {
        let receiver = transparent_expression_root(receiver);
        let current = self.binding_shape_from_expression(receiver, scope, env);
        if matches!(
            current,
            PatternBindingShape::Array {
                ref elements,
                ref rest_element,
                ..
            } if !elements.is_empty() || rest_element.is_some()
        ) {
            return current;
        }
        let Some(symbol) = self.identifier_symbol(receiver, scope) else {
            return current;
        };
        let fallback = self.static_shape_for_symbol(symbol);
        if matches!(
            fallback,
            PatternBindingShape::Array {
                ref elements,
                ref rest_element,
                ..
            } if !elements.is_empty() || rest_element.is_some()
        ) {
            fallback
        } else {
            current
        }
    }

    fn source_array_representation_for_expression(
        &self,
        receiver: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CheckedSourceArrayRepresentationKind> {
        let receiver = transparent_expression_root(receiver);
        let shape = self.source_plain_array_binding_shape(receiver, scope, env);
        let kind = source_array_representation_from_binding_shape(&shape)?;
        let symbol = self.identifier_symbol(receiver, scope)?;
        let declared = self.explicit_source_array_representation_for_symbol(symbol)?;
        (declared == kind).then_some(kind)
    }

    fn explicit_source_array_representation_for_symbol(
        &self,
        symbol: SymbolId,
    ) -> Option<CheckedSourceArrayRepresentationKind> {
        let mut representation = None;
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let kind = self.explicit_source_array_representation_for_declaration(declaration)?;
            if let Some(existing) = representation {
                if existing != kind {
                    return None;
                }
            } else {
                representation = Some(kind);
            }
        }
        representation
    }

    fn explicit_source_array_representation_for_declaration(
        &self,
        declaration: &super::binder::Declaration,
    ) -> Option<CheckedSourceArrayRepresentationKind> {
        if !matches!(
            declaration.kind,
            DeclarationKind::Var
                | DeclarationKind::Let
                | DeclarationKind::Const
                | DeclarationKind::Parameter
        ) {
            return None;
        }
        let text = self.source.text();
        let suffix = text.get(declaration.name_span.end().raw()..)?;
        let suffix = suffix.trim_start();
        let annotation = suffix.strip_prefix(':')?;
        let end = annotation
            .find(|ch: char| matches!(ch, '=' | ';' | ',' | ')' | '\n' | '\r'))
            .unwrap_or(annotation.len());
        explicit_source_array_representation_in_annotation(&annotation[..end])
    }

    fn source_array_intrinsic_call_signature(
        &self,
        member_name: &str,
        element_type: CheckedType,
    ) -> Option<CallableSignature> {
        let number = SignatureType::concrete(CheckedType::Known(TrackedTypeSet::NUMBER));
        let string = SignatureType::concrete(CheckedType::Known(TrackedTypeSet::STRING));
        let boolean = SignatureType::concrete(CheckedType::Known(TrackedTypeSet::BOOLEAN));
        let object = SignatureType::concrete(CheckedType::Known(TrackedTypeSet::OBJECT));
        let element = SignatureType::concrete(element_type);
        Some(match member_name {
            "push" => CallableSignature::call(
                number,
                vec![CallableParameter::new(element, false, true)],
                Vec::new(),
            ),
            "indexOf" => CallableSignature::call(
                number.clone(),
                vec![
                    CallableParameter::new(element.clone(), false, false),
                    CallableParameter::new(number.clone(), true, false),
                ],
                Vec::new(),
            ),
            "includes" => CallableSignature::call(
                boolean,
                vec![
                    CallableParameter::new(element.clone(), false, false),
                    CallableParameter::new(number.clone(), true, false),
                ],
                Vec::new(),
            ),
            "join" => CallableSignature::call(
                string,
                vec![CallableParameter::new(
                    SignatureType::concrete(CheckedType::Known(
                        TrackedTypeSet::STRING.union(TrackedTypeSet::UNDEFINED),
                    )),
                    true,
                    false,
                )],
                Vec::new(),
            ),
            "slice" => CallableSignature::call(
                object,
                vec![
                    CallableParameter::new(number.clone(), true, false),
                    CallableParameter::new(number, true, false),
                ],
                Vec::new(),
            ),
            "pop" => CallableSignature::call(
                SignatureType::concrete(
                    element_type.join(CheckedType::Known(TrackedTypeSet::UNDEFINED)),
                ),
                Vec::new(),
                Vec::new(),
            ),
            _ => return None,
        })
    }

    fn source_array_intrinsic_call_candidates(
        &self,
        callee: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<Vec<CallSignatureCandidate>> {
        let signature = self.source_array_intrinsic_signature_for_callee(callee, scope, env)?;
        Some(vec![CallSignatureCandidate::new(
            CallableSignatureRecord::new(signature, None, false, None, scope),
            None,
        )])
    }

    fn source_array_intrinsic_signature_for_callee(
        &self,
        callee: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CallableSignature> {
        let callee = transparent_expression_root(callee);
        let (receiver, member_name) = member_expression_parts(self.source, callee)?;
        if !self.source_receiver_is_plain_array_like(receiver, scope, env) {
            return None;
        }
        let element_type = self.source_plain_array_element_type(receiver, scope, env);
        self.source_array_intrinsic_call_signature(&member_name, element_type)
    }

    fn source_receiver_is_plain_array_like(
        &self,
        receiver: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> bool {
        let receiver = transparent_expression_root(receiver);
        if receiver.kind() == SyntaxNodeKind::ArrayExpression {
            return true;
        }
        let receiver_shape =
            self.receiver_binding_shape_from_expression_in_env(receiver, scope, Some(env));
        if !receiver_shape.elements.is_empty() || receiver_shape.rest_element.is_some() {
            return true;
        }
        matches!(
            self.binding_shape_from_expression(receiver, scope, env),
            PatternBindingShape::Array {
                elements,
                rest_element,
                ..
            } if !elements.is_empty() || rest_element.is_some()
        )
    }

    fn checked_type_is_exact_string(&self, ty: CheckedType) -> bool {
        matches!(ty, CheckedType::Known(types) if types == TrackedTypeSet::STRING)
    }

    fn infer_new_expression_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> CheckedType {
        let Some(constructor) = direct_child_nodes(node).next() else {
            return CheckedType::Unknown;
        };
        let constructor = transparent_expression_root(constructor);
        let arguments = new_parts(node)
            .map(|(_, arguments)| arguments)
            .unwrap_or_default();
        let explicit_type_arguments = new_type_argument_texts(self.source, node);
        if let Some(record) = self.construct_signature_for_target(
            constructor,
            &arguments,
            &explicit_type_arguments,
            scope,
            env,
        ) {
            return self
                .resolved_signature_for_invocation(
                    &record.signature,
                    &arguments,
                    &explicit_type_arguments,
                    scope,
                    env,
                )
                .return_type;
        }
        if let Some(symbol) = self.constructor_target_symbol_in_env(constructor, scope, env) {
            if self.symbol_has_declaration_kind(symbol, DeclarationKind::Class) {
                return CheckedType::Known(TrackedTypeSet::OBJECT);
            }
        }
        CheckedType::Unknown
    }

    fn receiver_shape_for_callee(
        &self,
        callee: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<ExactReceiverBindingShape> {
        let callee = transparent_expression_root(callee);
        let (receiver, _) = member_expression_parts(self.source, callee)?;
        self.exact_receiver_evidence(receiver, scope, env)?;
        Some(self.receiver_binding_shape_from_expression_in_env(receiver, scope, Some(env)))
    }

    fn receiver_symbol_has_direct_member_entry(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
    ) -> bool {
        self.receiver_members
            .get(&receiver_type)
            .is_some_and(|members| members.contains_key(member_name))
            || self
                .receiver_properties
                .get(&receiver_type)
                .is_some_and(|properties| properties.contains_key(member_name))
            || self
                .receiver_callable_signatures
                .get(&receiver_type)
                .and_then(|members| members.get(member_name))
                .is_some()
    }

    fn receiver_method_proof_kind(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
    ) -> Option<ReceiverMethodProofKind> {
        let mut visiting = BTreeSet::new();
        self.receiver_method_proof_kind_for_symbol(receiver_type, member_name, &mut visiting)
    }

    fn receiver_method_proof_kind_for_symbol(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Option<ReceiverMethodProofKind> {
        if !visiting.insert(receiver_type) {
            return None;
        }
        if let Some(kind) = self
            .receiver_members
            .get(&receiver_type)
            .and_then(|members| members.get(member_name))
            .copied()
        {
            visiting.remove(&receiver_type);
            return Some(kind);
        }
        if self.receiver_symbol_has_direct_member_entry(receiver_type, member_name) {
            visiting.remove(&receiver_type);
            return None;
        }
        let mut inherited = None;
        for declaration_id in &self.bound.symbol(receiver_type).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            if !matches!(
                declaration.kind,
                DeclarationKind::Class | DeclarationKind::Interface
            ) {
                continue;
            }
            let Some(node) = self.named_declaration_node_for_declaration(declaration) else {
                continue;
            };
            inherited = self
                .heritage_type_nodes(node, TokenKind::ExtendsKeyword)
                .into_iter()
                .find_map(|heritage| {
                    let base_symbol = self.resolve_type_name_symbol(
                        type_reference_name_node(heritage)?,
                        declaration.scope,
                    )?;
                    self.receiver_method_proof_kind_for_symbol(base_symbol, member_name, visiting)
                });
            if inherited.is_some() {
                break;
            }
        }
        visiting.remove(&receiver_type);
        inherited
    }

    fn receiver_property_proof_kind(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
    ) -> Option<ReceiverPropertyProofKind> {
        let mut visiting = BTreeSet::new();
        self.receiver_property_proof_kind_for_symbol(receiver_type, member_name, &mut visiting)
    }

    fn receiver_property_proof_kind_for_symbol(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Option<ReceiverPropertyProofKind> {
        if !visiting.insert(receiver_type) {
            return None;
        }
        if let Some(kind) = self
            .receiver_properties
            .get(&receiver_type)
            .and_then(|properties| properties.get(member_name))
            .copied()
        {
            visiting.remove(&receiver_type);
            return Some(kind);
        }
        if self.receiver_symbol_has_direct_member_entry(receiver_type, member_name) {
            visiting.remove(&receiver_type);
            return None;
        }
        let mut inherited = None;
        for declaration_id in &self.bound.symbol(receiver_type).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            if !matches!(
                declaration.kind,
                DeclarationKind::Class | DeclarationKind::Interface
            ) {
                continue;
            }
            let Some(node) = self.named_declaration_node_for_declaration(declaration) else {
                continue;
            };
            inherited = self
                .heritage_type_nodes(node, TokenKind::ExtendsKeyword)
                .into_iter()
                .find_map(|heritage| {
                    let base_symbol = self.resolve_type_name_symbol(
                        type_reference_name_node(heritage)?,
                        declaration.scope,
                    )?;
                    self.receiver_property_proof_kind_for_symbol(base_symbol, member_name, visiting)
                });
            if inherited.is_some() {
                break;
            }
        }
        visiting.remove(&receiver_type);
        inherited
    }

    fn receiver_call_signature_candidates_for_symbol(
        &self,
        receiver_type: SymbolId,
        member_name: &str,
        receiver_shape: &ExactReceiverBindingShape,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Vec<CallSignatureCandidate> {
        if !visiting.insert(receiver_type) {
            return Vec::new();
        }
        let mut candidates = self
            .receiver_callable_signatures
            .get(&receiver_type)
            .and_then(|members| members.get(member_name))
            .into_iter()
            .flat_map(|records| records.iter().cloned())
            .map(|record| CallSignatureCandidate::new(record, Some(receiver_shape.clone())))
            .collect::<Vec<_>>();
        if self.receiver_symbol_has_direct_member_entry(receiver_type, member_name) {
            visiting.remove(&receiver_type);
            return candidates;
        }
        let current_type_arguments =
            self.instantiated_type_arguments_from_receiver_bindings(&receiver_shape.type_arguments);
        for declaration_id in &self.bound.symbol(receiver_type).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            if !matches!(
                declaration.kind,
                DeclarationKind::Class | DeclarationKind::Interface
            ) {
                continue;
            }
            let Some(node) = self.named_declaration_node_for_declaration(declaration) else {
                continue;
            };
            for heritage in self.heritage_type_nodes(node, TokenKind::ExtendsKeyword) {
                let mut nested_visiting = BTreeSet::new();
                let inherited_shape = self.receiver_binding_shape_from_type_node_with_bindings(
                    heritage,
                    declaration.scope,
                    &mut nested_visiting,
                    &current_type_arguments,
                );
                let Some(inherited_symbol) = inherited_shape.exact_symbol else {
                    continue;
                };
                candidates.extend(self.receiver_call_signature_candidates_for_symbol(
                    inherited_symbol,
                    member_name,
                    &inherited_shape,
                    visiting,
                ));
            }
        }
        visiting.remove(&receiver_type);
        candidates
    }

    fn call_signature_candidates_for_callee(
        &self,
        callee: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<Vec<CallSignatureCandidate>> {
        let callee = transparent_expression_root(callee);
        if let Some(symbol) = self.identifier_symbol(callee, scope) {
            if let Some(records) = self.callable_signatures.get(&symbol) {
                return Some(
                    records
                        .iter()
                        .cloned()
                        .map(|record| CallSignatureCandidate::new(record, None))
                        .collect(),
                );
            }
        }
        if let Some(symbol) = self.exact_local_call_target_symbol_in_env(callee, scope, env) {
            if let Some(records) = self.callable_signatures.get(&symbol) {
                return Some(
                    records
                        .iter()
                        .cloned()
                        .map(|record| CallSignatureCandidate::new(record, None))
                        .collect(),
                );
            }
        }
        if let Some(candidates) = self.static_namespace_member_call_candidates(callee, scope) {
            return Some(candidates);
        }
        if let Some(candidates) = self.source_array_intrinsic_call_candidates(callee, scope, env)
        {
            return Some(candidates);
        }
        let (_, member_name) = member_expression_parts(self.source, callee)?;
        let receiver_shape = self.receiver_shape_for_callee(callee, scope, env)?;
        let receiver_type = receiver_shape.exact_symbol?;
        let mut visiting = BTreeSet::new();
        let candidates = self.receiver_call_signature_candidates_for_symbol(
            receiver_type,
            &member_name,
            &receiver_shape,
            &mut visiting,
        );
        (!candidates.is_empty()).then_some(candidates)
    }

    fn callable_candidates_for_kind<'b>(
        &self,
        candidates: &'b [CallSignatureCandidate],
        kind: CallableSignatureKind,
    ) -> (Vec<&'b CallSignatureCandidate>, bool) {
        let kind_candidates: Vec<&CallSignatureCandidate> = candidates
            .iter()
            .filter(|candidate| candidate.record.signature.kind == kind)
            .collect();
        if kind_candidates.is_empty() {
            return (Vec::new(), false);
        }
        let overload_surface = kind_candidates.len() > 1;
        let has_overload_declarations = kind_candidates
            .iter()
            .any(|candidate| !candidate.record.has_body);
        let has_implementation = kind_candidates
            .iter()
            .any(|candidate| candidate.record.has_body);
        let visible = if has_overload_declarations && has_implementation {
            kind_candidates
                .into_iter()
                .filter(|candidate| !candidate.record.has_body)
                .collect()
        } else {
            kind_candidates
        };
        (visible, overload_surface)
    }

    fn select_applicable_call_candidate<'b>(
        &self,
        candidates: &'b [&CallSignatureCandidate],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<&'b CallSignatureCandidate> {
        let argument_types = self.invocation_argument_types(arguments, scope, env);
        let mut best: Option<(&CallSignatureCandidate, InvocationCandidateAnalysis)> = None;
        for candidate in candidates {
            let analysis = self.analyze_invocation_candidate_with_receiver_shape(
                &candidate.record.signature,
                arguments,
                explicit_type_arguments,
                scope,
                env,
                candidate.receiver_shape.as_ref(),
            );
            if !analysis.is_applicable() {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((_, best_analysis)) => {
                    self.prefers_applicable_candidate(&analysis, best_analysis, &argument_types)
                }
            };
            if replace {
                best = Some((candidate, analysis));
            }
        }
        best.map(|(candidate, _)| candidate)
    }

    fn best_failed_call_candidate<'b>(
        &self,
        candidates: &'b [&CallSignatureCandidate],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<&'b CallSignatureCandidate> {
        let argument_types = self.invocation_argument_types(arguments, scope, env);
        let mut best: Option<(&CallSignatureCandidate, InvocationCandidateAnalysis)> = None;
        for candidate in candidates {
            let analysis = self.analyze_invocation_candidate_with_receiver_shape(
                &candidate.record.signature,
                arguments,
                explicit_type_arguments,
                scope,
                env,
                candidate.receiver_shape.as_ref(),
            );
            if analysis.is_applicable() {
                continue;
            }
            let replace = match &best {
                None => true,
                Some((_, best_analysis)) => {
                    analysis.mismatch_score < best_analysis.mismatch_score
                        || (analysis.mismatch_score == best_analysis.mismatch_score
                            && self.prefers_applicable_candidate(
                                &analysis,
                                best_analysis,
                                &argument_types,
                            ))
                }
            };
            if replace {
                best = Some((candidate, analysis));
            }
        }
        best.map(|(candidate, _)| candidate)
    }

    fn call_signature_for_callee(
        &self,
        callee: &GreenNode,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CallSignatureCandidate> {
        let candidates = self.call_signature_candidates_for_callee(callee, scope, env)?;
        let (visible, overload_surface) =
            self.callable_candidates_for_kind(&candidates, CallableSignatureKind::Call);
        if overload_surface {
            self.select_applicable_call_candidate(
                &visible,
                arguments,
                explicit_type_arguments,
                scope,
                env,
            )
            .cloned()
        } else {
            visible.first().cloned().cloned()
        }
    }

    fn construct_signature_records_for_target<'b>(
        &'b self,
        constructor: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<&'b [CallableSignatureRecord]> {
        let constructor = transparent_expression_root(constructor);
        if let Some(symbol) = self.identifier_symbol(constructor, scope) {
            if let Some(records) = self.callable_signatures.get(&symbol) {
                return Some(records);
            }
        }
        let symbol = self.constructor_target_symbol_in_env(constructor, scope, env)?;
        self.callable_signatures.get(&symbol).map(Vec::as_slice)
    }

    fn construct_signature_for_target(
        &self,
        constructor: &GreenNode,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) -> Option<CallableSignatureRecord> {
        let records = self.construct_signature_records_for_target(constructor, scope, env)?;
        let (visible, overload_surface) =
            self.callable_records_for_kind(records, CallableSignatureKind::Construct);
        if overload_surface {
            self.select_applicable_signature(
                &visible,
                arguments,
                explicit_type_arguments,
                scope,
                env,
            )
            .cloned()
        } else {
            visible.first().cloned().cloned()
        }
    }

    fn check_call_invocation_candidates(
        &mut self,
        invocation_kind: &str,
        span: TextSpan,
        candidates: &[CallSignatureCandidate],
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) {
        let (visible, overload_surface) =
            self.callable_candidates_for_kind(candidates, CallableSignatureKind::Call);
        if visible.is_empty() {
            return;
        }
        if overload_surface {
            if self
                .select_applicable_call_candidate(
                    &visible,
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                )
                .is_none()
            {
                self.emit_overload_failure_for_signature(
                    invocation_kind,
                    span,
                    self.best_failed_call_candidate(
                        &visible,
                        arguments,
                        explicit_type_arguments,
                        scope,
                        env,
                    )
                    .map(|best_failure| {
                        (
                            &best_failure.record.signature,
                            best_failure.receiver_shape.as_ref(),
                        )
                    }),
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                );
            }
            return;
        }
        self.check_invocation_arguments(
            invocation_kind,
            span,
            &visible[0].record.signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            visible[0].receiver_shape.as_ref(),
        );
    }

    fn check_invocation_candidates(
        &mut self,
        invocation_kind: &str,
        span: TextSpan,
        records: &[CallableSignatureRecord],
        kind: CallableSignatureKind,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) {
        let (visible, overload_surface) = self.callable_records_for_kind(records, kind);
        if visible.is_empty() {
            return;
        }
        if overload_surface {
            if self
                .select_applicable_signature_with_receiver_shape(
                    &visible,
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                    receiver_shape,
                )
                .is_none()
            {
                self.emit_overload_failure_for_signature(
                    invocation_kind,
                    span,
                    self.best_failed_invocation_candidate_with_receiver_shape(
                        &visible,
                        arguments,
                        explicit_type_arguments,
                        scope,
                        env,
                        receiver_shape,
                    )
                    .map(|best_failure| (&best_failure.signature, receiver_shape)),
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                );
            }
            return;
        }
        self.check_invocation_arguments(
            invocation_kind,
            span,
            &visible[0].signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
    }

    fn invocation_argument_diagnostics(
        &self,
        invocation_kind: &str,
        span: TextSpan,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) -> Vec<CheckDiagnostic> {
        let mut diagnostics = Vec::new();
        if arguments
            .iter()
            .any(|argument| argument.kind() == SyntaxNodeKind::SpreadElement)
        {
            return diagnostics;
        }

        let inferred = self.infer_type_arguments_for_signature_with_receiver_shape(
            signature,
            arguments,
            explicit_type_arguments,
            scope,
            env,
            receiver_shape,
        );
        let resolved_type_arguments = self
            .instantiated_type_arguments_from_inferred_types(&signature.type_parameters, &inferred);
        let resolved = signature.instantiate(&resolved_type_arguments);
        if let Some((min_expected, max_expected, actual)) =
            self.explicit_type_argument_count_mismatch(signature, explicit_type_arguments)
        {
            let message = if min_expected == max_expected {
                format!(
                    "{invocation_kind} expects {max_expected} type argument(s) but got {actual}"
                )
            } else {
                format!(
                    "{invocation_kind} expects between {min_expected} and {max_expected} type argument(s) but got {actual}"
                )
            };
            diagnostics.push(CheckDiagnostic { span, message });
        }
        let required = resolved.required_parameter_count();
        if arguments.len() < required {
            diagnostics.push(CheckDiagnostic {
                span,
                message: format!(
                    "{invocation_kind} expects at least {required} argument(s) but got {}",
                    arguments.len()
                ),
            });
        } else if !resolved.accepts_extra_arguments() && arguments.len() > resolved.parameters.len()
        {
            diagnostics.push(CheckDiagnostic {
                span,
                message: format!(
                    "{invocation_kind} expects at most {} argument(s) but got {}",
                    resolved.parameters.len(),
                    arguments.len()
                ),
            });
        }

        if !self.signature_constraints_satisfied(signature, &resolved_type_arguments) {
            let mut visiting = BTreeSet::new();
            let mut resolved_prefix = Vec::new();
            for (type_parameter_index, type_parameter) in
                signature.type_parameters.iter().enumerate()
            {
                let Some(constraint) = &type_parameter.constraint else {
                    resolved_prefix.push(
                        resolved_type_arguments
                            .get(type_parameter_index)
                            .cloned()
                            .unwrap_or_else(|| {
                                InstantiatedTypeArgument::from_type(
                                    type_parameter.name.clone(),
                                    CheckedType::Unknown,
                                )
                            }),
                    );
                    continue;
                };
                let Some(inferred_type) = resolved_type_arguments
                    .get(type_parameter_index)
                    .map(|argument| argument.ty)
                else {
                    continue;
                };
                let constraint_type = self
                    .parse_instantiated_type_argument_text(
                        &type_parameter.name,
                        &constraint.text,
                        constraint.scope,
                        &mut visiting,
                        &resolved_prefix,
                    )
                    .ty;
                resolved_prefix.push(resolved_type_arguments[type_parameter_index].clone());
                if self.types_are_compatible(constraint_type, inferred_type) {
                    continue;
                }
                let local_type_parameter_index =
                    type_parameter_index.saturating_sub(signature.receiver_type_parameter_count);
                if !explicit_type_arguments.is_empty()
                    && type_parameter_index >= signature.receiver_type_parameter_count
                    && explicit_type_arguments
                        .get(local_type_parameter_index)
                        .is_some()
                {
                    diagnostics.push(CheckDiagnostic {
                        span,
                        message: format!(
                            "type argument {} type `{inferred_type}` is not assignable to type parameter constraint `{constraint_type}`",
                            local_type_parameter_index + 1
                        ),
                    });
                } else if let Some(argument_index) = self.argument_index_for_type_parameter(
                    signature,
                    type_parameter_index,
                    arguments.len(),
                ) {
                    if let Some(argument) = arguments.get(argument_index) {
                        diagnostics.push(CheckDiagnostic {
                            span: argument.span(),
                            message: format!(
                                "argument {} type `{inferred_type}` is not assignable to type parameter constraint `{constraint_type}`",
                                argument_index + 1
                            ),
                        });
                    }
                }
            }
        }

        for (index, argument) in arguments.iter().enumerate() {
            let Some(parameter) = resolved.parameter_for_argument(index) else {
                break;
            };
            if matches!(parameter.ty, CheckedType::Unknown) {
                continue;
            }
            let argument_type = self.infer_expression_type(argument, scope, env);
            if self.types_are_compatible(parameter.ty, argument_type) {
                continue;
            }
            diagnostics.push(CheckDiagnostic {
                span: argument.span(),
                message: format!(
                    "argument {} type `{argument_type}` is not assignable to parameter type `{}`",
                    index + 1,
                    parameter.ty
                ),
            });
        }
        diagnostics
    }

    fn check_invocation_arguments(
        &mut self,
        invocation_kind: &str,
        span: TextSpan,
        signature: &CallableSignature,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
        receiver_shape: Option<&ExactReceiverBindingShape>,
    ) {
        self.checked
            .diagnostics
            .extend(self.invocation_argument_diagnostics(
                invocation_kind,
                span,
                signature,
                arguments,
                explicit_type_arguments,
                scope,
                env,
                receiver_shape,
            ));
    }

    fn emit_overload_failure_for_signature(
        &mut self,
        invocation_kind: &str,
        span: TextSpan,
        best_failure: Option<(&CallableSignature, Option<&ExactReceiverBindingShape>)>,
        arguments: &[&GreenNode],
        explicit_type_arguments: &[String],
        scope: ScopeId,
        env: &Environment,
    ) {
        let details = best_failure
            .map(|(signature, receiver_shape)| {
                self.invocation_argument_diagnostics(
                    invocation_kind,
                    span,
                    signature,
                    arguments,
                    explicit_type_arguments,
                    scope,
                    env,
                    receiver_shape,
                )
            })
            .unwrap_or_default();
        let diagnostic_span = details
            .first()
            .map(|diagnostic| diagnostic.span)
            .unwrap_or(span);
        self.checked.diagnostics.push(CheckDiagnostic {
            span: diagnostic_span,
            message: format!("no overload matches this {invocation_kind}"),
        });
        self.checked.diagnostics.extend(details);
    }

    fn apply_assignment_to_target(
        &mut self,
        target: FlowTarget,
        rhs_type: CheckedType,
        rhs_span: TextSpan,
        env: &mut Environment,
        value_kind: &str,
    ) {
        let declared = match &target {
            FlowTarget::Symbol(symbol) => self.checked.declared_type(*symbol),
            FlowTarget::Path(path) => self.declared_path_type(path),
        };
        if !self.types_are_compatible(declared, rhs_type) {
            self.checked.diagnostics.push(CheckDiagnostic {
                span: rhs_span,
                message: format!(
                    "{value_kind} type `{rhs_type}` is not assignable to declared type `{declared}`"
                ),
            });
        }
        match target {
            FlowTarget::Symbol(symbol) => {
                env.invalidate_symbol_paths(symbol);
                env.insert_symbol(symbol, self.assignment_result_type(declared, rhs_type));
            }
            FlowTarget::Path(path) => {
                env.invalidate_overlapping_path_facts(&path);
                env.insert_path(path, self.assignment_result_type(declared, rhs_type));
            }
        }
    }

    fn extract_declared_type(&self, node: &GreenNode) -> CheckedType {
        let Some(annotation) =
            direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
        else {
            return CheckedType::Unknown;
        };
        if let Some(textual) = self.parse_type_annotation_text(annotation) {
            return textual;
        }
        direct_child_nodes(annotation)
            .next()
            .map(|ty| self.parse_type_node(ty))
            .unwrap_or(CheckedType::Unknown)
    }

    fn parse_type_annotation_text(&self, annotation: &GreenNode) -> Option<CheckedType> {
        let text = self.source.text_for_span(annotation.span())?;
        let text = text.trim();
        let text = text.strip_prefix(':').unwrap_or(text).trim();
        parse_union_type_text(text)
    }

    fn parse_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> CheckedType {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return argument.ty;
        }
        if let Some(branches) =
            self.conditional_branches_with_bindings(text, scope, visiting, outer_type_arguments)
        {
            return branches
                .into_iter()
                .fold(CheckedType::Never, |resolved, branch| {
                    resolved.join(self.parse_type_text_with_bindings(
                        branch.branch_text,
                        scope,
                        visiting,
                        &branch.type_arguments,
                    ))
                });
        }
        if parse_mapped_type_text(text).is_some() {
            return CheckedType::Known(TrackedTypeSet::OBJECT);
        }
        let union_parts = split_top_level_text(text, b'|');
        if union_parts.len() > 1 {
            return union_parts
                .into_iter()
                .fold(CheckedType::Never, |acc, part| {
                    acc.join(self.parse_type_text_with_bindings(
                        part,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ))
                });
        }
        let intersection_parts = split_top_level_text(text, b'&');
        if intersection_parts.len() > 1 {
            let mut parts = intersection_parts.into_iter();
            let Some(first) = parts.next() else {
                return CheckedType::Unknown;
            };
            return parts.fold(
                self.parse_type_text_with_bindings(first, scope, visiting, outer_type_arguments),
                |acc, part| {
                    acc.intersect(self.parse_type_text_with_bindings(
                        part,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ))
                },
            );
        }
        if let Some((head, operand)) = split_top_level_keyword(text, "keyof") {
            if head.trim().is_empty() {
                let operand_shape = self.binding_shape_from_type_text_with_bindings(
                    operand,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                return self.keyof_type_from_binding_shape(&operand_shape);
            }
        }
        if let Some((target_text, index_text)) = split_top_level_indexed_access_text(text) {
            let target_shape = self.binding_shape_from_type_text_with_bindings(
                target_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            let selection = self.indexed_access_selection_from_type_text_with_bindings(
                index_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return self
                .indexed_access_pattern_shape_from_selection(&target_shape, &selection)
                .ty();
        }
        if let Some(element_text) = array_element_type_text(text) {
            let _ = self.parse_type_text_with_bindings(
                element_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return CheckedType::Known(TrackedTypeSet::OBJECT);
        }
        if let Some(ty) = parse_single_type_text(text) {
            return ty;
        }
        if type_literal_body_text(text).is_some() {
            return CheckedType::Known(TrackedTypeSet::OBJECT);
        }
        let Some(symbol) = self.resolve_type_name_symbol_text(text, scope) else {
            return CheckedType::Unknown;
        };
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let arguments = self.instantiated_type_arguments_from_text(
            text,
            scope,
            &symbol_type_parameters,
            visiting,
            outer_type_arguments,
        );
        if arguments.is_empty() && symbol_type_parameters.is_empty() {
            self.resolve_symbol_checked_type(symbol, visiting)
        } else {
            self.resolve_symbol_checked_type_with_bindings(symbol, visiting, &arguments)
        }
    }

    fn binding_shape_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return argument.shape.clone();
        }
        if let Some(branches) =
            self.conditional_branches_with_bindings(text, scope, visiting, outer_type_arguments)
        {
            let mut resolved = None;
            for branch in branches {
                let next = self.binding_shape_from_type_text_with_bindings(
                    branch.branch_text,
                    scope,
                    visiting,
                    &branch.type_arguments,
                );
                if matches!(next.ty(), CheckedType::Never) {
                    continue;
                }
                resolved = Some(match resolved {
                    Some(current) => union_pattern_binding_shapes(current, next),
                    None => next,
                });
            }
            let Some(resolved) = resolved else {
                return PatternBindingShape::from_type(CheckedType::Never);
            };
            return resolved;
        }
        if let Some(shape) = self.binding_shape_from_mapped_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        ) {
            return shape;
        }
        let union_parts = split_top_level_text(text, b'|');
        if union_parts.len() > 1 {
            let mut parts = union_parts.into_iter().map(|part| {
                self.binding_shape_from_type_text_with_bindings(
                    part,
                    scope,
                    visiting,
                    outer_type_arguments,
                )
            });
            let Some(first) = parts.next() else {
                return PatternBindingShape::unknown();
            };
            return parts.fold(first, union_pattern_binding_shapes);
        }
        let intersection_parts = split_top_level_text(text, b'&');
        if intersection_parts.len() > 1 {
            let mut parts = intersection_parts.into_iter().map(|part| {
                self.binding_shape_from_type_text_with_bindings(
                    part,
                    scope,
                    visiting,
                    outer_type_arguments,
                )
            });
            let Some(first) = parts.next() else {
                return PatternBindingShape::unknown();
            };
            return parts.fold(first, merge_pattern_binding_shapes);
        }
        if let Some((head, operand)) = split_top_level_keyword(text, "keyof") {
            if head.trim().is_empty() {
                return PatternBindingShape::from_type(self.keyof_type_from_binding_shape(
                    &self.binding_shape_from_type_text_with_bindings(
                        operand,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ),
                ));
            }
        }
        if let Some((target_text, index_text)) = split_top_level_indexed_access_text(text) {
            let target_shape = self.binding_shape_from_type_text_with_bindings(
                target_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            let selection = self.indexed_access_selection_from_type_text_with_bindings(
                index_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return self.indexed_access_pattern_shape_from_selection(&target_shape, &selection);
        }
        if let Some(element_text) = array_element_type_text(text) {
            let element_shape = self.binding_shape_from_type_text_with_bindings(
                element_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return PatternBindingShape::array_with_runtime_length(
                Vec::new(),
                Some(element_shape),
                Some(IndexedLengthMetadataKind::ArrayObjectLength),
            );
        }
        if let Some(body) = type_literal_body_text(text) {
            return self.binding_shape_from_type_literal_text_with_bindings(
                body,
                scope,
                visiting,
                outer_type_arguments,
            );
        }
        if let Some(ty) = parse_single_type_text(text) {
            return PatternBindingShape::from_type(ty);
        }
        let Some(symbol) = self.resolve_type_name_symbol_text(text, scope) else {
            return PatternBindingShape::unknown();
        };
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let arguments = self.instantiated_type_arguments_from_text(
            text,
            scope,
            &symbol_type_parameters,
            visiting,
            outer_type_arguments,
        );
        if arguments.is_empty() && symbol_type_parameters.is_empty() {
            self.resolve_symbol_binding_shape(symbol, visiting)
        } else {
            self.resolve_symbol_binding_shape_with_bindings(symbol, visiting, &arguments)
        }
    }

    fn receiver_binding_shape_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return argument.receiver_shape.clone();
        }
        if let Some(branches) =
            self.conditional_branches_with_bindings(text, scope, visiting, outer_type_arguments)
        {
            let mut resolved = None;
            for branch in branches {
                let branch_type = self.parse_type_text_with_bindings(
                    branch.branch_text,
                    scope,
                    visiting,
                    &branch.type_arguments,
                );
                if matches!(branch_type, CheckedType::Never) {
                    continue;
                }
                let next = self.receiver_binding_shape_from_type_text_with_bindings(
                    branch.branch_text,
                    scope,
                    visiting,
                    &branch.type_arguments,
                );
                resolved = Some(match resolved {
                    Some(current) => union_exact_receiver_binding_shapes(current, next),
                    None => next,
                });
            }
            let Some(resolved) = resolved else {
                return ExactReceiverBindingShape::unknown();
            };
            return resolved;
        }
        if let Some(shape) = self.receiver_binding_shape_from_mapped_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        ) {
            return shape;
        }
        let union_parts = split_top_level_text(text, b'|');
        if union_parts.len() > 1 {
            let mut parts = union_parts.into_iter().map(|part| {
                self.receiver_binding_shape_from_type_text_with_bindings(
                    part,
                    scope,
                    visiting,
                    outer_type_arguments,
                )
            });
            let Some(first) = parts.next() else {
                return ExactReceiverBindingShape::unknown();
            };
            return parts.fold(first, union_exact_receiver_binding_shapes);
        }
        let intersection_parts = split_top_level_text(text, b'&');
        if intersection_parts.len() > 1 {
            let mut parts = intersection_parts.into_iter().map(|part| {
                self.receiver_binding_shape_from_type_text_with_bindings(
                    part,
                    scope,
                    visiting,
                    outer_type_arguments,
                )
            });
            let Some(first) = parts.next() else {
                return ExactReceiverBindingShape::unknown();
            };
            return parts.fold(first, merge_exact_receiver_binding_shapes);
        }
        if let Some((target_text, index_text)) = split_top_level_indexed_access_text(text) {
            let target_shape = self.receiver_binding_shape_from_type_text_with_bindings(
                target_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            let selection = self.indexed_access_selection_from_type_text_with_bindings(
                index_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return self.indexed_access_receiver_shape_from_selection(&target_shape, &selection);
        }
        if let Some(element_text) = array_element_type_text(text) {
            let element_shape = self.receiver_binding_shape_from_type_text_with_bindings(
                element_text,
                scope,
                visiting,
                outer_type_arguments,
            );
            return ExactReceiverBindingShape::array(None, Vec::new(), Some(element_shape));
        }
        let Some(symbol) = self.resolve_type_name_symbol_text(text, scope) else {
            if let Some(body) = type_literal_body_text(text) {
                return self.receiver_binding_shape_from_type_literal_text_with_bindings(
                    body,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
            }
            return ExactReceiverBindingShape::unknown();
        };
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let arguments = self.instantiated_type_arguments_from_text(
            text,
            scope,
            &symbol_type_parameters,
            visiting,
            outer_type_arguments,
        );
        if arguments.is_empty() && symbol_type_parameters.is_empty() {
            self.resolve_symbol_receiver_binding_shape(symbol, visiting)
        } else {
            self.resolve_symbol_receiver_binding_shape_with_bindings(symbol, visiting, &arguments)
        }
    }

    fn type_alias_target_for_symbol<'b>(
        &'b self,
        symbol: SymbolId,
    ) -> Option<(&'b GreenNode, ScopeId)> {
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            if declaration.kind != DeclarationKind::TypeAlias {
                continue;
            }
            let Some(node) = self.named_declaration_node_for_declaration(declaration) else {
                continue;
            };
            let Some(target) = type_alias_target_node(node) else {
                continue;
            };
            return Some((target, declaration.scope));
        }
        None
    }

    fn keyof_type_from_binding_shape(&self, shape: &PatternBindingShape) -> CheckedType {
        match shape {
            PatternBindingShape::Object {
                properties,
                string_index,
                numeric_index,
                ..
            } => {
                if string_index.is_some() {
                    CheckedType::Known(TrackedTypeSet::STRING.union(TrackedTypeSet::NUMBER))
                } else if numeric_index.is_some() {
                    CheckedType::Known(TrackedTypeSet::NUMBER)
                } else if properties.is_empty() {
                    CheckedType::Never
                } else {
                    CheckedType::Known(TrackedTypeSet::STRING)
                }
            }
            PatternBindingShape::Array {
                elements,
                rest_element,
                ..
            } => {
                if elements.is_empty() && rest_element.is_none() {
                    CheckedType::Unknown
                } else {
                    CheckedType::Known(TrackedTypeSet::STRING.union(TrackedTypeSet::NUMBER))
                }
            }
            PatternBindingShape::Plain(_) => CheckedType::Unknown,
        }
    }

    fn indexed_access_selection_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> IndexedAccessSelection {
        self.source
            .text_for_span(node.span())
            .map(|text| {
                self.indexed_access_selection_from_type_text_with_bindings(
                    text,
                    scope,
                    visiting,
                    type_arguments,
                )
            })
            .unwrap_or_else(|| {
                IndexedAccessSelection::from_checked_type(
                    self.parse_type_node_with_symbols_and_bindings(
                        node,
                        scope,
                        visiting,
                        type_arguments,
                    ),
                )
            })
    }

    fn indexed_access_selection_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> IndexedAccessSelection {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return argument.selection.clone();
        }
        if let Some(branches) =
            self.conditional_branches_with_bindings(text, scope, visiting, outer_type_arguments)
        {
            return branches.into_iter().fold(
                IndexedAccessSelection::default(),
                |resolved, branch| {
                    resolved.merge(self.indexed_access_selection_from_type_text_with_bindings(
                        branch.branch_text,
                        scope,
                        visiting,
                        &branch.type_arguments,
                    ))
                },
            );
        }
        let union_parts = split_top_level_text(text, b'|');
        if union_parts.len() > 1 {
            return union_parts.into_iter().fold(
                IndexedAccessSelection::default(),
                |selection, part| {
                    selection.merge(self.indexed_access_selection_from_type_text_with_bindings(
                        part,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ))
                },
            );
        }
        let intersection_parts = split_top_level_text(text, b'&');
        if intersection_parts.len() > 1 {
            return intersection_parts.into_iter().fold(
                IndexedAccessSelection::default(),
                |selection, part| {
                    selection.merge(self.indexed_access_selection_from_type_text_with_bindings(
                        part,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ))
                },
            );
        }
        if let Some((head, operand)) = split_top_level_keyword(text, "keyof") {
            if head.trim().is_empty() {
                let operand_shape = self.binding_shape_from_type_text_with_bindings(
                    operand,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                if let Some(selection) =
                    exact_indexed_access_selection_from_binding_shape(&operand_shape)
                {
                    return selection;
                }
                let keyof_type = self.keyof_type_from_binding_shape(&operand_shape);
                return match keyof_type {
                    CheckedType::Never => IndexedAccessSelection::default(),
                    other => IndexedAccessSelection::from_checked_type(other),
                };
            }
        }
        if (text.starts_with('"') && text.ends_with('"'))
            || (text.starts_with('\'') && text.ends_with('\''))
        {
            return IndexedAccessSelection::property(unquote_string_literal(text).to_string());
        }
        if let Ok(index) = text.parse::<usize>() {
            return IndexedAccessSelection::element(index);
        }
        if let Some(ty) = parse_single_type_text(text) {
            return IndexedAccessSelection::from_checked_type(ty);
        }
        let Some(symbol) = self.resolve_type_name_symbol_text(text, scope) else {
            return IndexedAccessSelection::default();
        };
        if !visiting.insert(symbol) {
            return IndexedAccessSelection::default();
        }
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        let arguments = self.instantiated_type_arguments_from_text(
            text,
            scope,
            &symbol_type_parameters,
            visiting,
            outer_type_arguments,
        );
        let selection = self
            .type_alias_target_for_symbol(symbol)
            .map(|(target, target_scope)| {
                self.indexed_access_selection_from_type_node_with_bindings(
                    target,
                    target_scope,
                    visiting,
                    &arguments,
                )
            })
            .unwrap_or_else(|| {
                IndexedAccessSelection::from_checked_type(
                    self.resolve_symbol_checked_type_with_bindings(symbol, visiting, &arguments),
                )
            });
        visiting.remove(&symbol);
        selection
    }

    fn indexed_access_pattern_shape_from_selection(
        &self,
        target: &PatternBindingShape,
        selection: &IndexedAccessSelection,
    ) -> PatternBindingShape {
        if selection.is_empty() {
            return PatternBindingShape::unknown();
        }
        let mut resolved = None;
        for name in &selection.property_names {
            let next = target.property(name);
            resolved = Some(match resolved {
                Some(current) => merge_pattern_binding_shapes(current, next),
                None => next,
            });
        }
        for index in &selection.element_indices {
            let property = target.property(&index.to_string());
            let element = target.element(*index);
            if !matches!(property.ty(), CheckedType::Unknown) {
                resolved = Some(match resolved {
                    Some(current) => merge_pattern_binding_shapes(current, property),
                    None => property,
                });
            }
            if !matches!(element.ty(), CheckedType::Unknown) {
                resolved = Some(match resolved {
                    Some(current) => merge_pattern_binding_shapes(current, element),
                    None => element,
                });
            }
        }
        if selection.any_property {
            if let Some(next) = target.merged_known_properties() {
                resolved = Some(match resolved {
                    Some(current) => merge_pattern_binding_shapes(current, next),
                    None => next,
                });
            }
            if let Some(next) = target.merged_numeric_index() {
                resolved = Some(match resolved {
                    Some(current) => merge_pattern_binding_shapes(current, next),
                    None => next,
                });
            }
        } else if selection.numeric_index {
            if let Some(next) = target.merged_numeric_index() {
                resolved = Some(match resolved {
                    Some(current) => merge_pattern_binding_shapes(current, next),
                    None => next,
                });
            }
        }
        resolved.unwrap_or_else(PatternBindingShape::unknown)
    }

    fn indexed_access_receiver_shape_from_selection(
        &self,
        target: &ExactReceiverBindingShape,
        selection: &IndexedAccessSelection,
    ) -> ExactReceiverBindingShape {
        if selection.is_empty() {
            return ExactReceiverBindingShape::unknown();
        }
        let mut resolved = None;
        for name in &selection.property_names {
            let next = target.property(name);
            resolved = Some(match resolved {
                Some(current) => merge_exact_receiver_binding_shapes(current, next),
                None => next,
            });
        }
        for index in &selection.element_indices {
            let property = target.property(&index.to_string());
            let element = target.element(*index);
            if !property.is_unknown() {
                resolved = Some(match resolved {
                    Some(current) => merge_exact_receiver_binding_shapes(current, property),
                    None => property,
                });
            }
            if !element.is_unknown() {
                resolved = Some(match resolved {
                    Some(current) => merge_exact_receiver_binding_shapes(current, element),
                    None => element,
                });
            }
        }
        if selection.any_property {
            if let Some(next) = target.merged_known_properties() {
                resolved = Some(match resolved {
                    Some(current) => merge_exact_receiver_binding_shapes(current, next),
                    None => next,
                });
            }
            if let Some(next) = target.merged_numeric_index() {
                resolved = Some(match resolved {
                    Some(current) => merge_exact_receiver_binding_shapes(current, next),
                    None => next,
                });
            }
        } else if selection.numeric_index {
            if let Some(next) = target.merged_numeric_index() {
                resolved = Some(match resolved {
                    Some(current) => merge_exact_receiver_binding_shapes(current, next),
                    None => next,
                });
            }
        }
        resolved.unwrap_or_else(ExactReceiverBindingShape::unknown)
    }

    fn indexed_access_pattern_shape_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let Some((target, index)) = indexed_access_type_parts(node) else {
            return PatternBindingShape::unknown();
        };
        let target_shape = self.binding_shape_from_type_node_with_bindings(
            target,
            scope,
            visiting,
            type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_node_with_bindings(
            index,
            scope,
            visiting,
            type_arguments,
        );
        self.indexed_access_pattern_shape_from_selection(&target_shape, &selection)
    }

    fn indexed_access_receiver_shape_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        let Some((target, index)) = indexed_access_type_parts(node) else {
            return ExactReceiverBindingShape::unknown();
        };
        let target_shape = self.receiver_binding_shape_from_type_node_with_bindings(
            target,
            scope,
            visiting,
            type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_node_with_bindings(
            index,
            scope,
            visiting,
            type_arguments,
        );
        self.indexed_access_receiver_shape_from_selection(&target_shape, &selection)
    }

    fn binding_shape_from_type_literal_text_with_bindings(
        &self,
        body: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> PatternBindingShape {
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for member in split_top_level_member_texts(body) {
            let member = member.trim();
            if member.is_empty() {
                continue;
            }
            if let Some((kind, value_text)) = parse_type_literal_index_signature_text(member) {
                let shape = self.binding_shape_from_type_text_with_bindings(
                    value_text,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                match kind {
                    TypeLiteralIndexKind::String => {
                        string_index = merge_indexed_pattern_shape(string_index, shape);
                    }
                    TypeLiteralIndexKind::Number => {
                        numeric_index = merge_indexed_pattern_shape(numeric_index, shape);
                    }
                }
                continue;
            }
            if let Some((name, ty_text, optional)) = split_type_literal_property_text(member) {
                let shape = self.binding_shape_from_type_text_with_bindings(
                    ty_text,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                let shape = if optional {
                    shape.with_optional()
                } else {
                    shape
                };
                properties.insert(name, shape);
                continue;
            }
            if let Some(name) = type_literal_method_name(member) {
                properties.insert(
                    name,
                    PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::FUNCTION)),
                );
            }
        }
        PatternBindingShape::object_with_indexes(properties, string_index, numeric_index)
    }

    fn receiver_binding_shape_from_type_literal_text_with_bindings(
        &self,
        body: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> ExactReceiverBindingShape {
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for member in split_top_level_member_texts(body) {
            let member = member.trim();
            if member.is_empty() {
                continue;
            }
            if let Some((kind, value_text)) = parse_type_literal_index_signature_text(member) {
                let shape = self.receiver_binding_shape_from_type_text_with_bindings(
                    value_text,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                match kind {
                    TypeLiteralIndexKind::String => {
                        string_index = merge_indexed_receiver_shape(string_index, shape);
                    }
                    TypeLiteralIndexKind::Number => {
                        numeric_index = merge_indexed_receiver_shape(numeric_index, shape);
                    }
                }
                continue;
            }
            let Some((name, ty_text, _optional)) = split_type_literal_property_text(member) else {
                continue;
            };
            properties.insert(
                name,
                self.receiver_binding_shape_from_type_text_with_bindings(
                    ty_text,
                    scope,
                    visiting,
                    outer_type_arguments,
                ),
            );
        }
        ExactReceiverBindingShape::object_with_indexes(
            None,
            properties,
            string_index,
            numeric_index,
        )
    }

    fn binding_shape_from_mapped_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<PatternBindingShape> {
        let mapped = parse_mapped_type_text(text)?;
        let Some(keys) = self.mapped_type_keys_from_type_text_with_bindings(
            mapped.key_source_text,
            scope,
            visiting,
            outer_type_arguments,
        ) else {
            return Some(PatternBindingShape::from_type(CheckedType::Known(
                TrackedTypeSet::OBJECT,
            )));
        };
        let Some(value_text) = mapped.value_text else {
            return Some(PatternBindingShape::object(BTreeMap::new()));
        };
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for key in keys {
            let key_argument = key.instantiated_argument(mapped.parameter_name);
            let local_type_arguments =
                self.combined_type_argument_bindings(&[key_argument], outer_type_arguments);
            let remapped_keys = mapped
                .remap_text
                .map(|remap_text| {
                    self.mapped_type_keys_from_type_text_with_bindings(
                        remap_text,
                        scope,
                        visiting,
                        &local_type_arguments,
                    )
                })
                .unwrap_or_else(|| Some(vec![key.clone()]));
            let Some(remapped_keys) = remapped_keys else {
                return Some(PatternBindingShape::from_type(CheckedType::Known(
                    TrackedTypeSet::OBJECT,
                )));
            };
            let value_shape = self.binding_shape_from_type_text_with_bindings(
                value_text,
                scope,
                visiting,
                &local_type_arguments,
            );
            let value_shape = apply_mapped_optional_modifier(value_shape, mapped.optional_modifier);
            for remapped in remapped_keys {
                match remapped {
                    ExactMappedTypeKey::Property(property_name) => {
                        let merged = properties
                            .remove(&property_name)
                            .map(|current| {
                                merge_pattern_binding_shapes(current, value_shape.clone())
                            })
                            .unwrap_or_else(|| value_shape.clone());
                        properties.insert(property_name, merged);
                    }
                    ExactMappedTypeKey::Element(index) => {
                        let property_name = index.to_string();
                        let merged = properties
                            .remove(&property_name)
                            .map(|current| {
                                merge_pattern_binding_shapes(current, value_shape.clone())
                            })
                            .unwrap_or_else(|| value_shape.clone());
                        properties.insert(property_name, merged);
                    }
                    ExactMappedTypeKey::StringIndex => {
                        string_index =
                            merge_indexed_pattern_shape(string_index, value_shape.clone());
                    }
                    ExactMappedTypeKey::NumericIndex => {
                        numeric_index =
                            merge_indexed_pattern_shape(numeric_index, value_shape.clone());
                    }
                }
            }
        }
        Some(PatternBindingShape::object_with_indexes(
            properties,
            string_index,
            numeric_index,
        ))
    }

    fn receiver_binding_shape_from_mapped_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<ExactReceiverBindingShape> {
        let mapped = parse_mapped_type_text(text)?;
        let Some(keys) = self.mapped_type_keys_from_type_text_with_bindings(
            mapped.key_source_text,
            scope,
            visiting,
            outer_type_arguments,
        ) else {
            return Some(ExactReceiverBindingShape::unknown());
        };
        let Some(value_text) = mapped.value_text else {
            return Some(ExactReceiverBindingShape::object(None, BTreeMap::new()));
        };
        let mut properties = BTreeMap::new();
        let mut string_index = None;
        let mut numeric_index = None;
        for key in keys {
            let key_argument = key.instantiated_argument(mapped.parameter_name);
            let local_type_arguments =
                self.combined_type_argument_bindings(&[key_argument], outer_type_arguments);
            let remapped_keys = mapped
                .remap_text
                .map(|remap_text| {
                    self.mapped_type_keys_from_type_text_with_bindings(
                        remap_text,
                        scope,
                        visiting,
                        &local_type_arguments,
                    )
                })
                .unwrap_or_else(|| Some(vec![key.clone()]));
            let Some(remapped_keys) = remapped_keys else {
                return Some(ExactReceiverBindingShape::unknown());
            };
            let value_shape = self.receiver_binding_shape_from_type_text_with_bindings(
                value_text,
                scope,
                visiting,
                &local_type_arguments,
            );
            for remapped in remapped_keys {
                match remapped {
                    ExactMappedTypeKey::Property(property_name) => {
                        let merged = properties
                            .remove(&property_name)
                            .map(|current| {
                                merge_exact_receiver_binding_shapes(current, value_shape.clone())
                            })
                            .unwrap_or_else(|| value_shape.clone());
                        properties.insert(property_name, merged);
                    }
                    ExactMappedTypeKey::Element(index) => {
                        let property_name = index.to_string();
                        let merged = properties
                            .remove(&property_name)
                            .map(|current| {
                                merge_exact_receiver_binding_shapes(current, value_shape.clone())
                            })
                            .unwrap_or_else(|| value_shape.clone());
                        properties.insert(property_name, merged);
                    }
                    ExactMappedTypeKey::StringIndex => {
                        string_index =
                            merge_indexed_receiver_shape(string_index, value_shape.clone());
                    }
                    ExactMappedTypeKey::NumericIndex => {
                        numeric_index =
                            merge_indexed_receiver_shape(numeric_index, value_shape.clone());
                    }
                }
            }
        }
        Some(ExactReceiverBindingShape::object_with_indexes(
            None,
            properties,
            string_index,
            numeric_index,
        ))
    }

    fn mapped_type_keys_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<Vec<ExactMappedTypeKey>> {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return exact_mapped_type_keys_from_selection(&argument.selection);
        }
        if let Some(branches) =
            self.conditional_branches_with_bindings(text, scope, visiting, outer_type_arguments)
        {
            let mut merged = Vec::new();
            for branch in branches {
                let Some(keys) = self.mapped_type_keys_from_type_text_with_bindings(
                    branch.branch_text,
                    scope,
                    visiting,
                    &branch.type_arguments,
                ) else {
                    return None;
                };
                for key in keys {
                    if !merged.contains(&key) {
                        merged.push(key);
                    }
                }
            }
            return Some(merged);
        }
        let selection = self.indexed_access_selection_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        if let Some(keys) = exact_mapped_type_keys_from_selection(&selection) {
            return Some(keys);
        }
        None
    }

    fn resolve_type_name_symbol_text(&self, text: &str, scope: ScopeId) -> Option<SymbolId> {
        let text = strip_top_level_type_arguments(text.trim());
        if text.is_empty() {
            return None;
        }
        if let Some(symbol) = self.bound.resolve_symbol(scope, text).filter(|symbol| {
            self.bound
                .symbol(*symbol)
                .spaces
                .contains(SymbolSpaces::TYPE)
        }) {
            return Some(symbol);
        }
        let mut visiting = BTreeSet::new();
        let mut segments = text
            .split('.')
            .map(str::trim)
            .filter(|segment| !segment.is_empty());
        let first = segments.next()?;
        let mut symbol = self.bound.resolve_symbol(scope, first)?;
        symbol = self
            .resolve_import_equals_target_symbol_with_visiting(symbol, &mut visiting)
            .unwrap_or(symbol);
        for segment in segments {
            symbol = self
                .namespace_exported_type_symbol_candidates(symbol, segment)
                .into_iter()
                .next()?;
            symbol = self
                .resolve_import_equals_target_symbol_with_visiting(symbol, &mut visiting)
                .unwrap_or(symbol);
        }
        self.bound
            .symbol(symbol)
            .spaces
            .contains(SymbolSpaces::TYPE)
            .then_some(symbol)
    }

    fn instantiated_type_arguments_from_text(
        &self,
        text: &str,
        scope: ScopeId,
        parameters: &[GenericTypeParameter],
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<InstantiatedTypeArgument> {
        let explicit_argument_texts = split_top_level_type_argument_texts(text);
        let mut instantiated = Vec::with_capacity(parameters.len());
        for (index, parameter) in parameters.iter().enumerate() {
            let available =
                self.combined_type_argument_bindings(&instantiated, outer_type_arguments);
            let argument = if let Some(argument_text) = explicit_argument_texts.get(index) {
                self.parse_instantiated_type_argument_text(
                    &parameter.name,
                    argument_text,
                    scope,
                    visiting,
                    &available,
                )
            } else {
                self.fallback_type_argument(
                    parameter,
                    visiting,
                    &instantiated,
                    outer_type_arguments,
                )
            };
            instantiated.push(argument);
        }
        instantiated
    }

    fn parse_type_node(&self, node: &GreenNode) -> CheckedType {
        match node.kind() {
            SyntaxNodeKind::TypeReference => self.parse_type_reference(node),
            SyntaxNodeKind::UnionType => direct_child_nodes(node)
                .map(|child| self.parse_type_node(child))
                .fold(CheckedType::Never, |acc, ty| acc.join(ty)),
            SyntaxNodeKind::IntersectionType => {
                let mut members = direct_child_nodes(node).map(|child| self.parse_type_node(child));
                let Some(first) = members.next() else {
                    return CheckedType::Unknown;
                };
                members.fold(first, |acc, ty| acc.intersect(ty))
            }
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| self.parse_type_node(child))
                .unwrap_or(CheckedType::Unknown),
            SyntaxNodeKind::LiteralType => literal_type(node),
            SyntaxNodeKind::ArrayType
            | SyntaxNodeKind::TupleType
            | SyntaxNodeKind::TypeLiteral
            | SyntaxNodeKind::IndexedAccessType => CheckedType::Known(TrackedTypeSet::OBJECT),
            SyntaxNodeKind::FunctionType | SyntaxNodeKind::ConstructorType => {
                CheckedType::Known(TrackedTypeSet::FUNCTION)
            }
            _ => CheckedType::Unknown,
        }
    }

    fn parse_type_reference(&self, node: &GreenNode) -> CheckedType {
        let Some(type_name) = direct_child_nodes(node).next() else {
            return CheckedType::Unknown;
        };
        let Some(text) = self.source.text_for_span(type_name.span()) else {
            return CheckedType::Unknown;
        };
        let text = text.trim();
        match text {
            "string" => CheckedType::Known(TrackedTypeSet::STRING),
            "number" => CheckedType::Known(TrackedTypeSet::NUMBER),
            "boolean" => CheckedType::Known(TrackedTypeSet::BOOLEAN),
            "null" => CheckedType::Known(TrackedTypeSet::NULL),
            "undefined" | "void" => CheckedType::Known(TrackedTypeSet::UNDEFINED),
            "object" => CheckedType::Known(TrackedTypeSet::OBJECT),
            "any" => CheckedType::Any,
            "unknown" => CheckedType::Unknown,
            "never" => CheckedType::Never,
            _ => {
                let mut visiting = BTreeSet::new();
                self.resolve_symbol_type_reference(node, self.bound.root_scope, &mut visiting)
                    .unwrap_or(CheckedType::Unknown)
            }
        }
    }

    fn resolve_symbol_type_reference(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> Option<CheckedType> {
        self.resolve_symbol_type_reference_with_bindings(node, scope, visiting, &[])
    }

    fn resolve_symbol_type_reference_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<CheckedType> {
        let symbol = self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
        let symbol_type_parameters = self.symbol_type_parameters(symbol);
        if type_arguments.is_empty()
            && type_reference_argument_texts(self.source, node).is_empty()
            && symbol_type_parameters.is_empty()
        {
            let ty = self.resolve_symbol_checked_type(symbol, visiting);
            return (!matches!(ty, CheckedType::Unknown)).then_some(ty);
        }
        let instantiated = self.instantiated_type_arguments_from_reference(
            node,
            scope,
            &symbol_type_parameters,
            visiting,
            type_arguments,
        );
        let ty = self.resolve_symbol_checked_type_with_bindings(symbol, visiting, &instantiated);
        (!matches!(ty, CheckedType::Unknown)).then_some(ty)
    }

    fn instantiated_type_argument_from_type_node(
        &self,
        name: &str,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> InstantiatedTypeArgument {
        let ty = self.parse_type_node_with_symbols_and_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let shape = self.binding_shape_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let receiver_shape = self.receiver_binding_shape_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let distribution_variants = self
            .instantiated_type_argument_variants_from_type_node_with_bindings(
                node,
                scope,
                visiting,
                outer_type_arguments,
            );
        InstantiatedTypeArgument::from_parts(
            name.to_string(),
            ty,
            shape,
            receiver_shape,
            selection,
            distribution_variants,
        )
    }

    fn instantiated_type_argument_variants_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<InstantiatedTypeArgumentVariant> {
        let Some(text) = self.source.text_for_span(node.span()) else {
            return Vec::new();
        };
        self.instantiated_type_argument_variants_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        )
    }

    fn instantiated_type_argument_variants_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<InstantiatedTypeArgumentVariant> {
        let text = strip_enclosing_type_parens(text.trim());
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == text)
        {
            return argument.distribution_variants.clone();
        }

        let union_parts = split_top_level_text(text, b'|');
        if union_parts.len() > 1 {
            let mut variants = Vec::with_capacity(union_parts.len());
            for part in union_parts {
                push_unique_type_argument_distribution_variant(
                    &mut variants,
                    self.instantiated_type_argument_variant_from_type_text_with_bindings(
                        part,
                        scope,
                        visiting,
                        outer_type_arguments,
                    ),
                );
            }
            return variants;
        }

        if let Some(symbol) = self.resolve_type_name_symbol_text(text, scope) {
            let symbol_type_parameters = self.symbol_type_parameters(symbol);
            let arguments = self.instantiated_type_arguments_from_text(
                text,
                scope,
                &symbol_type_parameters,
                visiting,
                outer_type_arguments,
            );
            if let Some((target, target_scope)) = self.type_alias_target_for_symbol(symbol)
                && target.kind() == SyntaxNodeKind::UnionType
            {
                let mut variants = Vec::new();
                for part in
                    direct_child_nodes(target).filter(|child| is_type_syntax_kind(child.kind()))
                {
                    push_unique_type_argument_distribution_variant(
                        &mut variants,
                        self.instantiated_type_argument_variant_from_type_node_with_bindings(
                            part,
                            target_scope,
                            visiting,
                            &arguments,
                        ),
                    );
                }
                if !variants.is_empty() {
                    return variants;
                }
            }
        }

        Vec::new()
    }

    fn instantiated_type_argument_variant_from_type_node_with_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> InstantiatedTypeArgumentVariant {
        let ty = self.parse_type_node_with_symbols_and_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let shape = self.binding_shape_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let receiver_shape = self.receiver_binding_shape_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_node_with_bindings(
            node,
            scope,
            visiting,
            outer_type_arguments,
        );
        InstantiatedTypeArgumentVariant::from_parts(ty, shape, receiver_shape, selection)
    }

    fn instantiated_type_argument_variant_from_type_text_with_bindings(
        &self,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> InstantiatedTypeArgumentVariant {
        let ty = self.parse_type_text_with_bindings(text, scope, visiting, outer_type_arguments);
        let shape = self.binding_shape_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        let receiver_shape = self.receiver_binding_shape_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        InstantiatedTypeArgumentVariant::from_parts(ty, shape, receiver_shape, selection)
    }

    fn conditional_branches_with_bindings<'b>(
        &self,
        text: &'b str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<Vec<ResolvedConditionalBranch<'b>>> {
        let (check_text, constraint_text, when_true_text, when_false_text) =
            split_top_level_conditional_type_text(text)?;
        if let Some(argument) = outer_type_arguments
            .iter()
            .find(|argument| argument.name == check_text)
        {
            if matches!(argument.ty, CheckedType::Never) {
                return Some(Vec::new());
            }
            if argument.distribution_variants.len() <= 1 {
                let check_type = argument.ty;
                let constraint_type = self.parse_type_text_with_bindings(
                    constraint_text,
                    scope,
                    visiting,
                    outer_type_arguments,
                );
                return Some(vec![ResolvedConditionalBranch {
                    branch_text: if self.types_are_compatible(constraint_type, check_type) {
                        when_true_text
                    } else {
                        when_false_text
                    },
                    type_arguments: outer_type_arguments.to_vec(),
                }]);
            }
            let mut branches = Vec::new();
            for variant in &argument.distribution_variants {
                let local_bindings = self.combined_type_argument_bindings(
                    &[variant.instantiate(&argument.name)],
                    outer_type_arguments,
                );
                let constraint_type = self.parse_type_text_with_bindings(
                    constraint_text,
                    scope,
                    visiting,
                    &local_bindings,
                );
                let branch_text = if self.types_are_compatible(constraint_type, variant.ty) {
                    when_true_text
                } else {
                    when_false_text
                };
                branches.push(ResolvedConditionalBranch {
                    branch_text,
                    type_arguments: local_bindings,
                });
            }
            return Some(branches);
        }

        let check_type =
            self.parse_type_text_with_bindings(check_text, scope, visiting, outer_type_arguments);
        let constraint_type = self.parse_type_text_with_bindings(
            constraint_text,
            scope,
            visiting,
            outer_type_arguments,
        );
        Some(vec![ResolvedConditionalBranch {
            branch_text: if self.types_are_compatible(constraint_type, check_type) {
                when_true_text
            } else {
                when_false_text
            },
            type_arguments: outer_type_arguments.to_vec(),
        }])
    }

    fn parse_instantiated_type_argument_text(
        &self,
        name: &str,
        text: &str,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> InstantiatedTypeArgument {
        let ty = self.parse_type_text_with_bindings(text, scope, visiting, outer_type_arguments);
        let shape = self.binding_shape_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        let receiver_shape = self.receiver_binding_shape_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        let selection = self.indexed_access_selection_from_type_text_with_bindings(
            text,
            scope,
            visiting,
            outer_type_arguments,
        );
        let distribution_variants = self
            .instantiated_type_argument_variants_from_type_text_with_bindings(
                text,
                scope,
                visiting,
                outer_type_arguments,
            );
        InstantiatedTypeArgument::from_parts(
            name.to_string(),
            ty,
            shape,
            receiver_shape,
            selection,
            distribution_variants,
        )
    }

    fn combined_type_argument_bindings(
        &self,
        local_type_arguments: &[InstantiatedTypeArgument],
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> Vec<InstantiatedTypeArgument> {
        let mut combined = local_type_arguments.to_vec();
        for argument in outer_type_arguments {
            if combined.iter().all(|local| local.name != argument.name) {
                combined.push(argument.clone());
            }
        }
        combined
    }

    fn fallback_type_argument(
        &self,
        parameter: &GenericTypeParameter,
        visiting: &mut BTreeSet<SymbolId>,
        local_type_arguments: &[InstantiatedTypeArgument],
        outer_type_arguments: &[InstantiatedTypeArgument],
    ) -> InstantiatedTypeArgument {
        let available =
            self.combined_type_argument_bindings(local_type_arguments, outer_type_arguments);
        if let Some(default) = &parameter.default {
            return self.parse_instantiated_type_argument_text(
                &parameter.name,
                &default.text,
                default.scope,
                visiting,
                &available,
            );
        }
        if let Some(constraint) = &parameter.constraint {
            return self.parse_instantiated_type_argument_text(
                &parameter.name,
                &constraint.text,
                constraint.scope,
                visiting,
                &available,
            );
        }
        InstantiatedTypeArgument::from_type(parameter.name.clone(), CheckedType::Unknown)
    }

    fn resolve_symbol_checked_type(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> CheckedType {
        self.resolve_symbol_checked_type_with_bindings(symbol, visiting, &[])
    }

    fn resolve_symbol_checked_type_with_bindings(
        &self,
        symbol: SymbolId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> CheckedType {
        if !visiting.insert(symbol) {
            return CheckedType::Unknown;
        }

        let mut resolved = CheckedType::Never;
        let mut saw_typed_declaration = false;
        for declaration_id in &self.bound.symbol(symbol).declarations {
            let declaration = self.bound.declaration(*declaration_id);
            let Some(declaration_type) = self.declaration_checked_type(
                *declaration_id,
                declaration,
                visiting,
                type_arguments,
            ) else {
                continue;
            };
            saw_typed_declaration = true;
            resolved = resolved.join(declaration_type);
        }

        visiting.remove(&symbol);
        if saw_typed_declaration {
            resolved
        } else {
            self.checked.declared_type(symbol)
        }
    }

    fn declaration_checked_type(
        &self,
        _declaration_id: super::binder::DeclarationId,
        declaration: &super::binder::Declaration,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> Option<CheckedType> {
        match declaration.kind {
            DeclarationKind::Class | DeclarationKind::Interface => {
                Some(CheckedType::Known(TrackedTypeSet::OBJECT))
            }
            DeclarationKind::Enum => Some(CheckedType::Known(TrackedTypeSet::NUMBER)),
            DeclarationKind::TypeAlias => self
                .find_named_declaration_node(
                    SyntaxNodeKind::TypeAliasDeclaration,
                    &declaration.name,
                )
                .and_then(type_alias_target_node)
                .map(|target| {
                    self.parse_type_node_with_symbols_and_bindings(
                        target,
                        declaration.scope,
                        visiting,
                        type_arguments,
                    )
                }),
            _ => None,
        }
    }

    fn parse_type_node_with_symbols(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
    ) -> CheckedType {
        self.parse_type_node_with_symbols_and_bindings(node, scope, visiting, &[])
    }

    fn parse_type_node_with_symbols_and_bindings(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        visiting: &mut BTreeSet<SymbolId>,
        type_arguments: &[InstantiatedTypeArgument],
    ) -> CheckedType {
        match node.kind() {
            SyntaxNodeKind::TypeReference => self
                .instantiated_type_argument_for_reference(node, type_arguments)
                .map(|argument| argument.ty)
                .or_else(|| {
                    let symbol =
                        self.resolve_type_name_symbol(type_reference_name_node(node)?, scope)?;
                    if type_arguments.is_empty()
                        && type_reference_argument_texts(self.source, node).is_empty()
                        && self.symbol_type_parameters(symbol).is_empty()
                    {
                        self.resolve_symbol_type_reference(node, scope, visiting)
                    } else {
                        self.resolve_symbol_type_reference_with_bindings(
                            node,
                            scope,
                            visiting,
                            type_arguments,
                        )
                    }
                })
                .unwrap_or_else(|| self.parse_type_reference(node)),
            SyntaxNodeKind::UnionType => direct_child_nodes(node)
                .map(|child| {
                    self.parse_type_node_with_symbols_and_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .fold(CheckedType::Never, |acc, ty| acc.join(ty)),
            SyntaxNodeKind::IntersectionType => {
                let mut members = direct_child_nodes(node).map(|child| {
                    self.parse_type_node_with_symbols_and_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                });
                let Some(first) = members.next() else {
                    return CheckedType::Unknown;
                };
                members.fold(first, |acc, ty| acc.intersect(ty))
            }
            SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
                .next()
                .map(|child| {
                    self.parse_type_node_with_symbols_and_bindings(
                        child,
                        scope,
                        visiting,
                        type_arguments,
                    )
                })
                .unwrap_or(CheckedType::Unknown),
            SyntaxNodeKind::IndexedAccessType => self
                .indexed_access_pattern_shape_from_type_node_with_bindings(
                    node,
                    scope,
                    visiting,
                    type_arguments,
                )
                .ty(),
            SyntaxNodeKind::ConditionalType | SyntaxNodeKind::MappedType => self
                .source
                .text_for_span(node.span())
                .map(|text| {
                    self.parse_type_text_with_bindings(text, scope, visiting, type_arguments)
                })
                .unwrap_or(CheckedType::Unknown),
            SyntaxNodeKind::TypeOperator => {
                let Some(operand) = direct_child_nodes(node).next() else {
                    return CheckedType::Unknown;
                };
                match first_direct_significant_token(node).map(|token| token.kind) {
                    Some(TokenKind::KeyofKeyword) => self.keyof_type_from_binding_shape(
                        &self.binding_shape_from_type_node_with_bindings(
                            operand,
                            scope,
                            visiting,
                            type_arguments,
                        ),
                    ),
                    _ => CheckedType::Unknown,
                }
            }
            _ => self.parse_type_node(node),
        }
    }

    fn find_named_declaration_node(&self, kind: SyntaxNodeKind, name: &str) -> Option<&GreenNode> {
        find_named_declaration_node(self.source, self.parsed.root.as_ref(), kind, name)
    }

    fn resolve_identifier(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> (Option<String>, Option<SymbolId>) {
        let name = identifier_text(self.source, node);
        let symbol = name
            .as_deref()
            .and_then(|name| self.bound.resolve_symbol(scope, name));
        (name, symbol)
    }

    fn identifier_symbol(&self, node: &GreenNode, scope: ScopeId) -> Option<SymbolId> {
        self.resolve_identifier(node, scope).1
    }

    fn flow_target_for_expression(&self, node: &GreenNode, scope: ScopeId) -> Option<FlowTarget> {
        if let Some(child) = transparent_expression_child(node) {
            return self.flow_target_for_expression(child, scope);
        }
        match node.kind() {
            SyntaxNodeKind::IdentifierExpression => {
                self.identifier_symbol(node, scope).map(FlowTarget::Symbol)
            }
            SyntaxNodeKind::MemberExpression => {
                let (receiver, member_name) = member_expression_parts(self.source, node)?;
                match self.flow_target_for_expression(receiver, scope)? {
                    FlowTarget::Symbol(root) => Some(FlowTarget::Path(PropertyPath::from_member(
                        root,
                        member_name,
                    ))),
                    FlowTarget::Path(path) => Some(FlowTarget::Path(path.append(member_name))),
                }
            }
            _ => None,
        }
    }

    fn comparison_target(&self, node: &GreenNode, scope: ScopeId) -> Option<FlowTarget> {
        self.flow_target_for_expression(node, scope)
    }

    fn property_path_for_expression(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<PropertyPath> {
        match self.flow_target_for_expression(node, scope)? {
            FlowTarget::Path(path) => Some(path),
            FlowTarget::Symbol(_) => None,
        }
    }

    fn predicate_signature_for_call<'b>(
        &self,
        node: &'b GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> Option<(PredicateSignature, &'b GreenNode)> {
        let (callee, arguments) = call_parts(node)?;
        let explicit_type_arguments = call_type_argument_texts(self.source, node);
        let signature = self
            .call_signature_candidates_for_callee(callee, scope, env)
            .and_then(|candidates| {
                let (visible, overload_surface) =
                    self.callable_candidates_for_kind(&candidates, CallableSignatureKind::Call);
                if overload_surface {
                    self.select_applicable_call_candidate(
                        &visible,
                        &arguments,
                        &explicit_type_arguments,
                        scope,
                        env,
                    )
                    .and_then(|candidate| candidate.record.predicate)
                } else {
                    visible
                        .first()
                        .and_then(|candidate| candidate.record.predicate)
                }
            })
            .or_else(|| {
                let callee_symbol =
                    self.exact_local_call_target_symbol_in_env(callee, scope, env)?;
                self.predicate_signatures.get(&callee_symbol).copied()
            })?;
        let argument = arguments.get(signature.parameter_index).copied()?;
        Some((signature, argument))
    }

    fn narrow_predicate_call_condition(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
        assume_true: bool,
    ) -> Option<Environment> {
        let Some((signature, argument)) = self.predicate_signature_for_call(node, scope, env)
        else {
            return Some(env.clone());
        };
        if signature.kind != PredicateFunctionKind::Boolean {
            return Some(env.clone());
        }
        self.apply_predicate_refinement(argument, scope, env, signature.refinement, assume_true)
    }

    fn apply_predicate_refinement(
        &self,
        argument: &GreenNode,
        scope: ScopeId,
        env: &Environment,
        refinement: PredicateRefinement,
        assume_true: bool,
    ) -> Option<Environment> {
        match refinement {
            PredicateRefinement::Truthy => self.narrow_condition(argument, scope, env, assume_true),
            PredicateRefinement::Type(asserted) => {
                let Some(target) = self.comparison_target(argument, scope) else {
                    return Some(env.clone());
                };
                let current = self.current_target_type(env, &target);
                let refined = if assume_true {
                    current.intersect(asserted)
                } else {
                    match asserted {
                        CheckedType::Known(types) => current.exclude(types),
                        CheckedType::Never => current,
                        _ => current,
                    }
                };
                self.refine_target(env, target, refined)
            }
        }
    }

    fn binding_symbol(&self, node: &GreenNode) -> Option<SymbolId> {
        let token = first_direct_significant_token(node)?;
        self.declaration_symbols
            .get(&(token.span.start().raw(), token.span.end().raw()))
            .copied()
    }

    fn typeof_target(&self, node: &GreenNode, scope: ScopeId) -> Option<FlowTarget> {
        if node.kind() != SyntaxNodeKind::UnaryExpression {
            return None;
        }
        if first_direct_significant_token(node).map(|token| token.kind)
            != Some(TokenKind::TypeofKeyword)
        {
            return None;
        }
        direct_child_nodes(node)
            .next()
            .and_then(|child| self.flow_target_for_expression(child, scope))
    }

    fn static_shape_for_symbol(&self, symbol: SymbolId) -> PatternBindingShape {
        if let Some(shape) = self.binding_shapes.get(&symbol) {
            return shape.clone();
        }
        let mut visiting = BTreeSet::new();
        if let Some(shape) = self.portable_binding_shape_from_texts(symbol, &mut visiting, &[]) {
            return shape;
        }
        if let Some(receiver_type) = self.receiver_bindings.get(&symbol).copied() {
            let mut visiting = BTreeSet::new();
            let shape = self.resolve_symbol_binding_shape(receiver_type, &mut visiting);
            if !matches!(shape.ty(), CheckedType::Unknown) {
                return shape;
            }
        }
        if let Some(target) = self.resolve_import_equals_target_symbol(symbol) {
            if target != symbol {
                return self.static_shape_for_symbol(target);
            }
        }
        PatternBindingShape::from_type(self.checked.declared_type(symbol))
    }

    fn shape_for_symbol(&self, symbol: SymbolId, env: &Environment) -> PatternBindingShape {
        self.narrow_shape_to_type(
            env.symbol_shape(symbol, &self.static_shape_for_symbol(symbol)),
            self.current_symbol_type(env, symbol),
        )
    }

    fn static_call_target_alias(&self, symbol: SymbolId) -> Option<SymbolId> {
        if self.symbol_has_exact_local_call_target(symbol) {
            Some(symbol)
        } else {
            self.call_target_aliases.get(&symbol).copied().or_else(|| {
                self.resolve_import_equals_target_symbol(symbol)
                    .filter(|target| self.symbol_has_exact_local_call_target(*target))
            })
        }
    }

    fn current_call_target_alias(&self, symbol: SymbolId, env: &Environment) -> Option<SymbolId> {
        env.call_target_alias(symbol, self.static_call_target_alias(symbol))
    }

    fn static_receiver_binding_shape(&self, symbol: SymbolId) -> ExactReceiverBindingShape {
        if let Some(shape) = self.receiver_binding_shapes.get(&symbol) {
            return shape.clone();
        }
        let mut visiting = BTreeSet::new();
        if let Some(shape) =
            self.portable_receiver_binding_shape_from_texts(symbol, &mut visiting, &[])
        {
            return shape;
        }
        if let Some(receiver_type) = self.receiver_bindings.get(&symbol).copied() {
            let mut visiting = BTreeSet::new();
            return self.resolve_symbol_receiver_binding_shape(receiver_type, &mut visiting);
        }
        if let Some(target) = self.resolve_import_equals_target_symbol(symbol) {
            if target != symbol {
                return self.static_receiver_binding_shape(target);
            }
        }
        ExactReceiverBindingShape::unknown()
    }

    fn current_receiver_binding_shape(
        &self,
        symbol: SymbolId,
        env: &Environment,
    ) -> ExactReceiverBindingShape {
        env.receiver_binding_shape(symbol, &self.static_receiver_binding_shape(symbol))
    }

    fn shape_for_property_path(
        &self,
        path: &PropertyPath,
        env: &Environment,
    ) -> PatternBindingShape {
        let mut shape = self.shape_for_symbol(path.root, env);
        for member in &path.members {
            shape = shape.property(member);
        }
        self.narrow_shape_to_type(shape, self.current_path_type(env, path))
    }

    fn narrow_shape_to_type(
        &self,
        shape: PatternBindingShape,
        current: CheckedType,
    ) -> PatternBindingShape {
        match shape {
            PatternBindingShape::Object { .. } | PatternBindingShape::Array { .. }
                if !shape_supports_structure(current) =>
            {
                PatternBindingShape::from_type(current)
            }
            _ => shape.with_type(current),
        }
    }

    fn current_symbol_type(&self, env: &Environment, symbol: SymbolId) -> CheckedType {
        let fallback = if matches!(self.checked.declared_type(symbol), CheckedType::Unknown) {
            self.resolve_import_equals_target_symbol(symbol)
                .filter(|target| *target != symbol)
                .map(|target| self.current_symbol_type(env, target))
                .unwrap_or_else(|| self.checked.declared_type(symbol))
        } else {
            self.checked.declared_type(symbol)
        };
        env.symbol_type(symbol, fallback)
    }

    fn declared_path_type(&self, path: &PropertyPath) -> CheckedType {
        let mut shape = self.static_shape_for_symbol(path.root);
        for member in &path.members {
            shape = shape.property(member);
        }
        shape.ty()
    }

    fn current_path_type(&self, env: &Environment, path: &PropertyPath) -> CheckedType {
        env.path_type(path, self.declared_path_type(path))
    }

    fn current_target_type(&self, env: &Environment, target: &FlowTarget) -> CheckedType {
        match target {
            FlowTarget::Symbol(symbol) => self.current_symbol_type(env, *symbol),
            FlowTarget::Path(path) => self.current_path_type(env, path),
        }
    }

    fn write_target_type(&self, env: &mut Environment, target: &FlowTarget, ty: CheckedType) {
        match target {
            FlowTarget::Symbol(symbol) => env.insert_symbol(*symbol, ty),
            FlowTarget::Path(path) => env.insert_path(path.clone(), ty),
        }
    }

    fn refine_target(
        &self,
        env: &Environment,
        target: FlowTarget,
        ty: CheckedType,
    ) -> Option<Environment> {
        if matches!(ty, CheckedType::Never) {
            return None;
        }
        let mut env = env.clone();
        self.write_target_type(&mut env, &target, ty);
        Some(env)
    }

    fn typeof_tag_literal(&self, node: &GreenNode) -> Option<TypeofTag> {
        if node.kind() != SyntaxNodeKind::LiteralExpression {
            return None;
        }
        let token = first_direct_significant_token(node)?;
        if token.kind != TokenKind::StringLiteral || token.missing {
            return None;
        }
        let text = token_text(self.source, token)?;
        TypeofTag::parse(unquote_string_literal(&text))
    }

    fn nullish_literal(&self, node: &GreenNode) -> Option<NullishComparison> {
        match node.kind() {
            SyntaxNodeKind::LiteralExpression => {
                let token = first_direct_significant_token(node)?;
                match token.kind {
                    TokenKind::NullKeyword => Some(NullishComparison::Null),
                    _ => None,
                }
            }
            SyntaxNodeKind::IdentifierExpression => {
                if identifier_text(self.source, node).as_deref() == Some("undefined") {
                    Some(NullishComparison::Undefined)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    fn seed_scope(&self, scope: ScopeId, mut env: Environment) -> Environment {
        for symbol in &self.bound.scope(scope).symbols {
            env.insert_symbol(*symbol, self.checked.declared_type(*symbol));
        }
        env
    }

    fn inferred_variable_declaration_type(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> CheckedType {
        let Some(initializer) = declaration_initializer(node) else {
            return CheckedType::Unknown;
        };
        let env = self.seed_scope(scope, Environment::new());
        self.infer_expression_type(initializer, scope, &env)
    }

    fn inferred_variable_declaration_shape(
        &self,
        node: &GreenNode,
        scope: ScopeId,
    ) -> Option<PatternBindingShape> {
        let initializer = declaration_initializer(node)?;
        let env = self.seed_scope(scope, Environment::new());
        Some(self.binding_shape_from_expression(initializer, scope, &env))
    }

    fn refine_inferred_callable_signatures(
        &mut self,
        node: &GreenNode,
        parent_scope: ScopeId,
        changed: &mut bool,
    ) {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Block, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, scope, changed);
                }
            }
            SyntaxNodeKind::CatchClause => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Catch, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, scope, changed);
                }
            }
            SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::FunctionExpression
            | SyntaxNodeKind::ArrowFunctionExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Function, node.span())
                    .unwrap_or(parent_scope);
                self.refine_function_callable_signature(node, scope, changed);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, scope, changed);
                }
            }
            SyntaxNodeKind::ClassDeclaration | SyntaxNodeKind::ClassExpression => {
                let scope = self
                    .find_child_scope(parent_scope, ScopeKind::Class, node.span())
                    .unwrap_or(parent_scope);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, scope, changed);
                }
            }
            SyntaxNodeKind::NamespaceDeclaration => {
                let scope = self.namespace_declaration_scope(node, parent_scope);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, scope, changed);
                }
            }
            SyntaxNodeKind::VariableDeclaration => {
                self.refine_binding_callable_signature(node, parent_scope, changed);
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, parent_scope, changed);
                }
            }
            _ => {
                for child in direct_child_nodes(node) {
                    self.refine_inferred_callable_signatures(child, parent_scope, changed);
                }
            }
        }
    }

    fn refine_function_callable_signature(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        changed: &mut bool,
    ) {
        if declared_type_node(node).is_some() || self.extract_predicate_signature(node).is_some() {
            return;
        }
        let Some(symbol) = direct_child_nodes(node)
            .find(|child| child.kind() == SyntaxNodeKind::BindingIdentifier)
            .and_then(|child| self.binding_symbol(child))
        else {
            return;
        };
        let inferred = self.inferred_callable_return_type(node, scope);
        self.update_inferred_callable_signature(symbol, inferred, changed);
    }

    fn refine_binding_callable_signature(
        &mut self,
        node: &GreenNode,
        scope: ScopeId,
        changed: &mut bool,
    ) {
        if declared_type_node(node).is_some() {
            return;
        }
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return;
        };
        if target.kind() != SyntaxNodeKind::BindingIdentifier {
            return;
        }
        let Some(symbol) = self.binding_symbol(target) else {
            return;
        };
        let Some(initializer) = declaration_initializer(node) else {
            return;
        };
        if !matches!(
            initializer.kind(),
            SyntaxNodeKind::FunctionExpression | SyntaxNodeKind::ArrowFunctionExpression
        ) {
            return;
        }
        let function_scope = self
            .find_child_scope(scope, ScopeKind::Function, initializer.span())
            .unwrap_or(scope);
        let inferred = self.inferred_callable_return_type(initializer, function_scope);
        self.update_inferred_callable_signature(symbol, inferred, changed);
    }

    fn update_inferred_callable_signature(
        &mut self,
        symbol: SymbolId,
        inferred: CheckedType,
        changed: &mut bool,
    ) {
        let Some(records) = self.callable_signatures.get_mut(&symbol) else {
            return;
        };
        for record in records.iter_mut() {
            if record.return_type_node.is_some() || record.predicate.is_some() {
                continue;
            }
            let next_return_type = SignatureType::concrete(inferred);
            if record.signature.return_type != next_return_type {
                record.signature.return_type = next_return_type;
                *changed = true;
            }
            let next_shape = PatternBindingShape::from_type(inferred);
            if record.portable_return_shape.as_ref() != Some(&next_shape) {
                record.portable_return_shape = Some(next_shape);
                record.portable_return_receiver_shape = Some(ExactReceiverBindingShape::unknown());
                *changed = true;
            }
        }
    }

    fn inferred_callable_return_type(&self, node: &GreenNode, scope: ScopeId) -> CheckedType {
        let env = self.seed_scope(scope, Environment::new());
        let mut outcomes = Vec::new();
        let mut reachable = true;
        for child in direct_child_nodes(node) {
            match child.kind() {
                SyntaxNodeKind::BlockStatement => {
                    let summary = self.inferred_return_summary_for_block(child, scope, env.clone());
                    outcomes.extend(summary.outcomes.iter().copied());
                    reachable = summary.flow.reachable;
                    break;
                }
                SyntaxNodeKind::ParameterList
                | SyntaxNodeKind::BindingIdentifier
                | SyntaxNodeKind::TypeParameterList
                | SyntaxNodeKind::TypeAnnotation => {}
                _ => {
                    outcomes.push(self.infer_expression_type(child, scope, &env));
                    reachable = false;
                    break;
                }
            }
        }
        if reachable {
            outcomes.push(CheckedType::Known(TrackedTypeSet::UNDEFINED));
        }
        self.finalize_inferred_return_type(outcomes)
    }

    fn finalize_inferred_return_type(&self, outcomes: Vec<CheckedType>) -> CheckedType {
        let mut unique = Vec::new();
        for ty in outcomes {
            if !unique.contains(&ty) {
                unique.push(ty);
            }
        }
        match unique.as_slice() {
            [] => CheckedType::Unknown,
            [only] => *only,
            values if values.iter().any(|ty| matches!(ty, CheckedType::Any)) => CheckedType::Any,
            values
                if values
                    .iter()
                    .any(|ty| matches!(ty, CheckedType::Unknown | CheckedType::UnknownNonNull)) =>
            {
                CheckedType::Unknown
            }
            _ => CheckedType::Any,
        }
    }

    fn inferred_return_summary_for_block(
        &self,
        node: &GreenNode,
        parent_scope: ScopeId,
        env: Environment,
    ) -> InferredReturnSummary {
        let scope = self
            .find_child_scope(parent_scope, ScopeKind::Block, node.span())
            .unwrap_or(parent_scope);
        let env = if scope == parent_scope {
            env
        } else {
            self.seed_scope(scope, env)
        };
        let mut summary = InferredReturnSummary::reachable(env);
        for child in direct_child_nodes(node) {
            if !summary.flow.reachable {
                break;
            }
            let next = self.inferred_return_summary_for_statement(
                child,
                scope,
                summary.flow.env.clone(),
            );
            summary.extend_outcomes(&next.outcomes);
            summary.flow = next.flow;
        }
        if scope != parent_scope {
            summary.flow.env = self.strip_scope(scope, summary.flow.env.clone());
        }
        summary
    }

    fn inferred_return_summary_for_statement(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: Environment,
    ) -> InferredReturnSummary {
        match node.kind() {
            SyntaxNodeKind::BlockStatement => {
                self.inferred_return_summary_for_block(node, scope, env)
            }
            SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::VariableDeclarationList => {
                InferredReturnSummary::reachable(
                    self.infer_variable_declaration_list_environment(node, scope, env),
                )
            }
            SyntaxNodeKind::ExpressionStatement => {
                let env = if let Some(child) = direct_child_nodes(node).next() {
                    self.infer_expression_environment(child, scope, env)
                } else {
                    env
                };
                InferredReturnSummary::reachable(env)
            }
            SyntaxNodeKind::IfStatement => {
                self.inferred_return_summary_for_if_statement(node, scope, env)
            }
            SyntaxNodeKind::ReturnStatement => {
                let mut summary = InferredReturnSummary::unreachable(env);
                let return_type = direct_child_nodes(node)
                    .next()
                    .map(|child| self.infer_expression_type(child, scope, &summary.flow.env))
                    .unwrap_or(CheckedType::Known(TrackedTypeSet::UNDEFINED));
                summary.record_outcome(return_type);
                summary
            }
            SyntaxNodeKind::FunctionDeclaration => InferredReturnSummary::reachable(env),
            _ => InferredReturnSummary::reachable(self.infer_expression_environment(node, scope, env)),
        }
    }

    fn inferred_return_summary_for_if_statement(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: Environment,
    ) -> InferredReturnSummary {
        let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
        if children.len() < 2 {
            return InferredReturnSummary::reachable(env);
        }
        let condition = children[0];
        let env = self.infer_expression_environment(condition, scope, env);
        let then_branch = children[1];
        let else_branch = children
            .get(2)
            .and_then(|else_clause| direct_child_nodes(else_clause).next());
        let then_summary = self.narrow_condition(condition, scope, &env, true).map(|then_env| {
            self.inferred_return_summary_for_statement(then_branch, scope, then_env)
        });
        let else_summary = match (
            else_branch,
            self.narrow_condition(condition, scope, &env, false),
        ) {
            (Some(branch), Some(else_env)) => {
                Some(self.inferred_return_summary_for_statement(branch, scope, else_env))
            }
            (None, Some(else_env)) => Some(InferredReturnSummary::reachable(else_env)),
            _ => None,
        };
        match (then_summary, else_summary) {
            (Some(mut then_summary), Some(else_summary)) => {
                then_summary.extend_outcomes(&else_summary.outcomes);
                then_summary.flow = self.join_flow_states(then_summary.flow, else_summary.flow);
                then_summary
            }
            (Some(summary), None) | (None, Some(summary)) => summary,
            (None, None) => InferredReturnSummary::unreachable(env),
        }
    }

    fn infer_variable_declaration_list_environment(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        mut env: Environment,
    ) -> Environment {
        if matches!(
            node.kind(),
            SyntaxNodeKind::VariableStatement | SyntaxNodeKind::UsingDeclaration
        ) {
            if let Some(list) = direct_child_nodes(node)
                .find(|child| child.kind() == SyntaxNodeKind::VariableDeclarationList)
            {
                return self.infer_variable_declaration_list_environment(list, scope, env);
            }
            return env;
        }
        for declaration in direct_child_nodes(node)
            .filter(|child| child.kind() == SyntaxNodeKind::VariableDeclaration)
        {
            env = self.infer_variable_declaration_environment(declaration, scope, env);
        }
        env
    }

    fn infer_variable_declaration_environment(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        mut env: Environment,
    ) -> Environment {
        let Some(target) = direct_child_nodes(node).find(is_binding_target_kind) else {
            return env;
        };
        let Some(initializer) = declaration_initializer(node) else {
            return env;
        };
        env = self.infer_expression_environment(initializer, scope, env);
        let shape = self.binding_shape_from_expression(initializer, scope, &env);
        self.infer_assign_binding_target_from_shape(target, shape, scope, &mut env);
        env
    }

    fn infer_expression_environment(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        mut env: Environment,
    ) -> Environment {
        if let Some(child) = transparent_expression_child(node) {
            return self.infer_expression_environment(child, scope, env);
        }
        match node.kind() {
            SyntaxNodeKind::AssignmentExpression => {
                let Some((lhs, operator, rhs)) = assignment_parts(node) else {
                    return env;
                };
                env = self.infer_expression_environment(rhs, scope, env);
                let shape = match operator.kind {
                    TokenKind::Equals => self.binding_shape_from_expression(rhs, scope, &env),
                    kind if kind.is_assignment_operator() => PatternBindingShape::from_type(
                        compound_assignment_result_type(
                            self.infer_expression_type(lhs, scope, &env),
                            self.infer_expression_type(rhs, scope, &env),
                            kind,
                        ),
                    ),
                    _ => PatternBindingShape::from_type(self.infer_expression_type(node, scope, &env)),
                };
                self.infer_assign_binding_target_from_shape(lhs, shape, scope, &mut env);
                env
            }
            SyntaxNodeKind::UpdateExpression => {
                if let Some((operand, _)) = update_expression_parts(node) {
                    self.infer_assign_binding_target_from_shape(
                        operand,
                        PatternBindingShape::from_type(CheckedType::Known(TrackedTypeSet::NUMBER)),
                        scope,
                        &mut env,
                    );
                }
                env
            }
            SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::VariableDeclarationList => {
                self.infer_variable_declaration_list_environment(node, scope, env)
            }
            _ => {
                for child in direct_child_nodes(node) {
                    env = self.infer_expression_environment(child, scope, env);
                }
                env
            }
        }
    }

    fn infer_assign_binding_target_from_shape(
        &self,
        target: &GreenNode,
        shape: PatternBindingShape,
        scope: ScopeId,
        env: &mut Environment,
    ) {
        if let Some(child) = transparent_expression_child(target) {
            self.infer_assign_binding_target_from_shape(child, shape, scope, env);
            return;
        }
        match target.kind() {
            SyntaxNodeKind::BindingIdentifier | SyntaxNodeKind::IdentifierExpression => {
                let symbol = if target.kind() == SyntaxNodeKind::BindingIdentifier {
                    self.binding_symbol(target)
                } else {
                    self.identifier_symbol(target, scope)
                };
                if let Some(symbol) = symbol {
                    env.insert_symbol(
                        symbol,
                        self.assignment_result_type(self.checked.declared_type(symbol), shape.ty()),
                    );
                }
            }
            SyntaxNodeKind::MemberExpression => {
                if let Some(flow_target) = self.flow_target_for_expression(target, scope) {
                    self.write_target_type(
                        env,
                        &flow_target,
                        self.assignment_result_type(self.current_target_type(env, &flow_target), shape.ty()),
                    );
                }
            }
            SyntaxNodeKind::BindingPattern => {
                if let Some(child) = binding_target_child(target) {
                    self.infer_assign_binding_target_from_shape(child, shape, scope, env);
                }
            }
            SyntaxNodeKind::BindingElement => {
                if let Some(child) = binding_target_child(target) {
                    self.infer_assign_binding_target_from_shape(child, shape, scope, env);
                }
            }
            _ => {}
        }
    }

    fn strip_scope(&self, scope: ScopeId, mut env: Environment) -> Environment {
        for symbol in &self.bound.scope(scope).symbols {
            env.remove_symbol(*symbol);
        }
        env
    }

    fn find_child_scope(
        &self,
        parent: ScopeId,
        kind: ScopeKind,
        span: TextSpan,
    ) -> Option<ScopeId> {
        self.bound
            .scope(parent)
            .children
            .iter()
            .copied()
            .find(|scope_id| {
                let scope = self.bound.scope(*scope_id);
                scope.kind == kind && scope.span == span
            })
    }

    fn direct_eval_host_scope(&self, mut scope: ScopeId) -> ScopeId {
        loop {
            match self.bound.scope(scope).kind {
                ScopeKind::Script
                | ScopeKind::Module
                | ScopeKind::FunctionConstructor
                | ScopeKind::Function => return scope,
                _ => match self.bound.scope(scope).parent {
                    Some(parent) => scope = parent,
                    None => return scope,
                },
            }
        }
    }

    fn scope_has_direct_eval_boundary(&self, scope: ScopeId) -> bool {
        self.direct_eval_host_scopes
            .contains(&self.direct_eval_host_scope(scope))
    }

    fn current_return_type(&self) -> Option<CheckedType> {
        self.return_type_stack.last().copied()
    }

    fn expression_is_non_returning(
        &self,
        node: &GreenNode,
        scope: ScopeId,
        env: &Environment,
    ) -> bool {
        matches!(
            self.infer_expression_type(node, scope, env),
            CheckedType::Never
        )
    }

    fn symbol_has_declaration_kind(&self, symbol: SymbolId, kind: DeclarationKind) -> bool {
        self.bound
            .symbol(symbol)
            .declarations
            .iter()
            .copied()
            .any(|declaration| self.bound.declaration(declaration).kind == kind)
    }

    fn check_return_type(&mut self, span: TextSpan, return_type: CheckedType) {
        let Some(declared_return_type) = self.current_return_type() else {
            return;
        };
        if matches!(declared_return_type, CheckedType::Unknown) {
            return;
        }
        if !self.types_are_compatible(declared_return_type, return_type) {
            self.checked.diagnostics.push(CheckDiagnostic {
                span,
                message: format!(
                    "return type `{return_type}` is not assignable to declared return type `{declared_return_type}`"
                ),
            });
        }
    }

    fn return_type_allows_fallthrough(&self, declared_return_type: CheckedType) -> bool {
        self.types_are_compatible(
            declared_return_type,
            CheckedType::Known(TrackedTypeSet::UNDEFINED),
        )
    }

    fn types_are_compatible(&self, target_type: CheckedType, value_type: CheckedType) -> bool {
        value_type.is_assignable_to(target_type)
    }

    fn assignment_result_type(
        &self,
        target_type: CheckedType,
        value_type: CheckedType,
    ) -> CheckedType {
        if matches!(value_type, CheckedType::Unknown) {
            return target_type;
        }
        match target_type {
            CheckedType::Any => CheckedType::Any,
            CheckedType::Unknown => value_type,
            CheckedType::UnknownNonNull => match value_type {
                CheckedType::Any => CheckedType::Any,
                CheckedType::Unknown => CheckedType::UnknownNonNull,
                other => other.remove_nullish(),
            },
            _ => {
                let refined = target_type.intersect(value_type);
                if matches!(refined, CheckedType::Never) {
                    target_type
                } else {
                    refined
                }
            }
        }
    }

    fn update_symbol_assignment_facts(
        &self,
        env: &mut Environment,
        symbol: SymbolId,
        shape: PatternBindingShape,
        receiver_shape: ExactReceiverBindingShape,
        exact_call_target: Option<SymbolId>,
        proxy_tainted: bool,
    ) {
        env.insert_symbol_shape(symbol, shape);
        if receiver_shape.is_unknown() {
            env.clear_receiver_binding_shape(symbol);
        } else {
            env.set_receiver_binding_shape(symbol, receiver_shape);
        }
        if let Some(alias) = exact_call_target {
            env.set_call_target_alias(symbol, alias);
        } else {
            env.clear_call_target_alias(symbol);
        }
        if proxy_tainted {
            env.mark_symbol_proxied(symbol);
        } else {
            env.clear_symbol_proxied(symbol);
        }
    }

    fn push_break_target(&mut self, label: Option<String>) {
        self.break_targets.push(JumpTarget { label, env: None });
    }

    fn pop_break_target(&mut self) -> Option<Environment> {
        self.break_targets.pop().and_then(|target| target.env)
    }

    fn record_break_target(&mut self, env: &Environment, label: Option<&str>) {
        if let Some(index) = self.break_target_index(label) {
            let updated = match self.break_targets[index].env.as_ref() {
                Some(existing) => Some(self.join_env(existing, env)),
                None => Some(env.clone()),
            };
            self.break_targets[index].env = updated;
        }
    }

    fn push_continue_target(&mut self, label: Option<String>) {
        self.continue_targets.push(JumpTarget { label, env: None });
    }

    fn pop_continue_target(&mut self) -> Option<Environment> {
        self.continue_targets.pop().and_then(|target| target.env)
    }

    fn record_continue_target(&mut self, env: &Environment, label: Option<&str>) {
        if let Some(index) = self.continue_target_index(label) {
            let updated = match self.continue_targets[index].env.as_ref() {
                Some(existing) => Some(self.join_env(existing, env)),
                None => Some(env.clone()),
            };
            self.continue_targets[index].env = updated;
        }
    }

    fn break_target_index(&self, label: Option<&str>) -> Option<usize> {
        target_index(&self.break_targets, label)
    }

    fn continue_target_index(&self, label: Option<&str>) -> Option<usize> {
        target_index(&self.continue_targets, label)
    }

    fn join_optional_env(
        &self,
        lhs: Option<Environment>,
        rhs: Option<Environment>,
    ) -> Option<Environment> {
        match (lhs, rhs) {
            (Some(lhs), Some(rhs)) => Some(self.join_env(&lhs, &rhs)),
            (Some(env), None) | (None, Some(env)) => Some(env),
            (None, None) => None,
        }
    }

    fn join_env(&self, lhs: &Environment, rhs: &Environment) -> Environment {
        let mut joined = Environment::new();
        let mut symbols = BTreeSet::new();
        symbols.extend(lhs.symbols.keys().copied());
        symbols.extend(rhs.symbols.keys().copied());
        for symbol in symbols {
            joined.insert_symbol(
                symbol,
                lhs.symbol_type(symbol, self.checked.declared_type(symbol))
                    .join(rhs.symbol_type(symbol, self.checked.declared_type(symbol))),
            );
            joined.insert_symbol_shape(
                symbol,
                merge_pattern_binding_shapes(
                    lhs.symbol_shape(symbol, &self.static_shape_for_symbol(symbol)),
                    rhs.symbol_shape(symbol, &self.static_shape_for_symbol(symbol)),
                ),
            );
            let receiver_shape = join_flow_receiver_binding_shapes(
                lhs.receiver_binding_shape(symbol, &self.static_receiver_binding_shape(symbol)),
                rhs.receiver_binding_shape(symbol, &self.static_receiver_binding_shape(symbol)),
            );
            if !receiver_shape.is_unknown() {
                joined.set_receiver_binding_shape(symbol, receiver_shape);
            }
            let lhs_alias = lhs.call_target_alias(symbol, self.static_call_target_alias(symbol));
            let rhs_alias = rhs.call_target_alias(symbol, self.static_call_target_alias(symbol));
            if lhs_alias.is_some() && lhs_alias == rhs_alias {
                joined.set_call_target_alias(symbol, lhs_alias.unwrap());
            }
        }

        let mut paths = BTreeSet::new();
        paths.extend(lhs.paths.keys().cloned());
        paths.extend(rhs.paths.keys().cloned());
        for path in paths {
            joined.insert_path(
                path.clone(),
                lhs.path_type(&path, self.declared_path_type(&path))
                    .join(rhs.path_type(&path, self.declared_path_type(&path))),
            );
        }
        joined
            .proxied_symbols
            .extend(lhs.proxied_symbols.iter().copied());
        joined
            .proxied_symbols
            .extend(rhs.proxied_symbols.iter().copied());
        joined
            .member_slot_boundary_hosts
            .extend(lhs.member_slot_boundary_hosts.iter().copied());
        joined
            .member_slot_boundary_hosts
            .extend(rhs.member_slot_boundary_hosts.iter().copied());
        for (boundary, requirement) in &lhs.member_slot_boundaries {
            joined.mark_member_slot_boundary(boundary.clone(), *requirement);
        }
        for (boundary, requirement) in &rhs.member_slot_boundaries {
            joined.mark_member_slot_boundary(boundary.clone(), *requirement);
        }
        joined
    }

    fn join_short_circuit_envs(
        &self,
        evaluated_lhs_env: Environment,
        skipped_env: Option<Environment>,
        rhs_env: Option<Environment>,
    ) -> Environment {
        self.join_optional_env(skipped_env, rhs_env)
            .unwrap_or(evaluated_lhs_env)
    }

    fn join_flow_states(&self, lhs: FlowState, rhs: FlowState) -> FlowState {
        match (lhs.reachable, rhs.reachable) {
            (true, true) => FlowState::reachable(self.join_env(&lhs.env, &rhs.env)),
            (true, false) => FlowState::reachable(lhs.env),
            (false, true) => FlowState::reachable(rhs.env),
            (false, false) => FlowState::unreachable(self.join_env(&lhs.env, &rhs.env)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NullishComparison {
    Nullish,
    Null,
    Undefined,
}

fn matches_nullish_shape_merge(ty: CheckedType) -> bool {
    match ty {
        CheckedType::Known(types) => {
            !types.is_empty() && types.subtract(TrackedTypeSet::nullish()).is_empty()
        }
        _ => false,
    }
}

fn shape_supports_structure(ty: CheckedType) -> bool {
    match ty {
        CheckedType::Any | CheckedType::Unknown | CheckedType::UnknownNonNull => true,
        CheckedType::Known(types) => !types
            .subtract(TrackedTypeSet::nullish())
            .intersect(TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION))
            .is_empty(),
        CheckedType::Never => false,
    }
}

fn current_type_is_exact_callable(ty: CheckedType) -> bool {
    match ty {
        CheckedType::Known(types) => {
            !types.is_empty() && types.subtract(TrackedTypeSet::FUNCTION).is_empty()
        }
        CheckedType::Any
        | CheckedType::Unknown
        | CheckedType::UnknownNonNull
        | CheckedType::Never => false,
    }
}

fn current_type_is_exact_receiver(ty: CheckedType) -> bool {
    match ty {
        CheckedType::Known(types) => {
            types.intersect(TrackedTypeSet::nullish()).is_empty()
                && !types
                    .intersect(TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION))
                    .is_empty()
                && types
                    .subtract(TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION))
                    .is_empty()
        }
        CheckedType::Any
        | CheckedType::Unknown
        | CheckedType::UnknownNonNull
        | CheckedType::Never => false,
    }
}

fn for_statement_parts(node: &GreenNode) -> ForStatementParts<'_> {
    let mut parts = ForStatementParts::default();
    let mut header_index = 0usize;
    let mut after_header = false;
    for element in node.children() {
        match element {
            GreenElement::Token(token) if token.kind.is_trivia() => {}
            GreenElement::Token(token) => match token.kind {
                TokenKind::Semicolon => header_index += 1,
                TokenKind::RParen => after_header = true,
                _ => {}
            },
            GreenElement::Node(child) => {
                if after_header {
                    parts.body = Some(child.as_ref());
                    break;
                }
                match header_index {
                    0 => parts.initializer = Some(child.as_ref()),
                    1 => parts.condition = Some(child.as_ref()),
                    2 => parts.update = Some(child.as_ref()),
                    _ => {}
                }
            }
        }
    }
    parts
}

fn binary_parts(node: &GreenNode) -> Option<(&GreenNode, super::tree::GreenToken, &GreenNode)> {
    let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
    if children.len() < 2 {
        return None;
    }
    let operator = direct_significant_tokens(node).next()?.clone();
    Some((children[0], operator, children[1]))
}

fn assignment_parts(node: &GreenNode) -> Option<(&GreenNode, super::tree::GreenToken, &GreenNode)> {
    let children: Vec<&GreenNode> = direct_child_nodes(node).collect();
    if children.len() < 2 {
        return None;
    }
    let operator = direct_significant_tokens(node).next()?.clone();
    Some((children[0], operator, children[1]))
}

fn update_expression_parts(node: &GreenNode) -> Option<(&GreenNode, super::tree::GreenToken)> {
    if node.kind() != SyntaxNodeKind::UpdateExpression {
        return None;
    }
    let operand = direct_child_nodes(node).next()?;
    let operator = direct_significant_tokens(node)
        .find(|token| matches!(token.kind, TokenKind::PlusPlus | TokenKind::MinusMinus))?;
    Some((operand, operator.clone()))
}

fn declaration_initializer<'a>(node: &'a GreenNode) -> Option<&'a GreenNode> {
    let mut initializer = None;
    for child in direct_child_nodes(node) {
        if is_binding_target_kind(&child) || child.kind() == SyntaxNodeKind::TypeAnnotation {
            continue;
        }
        initializer = Some(child);
    }
    initializer
}

fn declared_type_node(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
        .and_then(|annotation| direct_child_nodes(annotation).next())
}

fn find_declaration_node_by_name_span<'a>(
    node: &'a GreenNode,
    kind: SyntaxNodeKind,
    name_span: TextSpan,
) -> Option<&'a GreenNode> {
    if node.kind() == kind
        && direct_child_nodes(node).any(|child| {
            child.kind() == SyntaxNodeKind::BindingIdentifier && child.span() == name_span
        })
    {
        return Some(node);
    }
    for child in direct_child_nodes(node) {
        if let Some(found) = find_declaration_node_by_name_span(child, kind, name_span) {
            return Some(found);
        }
    }
    None
}

fn discriminator_member_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    binding_property_name(source, node).or_else(|| simple_member_name(source, node))
}

fn discriminator_literal_from_type_node(
    source: &SourceText,
    node: &GreenNode,
) -> Option<DiscriminatorLiteral> {
    if node.kind() != SyntaxNodeKind::LiteralType {
        return None;
    }
    let token = first_direct_significant_token(node)?;
    if token.missing {
        return None;
    }
    let text = token_text(source, token)?.trim().to_string();
    match token.kind {
        TokenKind::StringLiteral => Some(DiscriminatorLiteral::String(
            unquote_string_literal(&text).to_string(),
        )),
        TokenKind::NumericLiteral => Some(DiscriminatorLiteral::Number(text)),
        TokenKind::TrueKeyword => Some(DiscriminatorLiteral::Boolean(true)),
        TokenKind::FalseKeyword => Some(DiscriminatorLiteral::Boolean(false)),
        TokenKind::NullKeyword => Some(DiscriminatorLiteral::Null),
        _ => None,
    }
}

fn merge_discriminator_path_maps(
    target: &mut BTreeMap<Vec<String>, DiscriminatorLiteral>,
    next: BTreeMap<Vec<String>, DiscriminatorLiteral>,
) {
    for (path, literal) in next {
        target.entry(path).or_insert(literal);
    }
}

fn insert_prefixed_discriminator_paths(
    target: &mut BTreeMap<Vec<String>, DiscriminatorLiteral>,
    prefix: &str,
    nested: BTreeMap<Vec<String>, DiscriminatorLiteral>,
) {
    for (path, literal) in nested {
        let mut full_path = Vec::with_capacity(path.len() + 1);
        full_path.push(prefix.to_string());
        full_path.extend(path);
        target.entry(full_path).or_insert(literal);
    }
}

fn push_unique_discriminant_variant(
    variants: &mut Vec<DiscriminantVariant>,
    candidate: DiscriminantVariant,
) {
    if variants.iter().all(|current| current != &candidate) {
        variants.push(candidate);
    }
}

fn binding_target_child(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node).find(is_binding_target_kind)
}

fn binding_element_default(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::BindingElement {
        return None;
    }
    let mut default_value = None;
    for child in direct_child_nodes(node) {
        if is_binding_target_kind(&child) {
            continue;
        }
        default_value = Some(child);
    }
    default_value
}

fn binding_property_default(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::BindingProperty {
        return None;
    }
    if let Some(binding_element) =
        direct_child_nodes(node).find(|child| child.kind() == SyntaxNodeKind::BindingElement)
    {
        return binding_element_default(binding_element);
    }
    let mut default_value = None;
    for child in direct_child_nodes(node) {
        if is_binding_target_kind(&child) {
            continue;
        }
        default_value = Some(child);
    }
    default_value
}

fn object_assignment_target(node: &GreenNode) -> Option<&GreenNode> {
    if node.kind() != SyntaxNodeKind::ObjectProperty {
        return None;
    }
    direct_child_nodes(node)
        .filter(|child| !is_property_name_node(child.kind()))
        .last()
        .or_else(|| direct_child_nodes(node).next())
}

fn labeled_statement_parts<'a>(
    source: &'a SourceText,
    node: &'a GreenNode,
) -> Option<(String, &'a GreenNode)> {
    if node.kind() != SyntaxNodeKind::LabeledStatement {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let label = children
        .next()
        .and_then(|child| identifier_text(source, child))?;
    let statement = children.next()?;
    Some((label, statement))
}

fn jump_statement_label(source: &SourceText, node: &GreenNode) -> Option<String> {
    match node.kind() {
        SyntaxNodeKind::BreakStatement | SyntaxNodeKind::ContinueStatement => {
            direct_child_nodes(node)
                .next()
                .and_then(|child| identifier_text(source, child))
        }
        _ => None,
    }
}

fn call_parts(node: &GreenNode) -> Option<(&GreenNode, Vec<&GreenNode>)> {
    if node.kind() != SyntaxNodeKind::CallExpression {
        return None;
    }
    let callee = direct_child_nodes(node).next()?;
    let arguments = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default();
    Some((callee, arguments))
}

fn new_parts(node: &GreenNode) -> Option<(&GreenNode, Vec<&GreenNode>)> {
    if node.kind() != SyntaxNodeKind::NewExpression {
        return None;
    }
    let constructor = direct_child_nodes(node).next()?;
    if let Some((callee, arguments)) = call_parts(constructor) {
        return Some((callee, arguments));
    }
    let arguments = direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::ArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default();
    Some((constructor, arguments))
}

fn call_type_argument_texts(source: &SourceText, node: &GreenNode) -> Vec<String> {
    if node.kind() != SyntaxNodeKind::CallExpression {
        return Vec::new();
    }
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeArgumentList)
        .and_then(|list| source.text_for_span(list.span()))
        .map(split_top_level_type_argument_texts)
        .unwrap_or_default()
}

fn call_type_argument_nodes(node: &GreenNode) -> Vec<&GreenNode> {
    if node.kind() != SyntaxNodeKind::CallExpression {
        return Vec::new();
    }
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default()
}

fn new_type_argument_texts(source: &SourceText, node: &GreenNode) -> Vec<String> {
    if node.kind() != SyntaxNodeKind::NewExpression {
        return Vec::new();
    }
    let Some(constructor) = direct_child_nodes(node).next() else {
        return Vec::new();
    };
    call_type_argument_texts(source, constructor)
}

fn new_type_argument_nodes(node: &GreenNode) -> Vec<&GreenNode> {
    if node.kind() != SyntaxNodeKind::NewExpression {
        return Vec::new();
    }
    let Some(constructor) = direct_child_nodes(node).next() else {
        return Vec::new();
    };
    call_type_argument_nodes(constructor)
}

fn member_expression_parts<'a>(
    source: &'a SourceText,
    node: &'a GreenNode,
) -> Option<(&'a GreenNode, String)> {
    if node.kind() != SyntaxNodeKind::MemberExpression {
        return None;
    }
    if direct_significant_tokens(node).any(|token| token.kind == TokenKind::LBracket) {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let receiver = children.next()?;
    let property = children.next()?;
    Some((receiver, identifier_text(source, property)?))
}

#[derive(Clone, Copy)]
enum MemberExpressionProperty<'a> {
    Named(&'a GreenNode),
    Computed(&'a GreenNode),
}

fn member_expression_access<'a>(
    source: &'a SourceText,
    node: &'a GreenNode,
) -> Option<(&'a GreenNode, MemberExpressionProperty<'a>)> {
    if node.kind() != SyntaxNodeKind::MemberExpression {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let receiver = children.next()?;
    let property = children.next()?;
    if direct_significant_tokens(node).any(|token| token.kind == TokenKind::LBracket) {
        return Some((receiver, MemberExpressionProperty::Computed(property)));
    }
    let _ = identifier_text(source, property)?;
    Some((receiver, MemberExpressionProperty::Named(property)))
}

fn static_property_name_expression(source: &SourceText, node: &GreenNode) -> Option<String> {
    let node = transparent_expression_root(node);
    if node.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    let token = first_direct_significant_token(node)?;
    if token.missing {
        return None;
    }
    match token.kind {
        TokenKind::StringLiteral => {
            token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
        }
        TokenKind::NoSubstitutionTemplate => token_text(source, token)
            .map(|text| unquote_enclosed_text(text.trim(), b'`', b'`').to_string()),
        TokenKind::NumericLiteral => token_text(source, token).map(|text| text.to_string()),
        _ => None,
    }
}

fn static_member_property_name(
    source: &SourceText,
    property: MemberExpressionProperty<'_>,
) -> Option<String> {
    match property {
        MemberExpressionProperty::Named(property) => identifier_text(source, property),
        MemberExpressionProperty::Computed(property) => {
            static_property_name_expression(source, property)
        }
    }
}

fn static_member_property_index(
    source: &SourceText,
    property: MemberExpressionProperty<'_>,
) -> Option<usize> {
    match property {
        MemberExpressionProperty::Named(_) => None,
        MemberExpressionProperty::Computed(property) => static_index_expression(source, property),
    }
}

fn static_index_expression(source: &SourceText, node: &GreenNode) -> Option<usize> {
    let node = transparent_expression_root(node);
    if node.kind() != SyntaxNodeKind::LiteralExpression {
        return None;
    }
    let token = first_direct_significant_token(node)?;
    if token.missing || token.kind != TokenKind::NumericLiteral {
        return None;
    }
    parse_static_index_literal(token_text(source, token)?.trim())
}

fn parse_static_index_literal(text: &str) -> Option<usize> {
    let normalized = text.replace('_', "");
    if normalized.is_empty()
        || normalized.starts_with('-')
        || normalized.starts_with('+')
        || normalized.contains('.')
        || normalized.contains('e')
        || normalized.contains('E')
        || normalized.ends_with('n')
    {
        return None;
    }
    if let Some(hex) = normalized
        .strip_prefix("0x")
        .or_else(|| normalized.strip_prefix("0X"))
    {
        return usize::from_str_radix(hex, 16).ok();
    }
    if let Some(binary) = normalized
        .strip_prefix("0b")
        .or_else(|| normalized.strip_prefix("0B"))
    {
        return usize::from_str_radix(binary, 2).ok();
    }
    if let Some(octal) = normalized
        .strip_prefix("0o")
        .or_else(|| normalized.strip_prefix("0O"))
    {
        return usize::from_str_radix(octal, 8).ok();
    }
    normalized.parse::<usize>().ok()
}

fn member_binding_shape_from_access(
    source: &SourceText,
    shape: &PatternBindingShape,
    property: MemberExpressionProperty<'_>,
) -> PatternBindingShape {
    if let Some(index) = static_member_property_index(source, property) {
        if matches!(shape, PatternBindingShape::Array { .. }) {
            return shape.element(index);
        }
    }
    if let Some(name) = static_member_property_name(source, property) {
        return shape.property(&name);
    }
    PatternBindingShape::unknown()
}

fn source_array_representation_from_binding_shape(
    shape: &PatternBindingShape,
) -> Option<CheckedSourceArrayRepresentationKind> {
    let PatternBindingShape::Array {
        elements,
        rest_element,
        length_metadata,
        ..
    } = shape
    else {
        return None;
    };
    if *length_metadata != Some(IndexedLengthMetadataKind::ArrayObjectLength) {
        return None;
    }
    let mut merged = CheckedType::Never;
    for element in elements {
        merged = merged.join(element.ty());
    }
    if let Some(rest_element) = rest_element {
        merged = merged.join(rest_element.ty());
    }
    if merged == CheckedType::Known(TrackedTypeSet::NUMBER) {
        Some(CheckedSourceArrayRepresentationKind::Number)
    } else if merged == CheckedType::Known(TrackedTypeSet::STRING) {
        Some(CheckedSourceArrayRepresentationKind::String)
    } else if merged == CheckedType::Known(TrackedTypeSet::BOOLEAN) {
        Some(CheckedSourceArrayRepresentationKind::Boolean)
    } else {
        None
    }
}

fn explicit_source_array_representation_in_annotation(
    annotation_text: &str,
) -> Option<CheckedSourceArrayRepresentationKind> {
    let normalized = annotation_text
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .collect::<String>();
    match normalized.as_str() {
        "number[]" => Some(CheckedSourceArrayRepresentationKind::Number),
        "string[]" => Some(CheckedSourceArrayRepresentationKind::String),
        "boolean[]" => Some(CheckedSourceArrayRepresentationKind::Boolean),
        _ => None,
    }
}

fn member_receiver_binding_shape_from_access(
    source: &SourceText,
    shape: &ExactReceiverBindingShape,
    property: MemberExpressionProperty<'_>,
) -> ExactReceiverBindingShape {
    if let Some(index) = static_member_property_index(source, property) {
        if !shape.elements.is_empty() || shape.rest_element.is_some() {
            return shape.element(index);
        }
    }
    if let Some(name) = static_member_property_name(source, property) {
        return shape.property(&name);
    }
    ExactReceiverBindingShape::unknown()
}

fn literal_expression_type(node: &GreenNode) -> CheckedType {
    match first_direct_significant_token(node).map(|token| token.kind) {
        Some(TokenKind::StringLiteral | TokenKind::NoSubstitutionTemplate) => {
            CheckedType::Known(TrackedTypeSet::STRING)
        }
        Some(TokenKind::NumericLiteral | TokenKind::BigIntLiteral) => {
            CheckedType::Known(TrackedTypeSet::NUMBER)
        }
        Some(TokenKind::TrueKeyword | TokenKind::FalseKeyword) => {
            CheckedType::Known(TrackedTypeSet::BOOLEAN)
        }
        Some(TokenKind::NullKeyword) => CheckedType::Known(TrackedTypeSet::NULL),
        _ => CheckedType::Unknown,
    }
}

fn transparent_expression_child(node: &GreenNode) -> Option<&GreenNode> {
    match node.kind() {
        SyntaxNodeKind::ParenthesizedExpression
        | SyntaxNodeKind::AsExpression
        | SyntaxNodeKind::SatisfiesExpression
        | SyntaxNodeKind::NonNullExpression => direct_child_nodes(node).next(),
        _ => None,
    }
}

fn transparent_expression_root(mut node: &GreenNode) -> &GreenNode {
    while let Some(child) = transparent_expression_child(node) {
        node = child;
    }
    node
}

fn callable_return_type_node(node: &GreenNode) -> Option<&GreenNode> {
    match node.kind() {
        SyntaxNodeKind::FunctionType
        | SyntaxNodeKind::ConstructorType
        | SyntaxNodeKind::CallSignature
        | SyntaxNodeKind::ConstructSignature => declared_type_node(node).or_else(|| {
            direct_child_nodes(node)
                .filter(|child| is_type_syntax_kind(child.kind()))
                .last()
        }),
        _ => None,
    }
}

fn callable_node_has_body(node: &GreenNode) -> bool {
    direct_child_nodes(node).any(|child| child.kind() == SyntaxNodeKind::BlockStatement)
}

fn significant_span(node: &GreenNode) -> TextSpan {
    let start = first_significant_span(node)
        .map(TextSpan::start)
        .unwrap_or_else(|| node.span().start());
    let end = last_significant_span(node)
        .map(TextSpan::end)
        .unwrap_or_else(|| node.span().end());
    TextSpan::new(start, end).unwrap_or_else(|| node.span())
}

fn first_significant_span(node: &GreenNode) -> Option<TextSpan> {
    node.children().iter().find_map(|element| match element {
        GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.span),
        GreenElement::Token(_) => None,
        GreenElement::Node(child) => first_significant_span(child.as_ref()),
    })
}

fn last_significant_span(node: &GreenNode) -> Option<TextSpan> {
    node.children()
        .iter()
        .rev()
        .find_map(|element| match element {
            GreenElement::Token(token) if !token.kind.is_trivia() => Some(token.span),
            GreenElement::Token(_) => None,
            GreenElement::Node(child) => last_significant_span(child.as_ref()),
        })
}

fn literal_specialization_evidence(
    source: &SourceText,
    node: &GreenNode,
) -> Option<SpecializationEvidence> {
    if let Some(token) = first_direct_significant_token(node) {
        if !token.missing && token.kind == TokenKind::NumericLiteral {
            if let Some(text) = token_text(source, token) {
                if let Some(value) = parse_i32_numeric_literal(&text) {
                    return Some(SpecializationEvidence::I32Constant(value));
                }
            }
        }
    }
    specialization_evidence_from_checked_type(literal_expression_type(node))
}

fn specialization_evidence_from_checked_type(ty: CheckedType) -> Option<SpecializationEvidence> {
    match ty {
        CheckedType::UnknownNonNull => Some(SpecializationEvidence::NonNull),
        CheckedType::Known(types) => {
            let nullish = TrackedTypeSet::NULL.union(TrackedTypeSet::UNDEFINED);
            if !types.intersect(nullish).is_empty() {
                return None;
            }
            if types == TrackedTypeSet::FUNCTION {
                return Some(SpecializationEvidence::ObjectFamily(
                    AllocationFamily::Callable,
                ));
            }
            let heap_like = TrackedTypeSet::OBJECT.union(TrackedTypeSet::FUNCTION);
            if !types.is_empty() && types.intersect(heap_like) == types {
                return Some(SpecializationEvidence::HeapObject);
            }
            if !types.is_empty() {
                return Some(SpecializationEvidence::NonNull);
            }
            None
        }
        CheckedType::Any | CheckedType::Unknown | CheckedType::Never => None,
    }
}

fn parse_i32_numeric_literal(text: &str) -> Option<i32> {
    let cleaned = text.replace('_', "");
    if cleaned.contains(['.', 'e', 'E']) {
        return None;
    }
    if let Some(hex) = cleaned
        .strip_prefix("0x")
        .or_else(|| cleaned.strip_prefix("0X"))
    {
        return i32::from_str_radix(hex, 16).ok();
    }
    if let Some(octal) = cleaned
        .strip_prefix("0o")
        .or_else(|| cleaned.strip_prefix("0O"))
    {
        return i32::from_str_radix(octal, 8).ok();
    }
    if let Some(binary) = cleaned
        .strip_prefix("0b")
        .or_else(|| cleaned.strip_prefix("0B"))
    {
        return i32::from_str_radix(binary, 2).ok();
    }
    cleaned.parse().ok()
}

fn literal_narrowing_type(source: &SourceText, node: &GreenNode) -> Option<CheckedType> {
    match node.kind() {
        SyntaxNodeKind::ParenthesizedExpression
        | SyntaxNodeKind::AsExpression
        | SyntaxNodeKind::SatisfiesExpression
        | SyntaxNodeKind::NonNullExpression => direct_child_nodes(node)
            .next()
            .and_then(|child| literal_narrowing_type(source, child)),
        SyntaxNodeKind::LiteralExpression => match literal_expression_type(node) {
            CheckedType::Unknown => None,
            ty => Some(ty),
        },
        SyntaxNodeKind::IdentifierExpression => (identifier_text(source, node).as_deref()
            == Some("undefined"))
        .then_some(CheckedType::Known(TrackedTypeSet::UNDEFINED)),
        _ => None,
    }
}

fn switch_case_residual_type(literal_ty: CheckedType) -> Option<TrackedTypeSet> {
    match literal_ty {
        CheckedType::Known(types)
            if types == TrackedTypeSet::NULL || types == TrackedTypeSet::UNDEFINED =>
        {
            Some(types)
        }
        _ => None,
    }
}

fn literal_type(node: &GreenNode) -> CheckedType {
    literal_expression_type(node)
}

fn identifier_text(source: &SourceText, node: &GreenNode) -> Option<String> {
    if node.kind() != SyntaxNodeKind::IdentifierExpression
        && node.kind() != SyntaxNodeKind::BindingIdentifier
    {
        return None;
    }
    first_direct_significant_token(node).and_then(|token| {
        if token.missing {
            None
        } else {
            token_text(source, token)
        }
    })
}

fn binding_property_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    let token = first_direct_significant_token(node)?;
    if token.missing {
        return None;
    }
    match token.kind {
        TokenKind::Identifier | TokenKind::AwaitKeyword | TokenKind::YieldKeyword => {
            token_text(source, token)
        }
        kind if kind.is_keyword() => token_text(source, token),
        TokenKind::StringLiteral => {
            token_text(source, token).map(|text| unquote_string_literal(text.trim()).to_string())
        }
        TokenKind::NumericLiteral => token_text(source, token),
        _ => None,
    }
}

fn simple_member_name(source: &SourceText, node: &GreenNode) -> Option<String> {
    for token in direct_significant_tokens(node) {
        if token.missing {
            return None;
        }
        match token.kind {
            TokenKind::AbstractKeyword
            | TokenKind::AccessorKeyword
            | TokenKind::AsyncKeyword
            | TokenKind::DeclareKeyword
            | TokenKind::GetKeyword
            | TokenKind::OverrideKeyword
            | TokenKind::PrivateKeyword
            | TokenKind::ProtectedKeyword
            | TokenKind::PublicKeyword
            | TokenKind::ReadonlyKeyword
            | TokenKind::SetKeyword
            | TokenKind::StaticKeyword
            | TokenKind::Star => continue,
            TokenKind::Identifier => return token_text(source, token),
            _ => return None,
        }
    }
    None
}

fn parameter_is_rest(node: &GreenNode) -> bool {
    direct_significant_tokens(node).any(|token| token.kind == TokenKind::DotDotDot)
}

fn parameter_is_optional(node: &GreenNode) -> bool {
    direct_significant_tokens(node)
        .any(|token| matches!(token.kind, TokenKind::Question | TokenKind::Equals))
}

fn parameter_is_this_parameter(source: &SourceText, node: &GreenNode) -> bool {
    direct_child_nodes(node)
        .find(is_binding_target_kind)
        .and_then(|target| identifier_text(source, target))
        .as_deref()
        == Some("this")
}

fn is_static_member(node: &GreenNode) -> bool {
    direct_significant_tokens(node).any(|token| token.kind == TokenKind::StaticKeyword)
}

fn interface_property_is_callable(node: &GreenNode) -> bool {
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeAnnotation)
        .and_then(|annotation| direct_child_nodes(annotation).next())
        .is_some_and(|ty| {
            matches!(
                ty.kind(),
                SyntaxNodeKind::FunctionType | SyntaxNodeKind::ConstructorType
            )
        })
}

fn find_named_declaration_node<'a>(
    source: &SourceText,
    node: &'a GreenNode,
    kind: SyntaxNodeKind,
    name: &str,
) -> Option<&'a GreenNode> {
    if node.kind() == kind
        && direct_child_nodes(node).any(|child| {
            child.kind() == SyntaxNodeKind::BindingIdentifier
                && identifier_text(source, child).as_deref() == Some(name)
        })
    {
        return Some(node);
    }
    for child in direct_child_nodes(node) {
        if let Some(found) = find_named_declaration_node(source, child, kind, name) {
            return Some(found);
        }
    }
    None
}

fn type_alias_target_node(node: &GreenNode) -> Option<&GreenNode> {
    direct_child_nodes(node).find_map(|child| match child.kind() {
        SyntaxNodeKind::TypeAnnotation => direct_child_nodes(child).next(),
        kind if kind != SyntaxNodeKind::BindingIdentifier
            && kind != SyntaxNodeKind::TypeParameterList
            && is_type_syntax_kind(kind) =>
        {
            Some(child)
        }
        _ => None,
    })
}

fn type_alias_exact_receiver_body_node(node: &GreenNode) -> Option<&GreenNode> {
    match node.kind() {
        SyntaxNodeKind::TypeLiteral => Some(node),
        SyntaxNodeKind::ParenthesizedType => direct_child_nodes(node)
            .next()
            .and_then(type_alias_exact_receiver_body_node),
        _ => None,
    }
}

fn alias_target_supports_exact_receiver(node: &GreenNode) -> bool {
    type_alias_exact_receiver_body_node(node).is_some()
}

fn type_reference_name_node(node: &GreenNode) -> Option<&GreenNode> {
    (node.kind() == SyntaxNodeKind::TypeReference)
        .then(|| direct_child_nodes(node).next())
        .flatten()
}

fn type_reference_argument_nodes(node: &GreenNode) -> Vec<&GreenNode> {
    if node.kind() != SyntaxNodeKind::TypeReference {
        return Vec::new();
    }
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeArgumentList)
        .map(|list| direct_child_nodes(list).collect())
        .unwrap_or_default()
}

fn type_reference_argument_texts(source: &SourceText, node: &GreenNode) -> Vec<String> {
    if node.kind() != SyntaxNodeKind::TypeReference {
        return Vec::new();
    }
    direct_child_nodes(node)
        .find(|child| child.kind() == SyntaxNodeKind::TypeArgumentList)
        .and_then(|list| source.text_for_span(list.span()))
        .map(split_top_level_type_argument_texts)
        .unwrap_or_default()
}

fn indexed_access_type_parts(node: &GreenNode) -> Option<(&GreenNode, &GreenNode)> {
    if node.kind() != SyntaxNodeKind::IndexedAccessType {
        return None;
    }
    let mut children = direct_child_nodes(node);
    let target = children.next()?;
    let index = children.next()?;
    Some((target, index))
}

struct ParsedMappedTypeText<'a> {
    parameter_name: &'a str,
    key_source_text: &'a str,
    remap_text: Option<&'a str>,
    value_text: Option<&'a str>,
    optional_modifier: MappedOptionalModifier,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MappedOptionalModifier {
    Preserve,
    Add,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TypeLiteralIndexKind {
    String,
    Number,
}

fn type_literal_body_text(text: &str) -> Option<&str> {
    let text = strip_enclosing_type_parens(text.trim());
    text.strip_prefix('{')?.strip_suffix('}')
}

fn split_top_level_member_texts(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut index = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active_quote) = quote {
            if byte == b'\\' {
                index += 2;
                continue;
            }
            if byte == active_quote {
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b';' | b','
                if angle_depth == 0
                    && brace_depth == 0
                    && bracket_depth == 0
                    && paren_depth == 0 =>
            {
                parts.push(text[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(text[start..].trim());
    parts
}

fn split_type_literal_property_text(member: &str) -> Option<(String, &str, bool)> {
    let (name, ty_text) = split_top_level_char(member, b':')?;
    if name.contains('(') {
        return None;
    }
    let mut name = name.trim().trim_start_matches("readonly ").trim();
    let optional = name.ends_with('?');
    if optional {
        name = name[..name.len() - 1].trim_end();
    }
    let name = normalize_type_literal_member_name(name)?;
    Some((name, ty_text.trim(), optional))
}

fn parse_type_literal_index_signature_text(member: &str) -> Option<(TypeLiteralIndexKind, &str)> {
    let member = member.trim().trim_start_matches("readonly").trim();
    let (parameter_text, value_text) = split_top_level_bracket_head(member)?;
    let (_parameter_name, key_text) = split_top_level_char(parameter_text, b':')?;
    let kind = match parse_union_type_text(key_text.trim())? {
        CheckedType::Known(types) if types == TrackedTypeSet::STRING => {
            TypeLiteralIndexKind::String
        }
        CheckedType::Known(types) if types == TrackedTypeSet::NUMBER => {
            TypeLiteralIndexKind::Number
        }
        _ => return None,
    };
    let value_text = value_text.strip_prefix(':')?.trim();
    (!value_text.is_empty()).then_some((kind, value_text))
}

fn type_literal_method_name(member: &str) -> Option<String> {
    let Some(index) = member.find('(') else {
        return None;
    };
    let head = member[..index]
        .trim()
        .trim_start_matches("readonly ")
        .trim();
    if head.is_empty() || head.contains(':') {
        return None;
    }
    normalize_type_literal_member_name(head)
}

fn normalize_type_literal_member_name(name: &str) -> Option<String> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(
        name.strip_prefix('"')
            .and_then(|name| name.strip_suffix('"'))
            .or_else(|| {
                name.strip_prefix('\'')
                    .and_then(|name| name.strip_suffix('\''))
            })
            .unwrap_or(name)
            .trim()
            .to_string(),
    )
}

fn builtin_runtime_length_metadata_for_type_name(
    type_name: &str,
) -> Option<IndexedLengthMetadataKind> {
    match type_name {
        "Int8Array" | "Uint8Array" | "Uint8ClampedArray" | "Int16Array" | "Uint16Array"
        | "Int32Array" | "Uint32Array" | "Float32Array" | "Float64Array" | "BigInt64Array"
        | "BigUint64Array" => Some(IndexedLengthMetadataKind::TypedArrayElementLength),
        _ => None,
    }
}

fn builtin_typed_array_element_shape(type_name: &str) -> PatternBindingShape {
    let ty = match type_name {
        "BigInt64Array" | "BigUint64Array" => CheckedType::Unknown,
        _ => CheckedType::Known(TrackedTypeSet::NUMBER),
    };
    PatternBindingShape::from_type(ty)
}

fn split_top_level_type_argument_texts(text: &str) -> Vec<String> {
    let text = text.trim();
    let text = if text.starts_with('<') && text.ends_with('>') {
        &text[1..text.len() - 1]
    } else if let Some(inner) = type_argument_list_text(text) {
        inner
    } else {
        text
    };
    split_top_level_text(text, b',')
        .into_iter()
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn exact_indexed_access_selection_from_binding_shape(
    shape: &PatternBindingShape,
) -> Option<IndexedAccessSelection> {
    match shape {
        PatternBindingShape::Object {
            properties,
            string_index,
            numeric_index,
            ..
        } => Some(IndexedAccessSelection {
            property_names: properties.keys().cloned().collect(),
            any_property: string_index.is_some(),
            numeric_index: numeric_index.is_some() || string_index.is_some(),
            ..IndexedAccessSelection::default()
        }),
        PatternBindingShape::Array {
            elements,
            rest_element,
            ..
        } => Some(IndexedAccessSelection {
            element_indices: (0..elements.len()).collect(),
            numeric_index: rest_element.is_some(),
            ..IndexedAccessSelection::default()
        }),
        PatternBindingShape::Plain(_) => None,
    }
}

fn exact_mapped_type_keys_from_selection(
    selection: &IndexedAccessSelection,
) -> Option<Vec<ExactMappedTypeKey>> {
    let mut keys = Vec::new();
    for name in &selection.property_names {
        keys.push(ExactMappedTypeKey::Property(name.clone()));
    }
    for index in &selection.element_indices {
        keys.push(ExactMappedTypeKey::Element(*index));
    }
    if selection.any_property {
        keys.push(ExactMappedTypeKey::StringIndex);
    }
    if selection.numeric_index {
        keys.push(ExactMappedTypeKey::NumericIndex);
    }
    Some(keys)
}

fn type_argument_list_text(text: &str) -> Option<&str> {
    let text = strip_enclosing_type_parens(text.trim());
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut start = None;
    for (index, byte) in bytes.iter().copied().enumerate() {
        match byte {
            b'<' => {
                if depth == 0 {
                    start = Some(index);
                }
                depth += 1;
            }
            b'>' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    let start = start?;
                    return Some(text[start + 1..index].trim());
                }
            }
            _ => {}
        }
    }
    None
}

fn array_element_type_text(text: &str) -> Option<&str> {
    let text = strip_enclosing_type_parens(text.trim());
    text.strip_suffix("[]")
        .map(str::trim)
        .filter(|element| !element.is_empty())
}

fn is_property_name_node(kind: SyntaxNodeKind) -> bool {
    matches!(
        kind,
        SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::IdentifierExpression
            | SyntaxNodeKind::LiteralExpression
    )
}

fn is_type_syntax_kind(kind: SyntaxNodeKind) -> bool {
    matches!(
        kind,
        SyntaxNodeKind::TypeReference
            | SyntaxNodeKind::UnionType
            | SyntaxNodeKind::IntersectionType
            | SyntaxNodeKind::ParenthesizedType
            | SyntaxNodeKind::LiteralType
            | SyntaxNodeKind::ArrayType
            | SyntaxNodeKind::TupleType
            | SyntaxNodeKind::TypeLiteral
            | SyntaxNodeKind::IndexedAccessType
            | SyntaxNodeKind::FunctionType
            | SyntaxNodeKind::ConstructorType
            | SyntaxNodeKind::ConditionalType
            | SyntaxNodeKind::MappedType
            | SyntaxNodeKind::TypeQuery
            | SyntaxNodeKind::TypePredicate
            | SyntaxNodeKind::TypeOperator
    )
}

fn is_binding_target_kind(node: &&GreenNode) -> bool {
    matches!(
        node.kind(),
        SyntaxNodeKind::BindingIdentifier
            | SyntaxNodeKind::ArrayBindingPattern
            | SyntaxNodeKind::ObjectBindingPattern
    )
}

fn is_statement_kind(kind: SyntaxNodeKind) -> bool {
    matches!(
        kind,
        SyntaxNodeKind::BlockStatement
            | SyntaxNodeKind::LabeledStatement
            | SyntaxNodeKind::ExpressionStatement
            | SyntaxNodeKind::VariableStatement
            | SyntaxNodeKind::UsingDeclaration
            | SyntaxNodeKind::IfStatement
            | SyntaxNodeKind::WhileStatement
            | SyntaxNodeKind::DoWhileStatement
            | SyntaxNodeKind::ForStatement
            | SyntaxNodeKind::ForInStatement
            | SyntaxNodeKind::ForOfStatement
            | SyntaxNodeKind::SwitchStatement
            | SyntaxNodeKind::ReturnStatement
            | SyntaxNodeKind::ThrowStatement
            | SyntaxNodeKind::TryStatement
            | SyntaxNodeKind::FunctionDeclaration
            | SyntaxNodeKind::ClassDeclaration
    )
}

fn target_index(targets: &[JumpTarget], label: Option<&str>) -> Option<usize> {
    match label {
        Some(label) => targets
            .iter()
            .rposition(|target| target.label.as_deref() == Some(label)),
        None => targets.len().checked_sub(1),
    }
}

fn compound_assignment_result_type(
    lhs: CheckedType,
    rhs: CheckedType,
    operator: TokenKind,
) -> CheckedType {
    match operator {
        TokenKind::PlusEquals => additive_assignment_result_type(lhs, rhs),
        TokenKind::MinusEquals
        | TokenKind::StarEquals
        | TokenKind::StarStarEquals
        | TokenKind::SlashEquals
        | TokenKind::PercentEquals
        | TokenKind::AmpersandEquals
        | TokenKind::BarEquals
        | TokenKind::CaretEquals
        | TokenKind::ShiftLeftEquals
        | TokenKind::ShiftRightEquals
        | TokenKind::UnsignedShiftRightEquals => arithmetic_assignment_result_type(lhs, rhs),
        _ => CheckedType::Unknown,
    }
}

fn binary_expression_result_type(
    lhs: CheckedType,
    rhs: CheckedType,
    operator: TokenKind,
) -> CheckedType {
    match operator {
        TokenKind::Plus => additive_assignment_result_type(lhs, rhs),
        TokenKind::Minus
        | TokenKind::Star
        | TokenKind::StarStar
        | TokenKind::Slash
        | TokenKind::Percent
        | TokenKind::Ampersand
        | TokenKind::Bar
        | TokenKind::Caret
        | TokenKind::ShiftLeft
        | TokenKind::ShiftRight
        | TokenKind::UnsignedShiftRight => arithmetic_assignment_result_type(lhs, rhs),
        TokenKind::EqualsEquals
        | TokenKind::EqualsEqualsEquals
        | TokenKind::BangEquals
        | TokenKind::BangEqualsEquals
        | TokenKind::LessThan
        | TokenKind::LessThanEquals
        | TokenKind::GreaterThan
        | TokenKind::GreaterThanEquals
        | TokenKind::InstanceofKeyword
        | TokenKind::InKeyword => CheckedType::Known(TrackedTypeSet::BOOLEAN),
        _ => CheckedType::Unknown,
    }
}

fn arithmetic_assignment_result_type(lhs: CheckedType, rhs: CheckedType) -> CheckedType {
    match (lhs, rhs) {
        (CheckedType::Any, _) | (_, CheckedType::Any) => CheckedType::Any,
        _ => CheckedType::Known(TrackedTypeSet::NUMBER),
    }
}

fn additive_assignment_result_type(lhs: CheckedType, rhs: CheckedType) -> CheckedType {
    match (lhs, rhs) {
        (CheckedType::Any, _) | (_, CheckedType::Any) => CheckedType::Any,
        (CheckedType::Never, _) | (_, CheckedType::Never) => CheckedType::Never,
        (CheckedType::Unknown, _)
        | (_, CheckedType::Unknown)
        | (CheckedType::UnknownNonNull, _)
        | (_, CheckedType::UnknownNonNull) => CheckedType::Unknown,
        (CheckedType::Known(lhs_types), CheckedType::Known(rhs_types)) => {
            if lhs_types.contains(TrackedTypeSet::STRING)
                || rhs_types.contains(TrackedTypeSet::STRING)
            {
                return CheckedType::Known(TrackedTypeSet::STRING);
            }
            CheckedType::Known(TrackedTypeSet::NUMBER)
        }
    }
}

fn parse_union_type_text(text: &str) -> Option<CheckedType> {
    let parts = split_top_level_text(text, b'|');
    if parts.is_empty() {
        return None;
    }
    let mut ty = CheckedType::Never;
    for part in parts {
        let next = parse_single_type_text(part)?;
        ty = ty.join(next);
    }
    Some(ty)
}

fn split_top_level_conditional_type_text(text: &str) -> Option<(&str, &str, &str, &str)> {
    let text = strip_enclosing_type_parens(text.trim());
    let (check, remainder) = split_top_level_keyword(text, "extends")?;
    let (constraint, remainder) = split_top_level_char(remainder, b'?')?;
    let (when_true, when_false) = split_top_level_char(remainder, b':')?;
    Some((
        check.trim(),
        constraint.trim(),
        when_true.trim(),
        when_false.trim(),
    ))
}

fn split_top_level_text(text: &str, separator: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            current
                if current == separator
                    && angle_depth == 0
                    && brace_depth == 0
                    && bracket_depth == 0
                    && paren_depth == 0 =>
            {
                parts.push(text[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
        index += 1;
    }
    parts.push(text[start..].trim());
    parts
}

fn split_top_level_char(text: &str, target: u8) -> Option<(&str, &str)> {
    let bytes = text.as_bytes();
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for (index, byte) in bytes.iter().copied().enumerate() {
        match byte {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            current
                if current == target
                    && angle_depth == 0
                    && brace_depth == 0
                    && bracket_depth == 0
                    && paren_depth == 0 =>
            {
                return Some((&text[..index], &text[index + 1..]));
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_bracket_head(text: &str) -> Option<(&str, &str)> {
    let text = text.trim();
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'[') {
        return None;
    }
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    for (index, byte) in bytes.iter().copied().enumerate() {
        match byte {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                if bracket_depth == 0 && angle_depth == 0 && brace_depth == 0 && paren_depth == 0 {
                    return Some((text[1..index].trim(), text[index + 1..].trim()));
                }
            }
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            _ => {}
        }
    }
    None
}

fn split_top_level_keyword<'a>(text: &'a str, keyword: &str) -> Option<(&'a str, &'a str)> {
    let bytes = text.as_bytes();
    let keyword_bytes = keyword.as_bytes();
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut index = 0;
    while index + keyword_bytes.len() <= bytes.len() {
        match bytes[index] {
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            _ => {}
        }
        if angle_depth == 0
            && brace_depth == 0
            && bracket_depth == 0
            && paren_depth == 0
            && bytes[index..].starts_with(keyword_bytes)
        {
            let before = index
                .checked_sub(1)
                .and_then(|slot| bytes.get(slot).copied());
            let after = bytes.get(index + keyword_bytes.len()).copied();
            let before_ok = before.is_none_or(|byte| !is_identifier_continue_byte(byte));
            let after_ok = after.is_none_or(|byte| !is_identifier_continue_byte(byte));
            if before_ok && after_ok {
                return Some((&text[..index], &text[index + keyword_bytes.len()..]));
            }
        }
        index += 1;
    }
    None
}

fn parse_mapped_type_text(text: &str) -> Option<ParsedMappedTypeText<'_>> {
    let body = type_literal_body_text(text)?.trim();
    let body = strip_leading_mapped_readonly_modifier(body);
    let (parameter_body, post_parameter) = split_top_level_bracket_head(body)?;
    let (parameter_name, parameter_tail) = split_top_level_keyword(parameter_body, "in")?;
    let parameter_name = parameter_name.trim();
    if parameter_name.is_empty() {
        return None;
    }
    let (key_source_text, remap_text) = split_top_level_keyword(parameter_tail, "as")
        .map(|(source, remap)| (source.trim(), Some(remap.trim())))
        .unwrap_or((parameter_tail.trim(), None));
    if key_source_text.is_empty() {
        return None;
    }
    let post_parameter = post_parameter.trim();
    let optional_modifier = mapped_optional_modifier(post_parameter);
    let value_text = remainder_after_mapped_optional_modifier(post_parameter)
        .strip_prefix(':')
        .map(str::trim)
        .filter(|text| !text.is_empty());
    Some(ParsedMappedTypeText {
        parameter_name,
        key_source_text,
        remap_text,
        value_text,
        optional_modifier,
    })
}

fn strip_leading_mapped_readonly_modifier(text: &str) -> &str {
    let text = text.trim_start();
    let after_sign = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .map(str::trim_start)
        .unwrap_or(text);
    after_sign
        .strip_prefix("readonly")
        .map(str::trim_start)
        .unwrap_or(text)
}

fn mapped_optional_modifier(text: &str) -> MappedOptionalModifier {
    let text = text.trim_start();
    if text.starts_with("-?") {
        MappedOptionalModifier::Remove
    } else if text.starts_with('?') || text.starts_with("+?") {
        MappedOptionalModifier::Add
    } else {
        MappedOptionalModifier::Preserve
    }
}

fn remainder_after_mapped_optional_modifier(text: &str) -> &str {
    let text = text.trim_start();
    text.strip_prefix("+?")
        .or_else(|| text.strip_prefix("-?"))
        .or_else(|| text.strip_prefix('?'))
        .unwrap_or(text)
        .trim_start()
}

fn strip_enclosing_type_parens(text: &str) -> &str {
    let mut text = text.trim();
    loop {
        let bytes = text.as_bytes();
        if bytes.first() != Some(&b'(') || bytes.last() != Some(&b')') {
            return text;
        }
        let mut depth = 0usize;
        let mut closes_at_end = false;
        for (index, byte) in bytes.iter().copied().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        closes_at_end = index + 1 == bytes.len();
                        break;
                    }
                }
                _ => {}
            }
        }
        if !closes_at_end {
            return text;
        }
        text = text[1..text.len() - 1].trim();
    }
}

fn split_top_level_indexed_access_text(text: &str) -> Option<(&str, &str)> {
    let text = strip_enclosing_type_parens(text.trim());
    let bytes = text.as_bytes();
    if bytes.last() != Some(&b']') {
        return None;
    }
    let mut angle_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut start = None;
    for (index, byte) in bytes.iter().copied().enumerate().rev() {
        if let Some(active_quote) = quote {
            if byte == active_quote && (index == 0 || bytes[index - 1] != b'\\') {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b']' => bracket_depth += 1,
            b'[' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                if bracket_depth == 0 && angle_depth == 0 && brace_depth == 0 && paren_depth == 0 {
                    start = Some(index);
                    break;
                }
            }
            b'>' => angle_depth += 1,
            b'<' => angle_depth = angle_depth.saturating_sub(1),
            b'}' => brace_depth += 1,
            b'{' => brace_depth = brace_depth.saturating_sub(1),
            b')' => paren_depth += 1,
            b'(' => paren_depth = paren_depth.saturating_sub(1),
            _ => {}
        }
    }
    let start = start?;
    let base = text[..start].trim();
    let index = text[start + 1..text.len() - 1].trim();
    if base.is_empty() || index.is_empty() {
        return None;
    }
    Some((base, index))
}

fn strip_top_level_type_arguments(text: &str) -> &str {
    let mut angle_depth = 0usize;
    let bytes = text.as_bytes();
    for (index, byte) in bytes.iter().copied().enumerate() {
        match byte {
            b'<' if angle_depth == 0 => return text[..index].trim(),
            b'<' => angle_depth += 1,
            b'>' => angle_depth = angle_depth.saturating_sub(1),
            _ => {}
        }
    }
    text
}

fn is_identifier_continue_byte(byte: u8) -> bool {
    matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$')
}

fn parse_single_type_text(text: &str) -> Option<CheckedType> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text.starts_with('{') {
        return Some(CheckedType::Known(TrackedTypeSet::OBJECT));
    }
    if text.starts_with('[') || text.ends_with("[]") {
        return Some(CheckedType::Known(TrackedTypeSet::OBJECT));
    }
    if text.contains("=>") {
        return Some(CheckedType::Known(TrackedTypeSet::FUNCTION));
    }
    if (text.starts_with('"') && text.ends_with('"'))
        || (text.starts_with('\'') && text.ends_with('\''))
    {
        return Some(CheckedType::Known(TrackedTypeSet::STRING));
    }
    if text.chars().all(|ch| ch.is_ascii_digit()) {
        return Some(CheckedType::Known(TrackedTypeSet::NUMBER));
    }
    match text {
        "string" => Some(CheckedType::Known(TrackedTypeSet::STRING)),
        "number" => Some(CheckedType::Known(TrackedTypeSet::NUMBER)),
        "boolean" | "true" | "false" => Some(CheckedType::Known(TrackedTypeSet::BOOLEAN)),
        "null" => Some(CheckedType::Known(TrackedTypeSet::NULL)),
        "undefined" | "void" => Some(CheckedType::Known(TrackedTypeSet::UNDEFINED)),
        "object" => Some(CheckedType::Known(TrackedTypeSet::OBJECT)),
        "any" => Some(CheckedType::Any),
        "unknown" => Some(CheckedType::Unknown),
        "never" => Some(CheckedType::Never),
        _ => None,
    }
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

fn unquote_enclosed_text(text: &str, first: u8, last: u8) -> &str {
    if text.len() >= 2 {
        let bytes = text.as_bytes();
        if bytes[0] == first && bytes[text.len() - 1] == last {
            return &text[1..text.len() - 1];
        }
    }
    text
}
