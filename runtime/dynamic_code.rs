use std::sync::Arc;

use crate::compatibility::{CURRENT_IR_COMPATIBILITY_VERSION, CURRENT_METADATA_LAYOUT_VERSION};
use crate::compiler::{
    JitCodeHandle, JitFragmentKind, JitOptimizationTier, JitParseGoal, JitSemanticKey,
    JitToolingPinKind, JitToolingPinRecord,
};
use crate::runtime::gc::tracing_descriptor::{ObjectHeader, UNDEFINED_VALUE, Value};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DynamicCodeKind {
    DirectEval,
    IndirectEval,
    FunctionConstructor,
    GeneratedModule,
}

impl DynamicCodeKind {
    fn expected_fragment_kind(self) -> JitFragmentKind {
        match self {
            Self::DirectEval => JitFragmentKind::DirectEval,
            Self::IndirectEval => JitFragmentKind::IndirectEval,
            Self::FunctionConstructor => JitFragmentKind::FunctionConstructor,
            Self::GeneratedModule => JitFragmentKind::GeneratedModule,
        }
    }

    fn expected_parse_goal(self) -> JitParseGoal {
        match self {
            Self::DirectEval | Self::IndirectEval => JitParseGoal::Script,
            Self::FunctionConstructor => JitParseGoal::FunctionConstructor,
            Self::GeneratedModule => JitParseGoal::Module,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedSourceOrigin {
    pub kind: DynamicCodeKind,
    pub realm_id: u64,
    pub owner_script_id: u32,
    pub lexical_shape_id: Option<u64>,
    pub global_shape_id: Option<u64>,
    pub source_hash: u64,
    pub policy_flags: u32,
    pub display_name: String,
}

impl GeneratedSourceOrigin {
    pub fn new(
        kind: DynamicCodeKind,
        realm_id: u64,
        owner_script_id: u32,
        lexical_shape_id: Option<u64>,
        global_shape_id: Option<u64>,
        source_hash: u64,
        policy_flags: u32,
        display_name: impl Into<String>,
    ) -> Self {
        Self {
            kind,
            realm_id,
            owner_script_id,
            lexical_shape_id,
            global_shape_id,
            source_hash,
            policy_flags,
            display_name: display_name.into(),
        }
    }

    pub fn direct_eval(
        realm_id: u64,
        owner_script_id: u32,
        lexical_shape_id: u64,
        global_shape_id: Option<u64>,
        source_hash: u64,
        policy_flags: u32,
        display_name: impl Into<String>,
    ) -> Self {
        Self::new(
            DynamicCodeKind::DirectEval,
            realm_id,
            owner_script_id,
            Some(lexical_shape_id),
            global_shape_id,
            source_hash,
            policy_flags,
            display_name,
        )
    }

    pub fn indirect_eval(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        policy_flags: u32,
        display_name: impl Into<String>,
    ) -> Self {
        Self::new(
            DynamicCodeKind::IndirectEval,
            realm_id,
            owner_script_id,
            None,
            global_shape_id,
            source_hash,
            policy_flags,
            display_name,
        )
    }

    pub fn function_constructor(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        policy_flags: u32,
        display_name: impl Into<String>,
    ) -> Self {
        Self::new(
            DynamicCodeKind::FunctionConstructor,
            realm_id,
            owner_script_id,
            None,
            global_shape_id,
            source_hash,
            policy_flags,
            display_name,
        )
    }

    pub fn generated_module(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        policy_flags: u32,
        display_name: impl Into<String>,
    ) -> Self {
        Self::new(
            DynamicCodeKind::GeneratedModule,
            realm_id,
            owner_script_id,
            None,
            global_shape_id,
            source_hash,
            policy_flags,
            display_name,
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectEvalSite {
    pub owner_display_name: String,
    pub line: u32,
    pub column: u32,
    pub ordinal: u32,
}

impl DirectEvalSite {
    pub fn new(
        owner_display_name: impl Into<String>,
        line: u32,
        column: u32,
        ordinal: u32,
    ) -> Self {
        Self {
            owner_display_name: owner_display_name.into(),
            line,
            column,
            ordinal,
        }
    }

    fn default_display_name(&self) -> String {
        format!(
            "eval@{}:{}:{}#{}",
            self.owner_display_name, self.line, self.column, self.ordinal
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynamicCodeRequest {
    kind: DynamicCodeKind,
    realm_id: u64,
    owner_script_id: u32,
    lexical_shape_id: Option<u64>,
    global_shape_id: Option<u64>,
    source_hash: u64,
    policy_flags: u32,
    strict_mode: bool,
    loader_id: Option<u64>,
    loader_conditions_hash: Option<u64>,
    function_parameter_signature_hash: Option<u64>,
    display_name: String,
}

impl DynamicCodeRequest {
    pub fn direct_eval(
        realm_id: u64,
        owner_script_id: u32,
        lexical_shape_id: u64,
        global_shape_id: Option<u64>,
        source_hash: u64,
        site: DirectEvalSite,
    ) -> Self {
        Self {
            kind: DynamicCodeKind::DirectEval,
            realm_id,
            owner_script_id,
            lexical_shape_id: Some(lexical_shape_id),
            global_shape_id,
            source_hash,
            policy_flags: 0,
            strict_mode: true,
            loader_id: None,
            loader_conditions_hash: None,
            function_parameter_signature_hash: None,
            display_name: site.default_display_name(),
        }
    }

    pub fn indirect_eval(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        ordinal: u32,
    ) -> Self {
        Self {
            kind: DynamicCodeKind::IndirectEval,
            realm_id,
            owner_script_id,
            lexical_shape_id: None,
            global_shape_id,
            source_hash,
            policy_flags: 0,
            strict_mode: true,
            loader_id: None,
            loader_conditions_hash: None,
            function_parameter_signature_hash: None,
            display_name: format!("indirect-eval@realm-{realm_id}#{ordinal}"),
        }
    }

    pub fn function_constructor(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        function_parameter_signature_hash: u64,
        ordinal: u32,
    ) -> Self {
        Self {
            kind: DynamicCodeKind::FunctionConstructor,
            realm_id,
            owner_script_id,
            lexical_shape_id: None,
            global_shape_id,
            source_hash,
            policy_flags: 0,
            strict_mode: true,
            loader_id: None,
            loader_conditions_hash: None,
            function_parameter_signature_hash: Some(function_parameter_signature_hash),
            display_name: format!("Function@realm-{realm_id}#{ordinal}"),
        }
    }

    pub fn generated_module(
        realm_id: u64,
        owner_script_id: u32,
        global_shape_id: Option<u64>,
        source_hash: u64,
        loader_id: u64,
        loader_conditions_hash: u64,
        display_name: Option<String>,
    ) -> Self {
        let display_name = match display_name {
            Some(name) => format!("generated-module:{name}"),
            None => format!("generated-module:{source_hash:x}"),
        };
        Self {
            kind: DynamicCodeKind::GeneratedModule,
            realm_id,
            owner_script_id,
            lexical_shape_id: None,
            global_shape_id,
            source_hash,
            policy_flags: 0,
            strict_mode: true,
            loader_id: Some(loader_id),
            loader_conditions_hash: Some(loader_conditions_hash),
            function_parameter_signature_hash: None,
            display_name,
        }
    }

    pub fn with_policy_flags(mut self, policy_flags: u32) -> Self {
        self.policy_flags = policy_flags;
        self
    }

    pub fn with_strict_mode(mut self, strict_mode: bool) -> Self {
        self.strict_mode = strict_mode;
        self
    }

    pub fn with_display_name(mut self, display_name: impl Into<String>) -> Self {
        self.display_name = display_name.into();
        self
    }

    pub fn kind(&self) -> DynamicCodeKind {
        self.kind
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn origin(&self) -> GeneratedSourceOrigin {
        self.assert_invariants();
        GeneratedSourceOrigin::new(
            self.kind,
            self.realm_id,
            self.owner_script_id,
            self.lexical_shape_id,
            self.global_shape_id,
            self.source_hash,
            self.policy_flags,
            self.display_name.clone(),
        )
    }

    pub fn semantic_key(&self, optimization_tier: JitOptimizationTier) -> JitSemanticKey {
        self.assert_invariants();
        JitSemanticKey {
            fragment_kind: self.kind.expected_fragment_kind(),
            realm_id: self.realm_id,
            parse_goal: self.kind.expected_parse_goal(),
            strict_mode: self.strict_mode,
            source_hash: self.source_hash,
            environment_shape_id: self.lexical_shape_id,
            global_shape_id: self.global_shape_id,
            loader_id: self.loader_id,
            loader_conditions_hash: self.loader_conditions_hash,
            function_parameter_signature_hash: self.function_parameter_signature_hash,
            metadata_layout_version: CURRENT_METADATA_LAYOUT_VERSION,
            ir_compatibility_version: CURRENT_IR_COMPATIBILITY_VERSION,
            optimization_tier,
        }
    }

    fn assert_invariants(&self) {
        match self.kind {
            DynamicCodeKind::DirectEval => {
                assert!(
                    self.lexical_shape_id.is_some(),
                    "direct eval requires a lexical environment shape id"
                );
                assert!(
                    self.loader_id.is_none() && self.loader_conditions_hash.is_none(),
                    "direct eval may not carry loader-scoped module identity"
                );
                assert!(
                    self.function_parameter_signature_hash.is_none(),
                    "direct eval may not carry a function-constructor parameter signature"
                );
            }
            DynamicCodeKind::IndirectEval => {
                assert!(
                    self.lexical_shape_id.is_none(),
                    "indirect eval may not capture a lexical environment shape"
                );
                assert!(
                    self.loader_id.is_none() && self.loader_conditions_hash.is_none(),
                    "indirect eval may not carry loader-scoped module identity"
                );
                assert!(
                    self.function_parameter_signature_hash.is_none(),
                    "indirect eval may not carry a function-constructor parameter signature"
                );
            }
            DynamicCodeKind::FunctionConstructor => {
                assert!(
                    self.lexical_shape_id.is_none(),
                    "function constructors may not capture a lexical environment shape"
                );
                assert!(
                    self.loader_id.is_none() && self.loader_conditions_hash.is_none(),
                    "function constructors may not carry loader-scoped module identity"
                );
                assert!(
                    self.function_parameter_signature_hash.is_some(),
                    "function constructors require a parameter-signature hash"
                );
            }
            DynamicCodeKind::GeneratedModule => {
                assert!(
                    self.lexical_shape_id.is_none(),
                    "generated modules may not capture a lexical environment shape"
                );
                assert!(
                    self.loader_id.is_some() && self.loader_conditions_hash.is_some(),
                    "generated modules require loader identity and loader-conditions hashing"
                );
                assert!(
                    self.function_parameter_signature_hash.is_none(),
                    "generated modules may not carry a function-constructor parameter signature"
                );
            }
        }
    }
}

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedModuleState {
    Instantiated,
    Evaluating,
    Evaluated,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeneratedModuleExportKind {
    Local,
    ReExport,
    NamespaceReExport,
    StarReExport,
    Default,
    ExportEquals,
    AsNamespace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeneratedModuleExport {
    pub kind: GeneratedModuleExportKind,
    pub exported_name: String,
    pub local_name: Option<String>,
    pub module_specifier: Option<String>,
    pub type_only: bool,
    pub declared_type: Option<String>,
}

impl GeneratedModuleExport {
    pub fn new(
        kind: GeneratedModuleExportKind,
        exported_name: impl Into<String>,
        local_name: Option<String>,
        module_specifier: Option<String>,
        type_only: bool,
        declared_type: Option<String>,
    ) -> Self {
        Self {
            kind,
            exported_name: exported_name.into(),
            local_name,
            module_specifier,
            type_only,
            declared_type,
        }
    }
}

#[derive(Debug)]
struct DynamicFunctionObjectInner {
    #[allow(dead_code)]
    header: ObjectHeader,
    code: JitCodeHandle,
    origin: Arc<GeneratedSourceOrigin>,
    environment: Value,
    home_object: Value,
}

#[derive(Clone, Debug)]
pub struct DynamicFunctionObject {
    inner: Arc<DynamicFunctionObjectInner>,
}

impl DynamicFunctionObject {
    pub fn new(
        code: JitCodeHandle,
        origin: GeneratedSourceOrigin,
        environment: Option<Value>,
        home_object: Option<Value>,
    ) -> Self {
        assert_ne!(
            origin.kind,
            DynamicCodeKind::GeneratedModule,
            "generated modules must be published through GeneratedModuleObject",
        );
        validate_code_handle_identity(&code, &origin, None);
        Self {
            inner: Arc::new(DynamicFunctionObjectInner {
                header: ObjectHeader::default(),
                code,
                origin: Arc::new(origin),
                environment: environment.unwrap_or(UNDEFINED_VALUE),
                home_object: home_object.unwrap_or(UNDEFINED_VALUE),
            }),
        }
    }

    pub fn code_handle(&self) -> &JitCodeHandle {
        &self.inner.code
    }

    pub fn origin(&self) -> &GeneratedSourceOrigin {
        self.inner.origin.as_ref()
    }

    pub fn environment(&self) -> Value {
        self.inner.environment
    }

    pub fn home_object(&self) -> Value {
        self.inner.home_object
    }

    pub fn active_frame_count(&self) -> usize {
        self.inner.code.active_frame_count()
    }

    pub fn pin_for_tooling(&self, kind: JitToolingPinKind) -> JitToolingPinRecord {
        self.inner.code.pin_for_tooling(kind)
    }

    pub fn enter_frame(&self) -> ActiveDynamicCodeFrame {
        ActiveDynamicCodeFrame {
            fragment_id: self.inner.code.fragment_id(),
            function_id: self.inner.code.function_id(),
            guard: self.inner.code.enter_frame(),
        }
    }
}

#[derive(Debug)]
struct GeneratedModuleObjectInner {
    #[allow(dead_code)]
    header: ObjectHeader,
    code: JitCodeHandle,
    origin: Arc<GeneratedSourceOrigin>,
    loader_id: Option<u64>,
    exports: Vec<GeneratedModuleExport>,
    namespace_object: Value,
    state: GeneratedModuleState,
}

#[derive(Clone, Debug)]
pub struct GeneratedModuleObject {
    inner: Arc<GeneratedModuleObjectInner>,
}

impl GeneratedModuleObject {
    pub fn new(
        code: JitCodeHandle,
        origin: GeneratedSourceOrigin,
        loader_id: Option<u64>,
        exports: Vec<GeneratedModuleExport>,
        namespace_object: Option<Value>,
        state: GeneratedModuleState,
    ) -> Self {
        assert_eq!(
            origin.kind,
            DynamicCodeKind::GeneratedModule,
            "generated modules must publish a GeneratedModule origin",
        );
        validate_code_handle_identity(&code, &origin, loader_id);
        Self {
            inner: Arc::new(GeneratedModuleObjectInner {
                header: ObjectHeader::default(),
                code,
                origin: Arc::new(origin),
                loader_id,
                exports,
                namespace_object: namespace_object.unwrap_or(UNDEFINED_VALUE),
                state,
            }),
        }
    }

    pub fn code_handle(&self) -> &JitCodeHandle {
        &self.inner.code
    }

    pub fn origin(&self) -> &GeneratedSourceOrigin {
        self.inner.origin.as_ref()
    }

    pub fn loader_id(&self) -> Option<u64> {
        self.inner.loader_id
    }

    pub fn exports(&self) -> &[GeneratedModuleExport] {
        &self.inner.exports
    }

    pub fn namespace_object(&self) -> Value {
        self.inner.namespace_object
    }

    pub fn state(&self) -> GeneratedModuleState {
        self.inner.state
    }

    pub fn active_frame_count(&self) -> usize {
        self.inner.code.active_frame_count()
    }

    pub fn pin_for_tooling(&self, kind: JitToolingPinKind) -> JitToolingPinRecord {
        self.inner.code.pin_for_tooling(kind)
    }

    pub fn enter_evaluation_frame(&self) -> ActiveDynamicCodeFrame {
        ActiveDynamicCodeFrame {
            fragment_id: self.inner.code.fragment_id(),
            function_id: self.inner.code.function_id(),
            guard: self.inner.code.enter_frame(),
        }
    }
}

pub struct ActiveDynamicCodeFrame {
    fragment_id: u32,
    function_id: u32,
    #[allow(dead_code)]
    guard: crate::compiler::jit_cache::JitActiveFrame,
}

impl ActiveDynamicCodeFrame {
    pub fn fragment_id(&self) -> u32 {
        self.fragment_id
    }

    pub fn function_id(&self) -> u32 {
        self.function_id
    }
}

impl std::fmt::Debug for ActiveDynamicCodeFrame {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ActiveDynamicCodeFrame")
            .field("fragment_id", &self.fragment_id)
            .field("function_id", &self.function_id)
            .finish()
    }
}

fn validate_code_handle_identity(
    code: &JitCodeHandle,
    origin: &GeneratedSourceOrigin,
    loader_id: Option<u64>,
) {
    let key = code.key();
    let expected_fragment_kind = origin.kind.expected_fragment_kind();
    assert_eq!(
        key.fragment_kind, expected_fragment_kind,
        "dynamic-code origin {:?} must wrap a {:?} JIT fragment, got {:?}",
        origin.kind, expected_fragment_kind, key.fragment_kind
    );

    let expected_parse_goal = origin.kind.expected_parse_goal();
    assert_eq!(
        key.parse_goal, expected_parse_goal,
        "dynamic-code origin {:?} must use {:?} parse goal, got {:?}",
        origin.kind, expected_parse_goal, key.parse_goal
    );

    assert_eq!(
        key.realm_id, origin.realm_id,
        "dynamic-code origin realm {} must match wrapped JIT realm {}",
        origin.realm_id, key.realm_id
    );
    assert_eq!(
        key.source_hash, origin.source_hash,
        "dynamic-code origin source hash {:#x} must match wrapped JIT source hash {:#x}",
        origin.source_hash, key.source_hash
    );
    assert_eq!(
        key.environment_shape_id, origin.lexical_shape_id,
        "dynamic-code origin lexical shape {:?} must match wrapped JIT lexical shape {:?}",
        origin.lexical_shape_id, key.environment_shape_id
    );
    assert_eq!(
        key.global_shape_id, origin.global_shape_id,
        "dynamic-code origin global shape {:?} must match wrapped JIT global shape {:?}",
        origin.global_shape_id, key.global_shape_id
    );
    assert_eq!(
        key.metadata_layout_version, CURRENT_METADATA_LAYOUT_VERSION,
        "dynamic-code origin {:?} must use metadata layout version {}, got {}",
        origin.kind, CURRENT_METADATA_LAYOUT_VERSION, key.metadata_layout_version
    );
    assert_eq!(
        key.ir_compatibility_version, CURRENT_IR_COMPATIBILITY_VERSION,
        "dynamic-code origin {:?} must use IR compatibility version {}, got {}",
        origin.kind, CURRENT_IR_COMPATIBILITY_VERSION, key.ir_compatibility_version
    );

    if matches!(origin.kind, DynamicCodeKind::GeneratedModule) {
        assert_eq!(
            key.loader_id, loader_id,
            "generated-module loader id {:?} must match wrapped JIT loader {:?}",
            loader_id, key.loader_id
        );
    } else {
        assert!(
            key.loader_id.is_none(),
            "non-module dynamic-code objects may not wrap loader-scoped JIT fragments"
        );
    }
}
