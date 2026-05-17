use ts4::compiler::{AllocationFamily, SpecializationEvidence};
use ts4::frontend::{
    AmbientDeclarationSource, CheckedBoundsCheckEvidenceKind, CheckedCallTargetEvidenceKind,
    CheckedMemberSlotEvidenceKind, CheckedSource, FileId, IndexedLengthMetadataKind, JsxMode,
    ParseGoal, ParseOptions, PreparedAmbientDeclarations, ReceiverMethodProofKind,
    ReceiverPropertyProofKind, ReceiverSlotGuardRequirement, ScopeId, ScopeKind, SourceText,
    bind_parsed_source, check_parsed_source, parse_source, prepare_ambient_declarations,
};

fn check_typescript_script(
    file_id: u32,
    text: &str,
) -> (SourceText, ts4::frontend::BoundSource, CheckedSource) {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();
    assert!(
        parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        parsed.lex_diagnostics
    );
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );
    let bound = bind_parsed_source(&source, &parsed);
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = check_parsed_source(&source, &parsed, &bound);
    (source, bound, checked)
}

fn check_typescript_module(
    file_id: u32,
    text: &str,
) -> (SourceText, ts4::frontend::BoundSource, CheckedSource) {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();
    assert!(
        parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        parsed.lex_diagnostics
    );
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );
    let bound = bind_parsed_source(&source, &parsed);
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = check_parsed_source(&source, &parsed, &bound);
    (source, bound, checked)
}

fn child_scopes_of_kind(
    bound: &ts4::frontend::BoundSource,
    parent: ScopeId,
    kind: ScopeKind,
) -> Vec<ScopeId> {
    bound
        .scope(parent)
        .children
        .iter()
        .copied()
        .filter(|scope| bound.scope(*scope).kind == kind)
        .collect()
}

fn member_reference_types(checked: &CheckedSource, name: &str) -> Vec<String> {
    checked
        .references
        .iter()
        .filter(|reference| reference.name == name)
        .map(|reference| reference.ty.to_string())
        .collect()
}

fn prepare_script_ambient_declarations(texts: &[&str]) -> PreparedAmbientDeclarations {
    let declarations = texts
        .iter()
        .enumerate()
        .map(|(index, text)| {
            AmbientDeclarationSource::module(FileId::new(10_000 + index as u32), *text)
        })
        .collect::<Vec<_>>();
    prepare_ambient_declarations(&declarations).expect("ambient declarations should prepare")
}

fn check_typescript_script_with_ambient(
    ambient: &PreparedAmbientDeclarations,
    file_id: u32,
    text: &str,
) -> (SourceText, ts4::frontend::BoundSource, CheckedSource) {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Script, JsxMode::Disabled),
    )
    .unwrap();
    assert!(
        parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        parsed.lex_diagnostics
    );
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );
    let bound = ambient.bind_source(&source, &parsed);
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = ambient.check_source(&source, &parsed, &bound);
    (source, bound, checked)
}

fn check_typescript_module_with_ambient(
    ambient: &PreparedAmbientDeclarations,
    file_id: u32,
    text: &str,
) -> (SourceText, ts4::frontend::BoundSource, CheckedSource) {
    let source = SourceText::new(FileId::new(file_id), text);
    let parsed = parse_source(
        &source,
        ParseOptions::typescript(ParseGoal::Module, JsxMode::Disabled),
    )
    .unwrap();
    assert!(
        parsed.lex_diagnostics.is_empty(),
        "{:#?}",
        parsed.lex_diagnostics
    );
    assert!(
        parsed.parse_diagnostics.is_empty(),
        "{:#?}",
        parsed.parse_diagnostics
    );
    let bound = ambient.bind_source(&source, &parsed);
    assert!(bound.diagnostics.is_empty(), "{:#?}", bound.diagnostics);
    let checked = ambient.check_source(&source, &parsed, &bound);
    (source, bound, checked)
}

fn reference_type_for_source_text(
    source: &SourceText,
    checked: &CheckedSource,
    text: &str,
) -> Vec<String> {
    checked
        .references
        .iter()
        .filter_map(|reference| {
            source
                .text_for_span(reference.span)
                .filter(|candidate| candidate.trim() == text)
                .map(|_| reference.ty.to_string())
        })
        .collect()
}

#[test]
fn checker_tracks_branch_sensitive_nullish_and_typeof_narrowing() {
    let (_, bound, checked) = check_typescript_script(
        40,
        "function demo(value: string | number | null | undefined) {\n\
         if (value != null) {\n\
           value;\n\
           if (typeof value === \"string\") {\n\
             value;\n\
           } else {\n\
             value;\n\
           }\n\
         } else {\n\
           value;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | number | null | undefined",
            "string | number",
            "string | number",
            "string",
            "number",
            "null | undefined",
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_updates_current_types_after_assignments_and_reports_impossible_branches() {
    let (_, bound, checked) = check_typescript_script(
        41,
        "function demo(value: string | number | null) {\n\
         if (value === null) {\n\
           value = \"fallback\";\n\
         }\n\
         if (typeof value === \"string\") {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
         if (value !== null) {\n\
           if (value === null) {\n\
             value;\n\
           }\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | number | null",
            "null",
            "string | number",
            "string",
            "number",
            "string | number",
            "string | number",
        ]
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("always false"))
    );
}

#[test]
fn checker_reports_overload_errors_for_merged_interface_call_signatures() {
    let (source, _bound, checked) = check_typescript_script(
        411,
        "interface Parse {\n\
         (value: string): { text: string };\n\
         }\n\
         interface Parse {\n\
         <T extends number>(value: T): { raw: T };\n\
         }\n\
         declare const parse: Parse;\n\
         parse(\"ready\").text;\n\
         parse(1).raw;\n\
         parse(true);\n",
    );

    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![
            (
                "true".to_string(),
                "no overload matches this call".to_string()
            ),
            (
                "true".to_string(),
                "argument 1 type `boolean` is not assignable to type parameter constraint `number`"
                    .to_string()
            ),
        ]
    );
}

#[test]
fn checker_treats_truthy_object_guards_as_non_null_object_paths() {
    let (_, bound, checked) = check_typescript_script(
        42,
        "function demo(value: { label: string } | null) {\n\
         if (value) {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["object | null", "object", "null"]);
}

#[test]
fn checker_tracks_short_circuit_and_conditional_expression_paths() {
    let (_, bound, checked) = check_typescript_script(
        43,
        "function demo(value: { label: string } | null | undefined, fallback: number) {\n\
         value && value;\n\
         value || fallback;\n\
         value ?? fallback;\n\
         const selected = value ? value : fallback;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let fallback = bound.resolve_symbol(function_scope, "fallback").unwrap();
    let value_types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let fallback_types = checked
        .references_for_symbol(fallback)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        value_types,
        vec![
            "object | null | undefined",
            "object",
            "object | null | undefined",
            "object | null | undefined",
            "object | null | undefined",
            "object",
        ]
    );
    assert_eq!(fallback_types, vec!["number", "number", "number"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_declared_types_for_destructured_binding_patterns() {
    let (_, bound, checked) = check_typescript_script(
        44,
        "function demo(\n\
           { label, nested: { count }, maybe = \"fallback\" }: { label: string; nested: { count: number }; maybe?: string },\n\
           [first, second = 1, ...rest]: [string, number?, ...boolean[]],\n\
         ) {\n\
           label;\n\
           count;\n\
           maybe;\n\
           first;\n\
           second;\n\
           rest;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let label = bound.resolve_symbol(function_scope, "label").unwrap();
    let count = bound.resolve_symbol(function_scope, "count").unwrap();
    let maybe = bound.resolve_symbol(function_scope, "maybe").unwrap();
    let first = bound.resolve_symbol(function_scope, "first").unwrap();
    let second = bound.resolve_symbol(function_scope, "second").unwrap();
    let rest = bound.resolve_symbol(function_scope, "rest").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(label)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(maybe)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(first)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(second)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(rest)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["object"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_derives_destructured_variable_types_from_literal_initializers() {
    let (_, bound, checked) = check_typescript_script(
        45,
        "function demo() {\n\
           const { ready, nested: { code }, maybe = 3 } = { ready: true, nested: { code: 2 }, maybe: undefined };\n\
           const [first, second, ...rest] = [1, \"two\", false];\n\
           ready;\n\
           code;\n\
           maybe;\n\
           first;\n\
           second;\n\
           rest;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let ready = bound.resolve_symbol(function_scope, "ready").unwrap();
    let code = bound.resolve_symbol(function_scope, "code").unwrap();
    let maybe = bound.resolve_symbol(function_scope, "maybe").unwrap();
    let first = bound.resolve_symbol(function_scope, "first").unwrap();
    let second = bound.resolve_symbol(function_scope, "second").unwrap();
    let rest = bound.resolve_symbol(function_scope, "rest").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(ready)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(code)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(maybe)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(first)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(second)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(rest)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["object"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_tracks_logical_assignment_updates_and_rhs_narrowing() {
    let (_, bound, checked) = check_typescript_script(
        46,
        "function demo(value: { label: string } | null | undefined, fallback: { label: string }) {\n\
         value &&= value;\n\
         value ??= fallback;\n\
         value;\n\
         value = null;\n\
         value ||= fallback;\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let value_types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        value_types,
        vec![
            "object | null | undefined",
            "object",
            "object | null | undefined",
            "object",
            "object",
            "null",
            "object",
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_tracks_destructuring_assignment_updates_for_mutable_locals() {
    let (source, bound, checked) = check_typescript_script(
        460,
        "class Service {\n\
           ping() {}\n\
         }\n\
         function demo(holder: { service: Service }, tuple: [string, number?, ...boolean[]]) {\n\
           let alias: Service | null = null;\n\
           let first: string | undefined;\n\
           let second: number | undefined;\n\
           let rest: boolean[] | null = null;\n\
           ({ service: alias } = holder);\n\
           [first, second = 1, ...rest] = tuple;\n\
           alias;\n\
           alias.ping;\n\
           first;\n\
           second;\n\
           rest;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let service_symbol = bound.resolve_symbol(root, "Service").unwrap();
    let alias = bound.resolve_symbol(function_scope, "alias").unwrap();
    let first = bound.resolve_symbol(function_scope, "first").unwrap();
    let second = bound.resolve_symbol(function_scope, "second").unwrap();
    let rest = bound.resolve_symbol(function_scope, "rest").unwrap();

    let alias_types = checked
        .references_for_symbol(alias)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let first_types = checked
        .references_for_symbol(first)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let second_types = checked
        .references_for_symbol(second)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let rest_types = checked
        .references_for_symbol(rest)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert_eq!(alias_types.last().map(String::as_str), Some("object"));
    assert_eq!(first_types.last().map(String::as_str), Some("string"));
    assert_eq!(second_types.last().map(String::as_str), Some("number"));
    assert_eq!(rest_types.last().map(String::as_str), Some("object"));
    assert!(checked.call_target_evidence.iter().any(|fact| {
        source.text_for_span(fact.span).unwrap().trim() == "alias.ping"
            && matches!(
                &fact.kind,
                CheckedCallTargetEvidenceKind::ReceiverMethod {
                    receiver_type,
                    member_name,
                    proof_kind: ReceiverMethodProofKind::ClassMethod,
                    ..
                } if *receiver_type == service_symbol && member_name == "ping"
            )
    }));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_tracks_update_and_compound_assignment_effects() {
    let (_, bound, checked) = check_typescript_script(
        463,
        "function demo(flag: boolean) {\n\
           let total: number | undefined = 1;\n\
           let label: string | number = flag ? \"start\" : 0;\n\
           let invalid: string = \"name\";\n\
           total += 2;\n\
           total++;\n\
           label += \"!\";\n\
           ++label;\n\
           invalid--;\n\
           total;\n\
           label;\n\
           invalid;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let total = bound.resolve_symbol(function_scope, "total").unwrap();
    let label = bound.resolve_symbol(function_scope, "label").unwrap();
    let invalid = bound.resolve_symbol(function_scope, "invalid").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(total)
            .last()
            .map(|reference| reference.ty.to_string()),
        Some("number".to_string())
    );
    assert_eq!(
        checked
            .references_for_symbol(label)
            .last()
            .map(|reference| reference.ty.to_string()),
        Some("number".to_string())
    );
    assert_eq!(
        checked
            .references_for_symbol(invalid)
            .last()
            .map(|reference| reference.ty.to_string()),
        Some("string".to_string())
    );
    assert!(checked.diagnostics.iter().any(|diagnostic| {
        diagnostic
            .message
            .contains("updated value type `number` is not assignable to declared type `string`")
    }));
}

#[test]
fn checker_tracks_exact_local_call_targets_through_mutable_assignments() {
    let (source, bound, checked) = check_typescript_script(
        461,
        "function read(value: string): string {\n\
           return value;\n\
         }\n\
         function demo(fn: (value: string) => string) {\n\
           let alias: (value: string) => string;\n\
           alias = read;\n\
           alias(\"ok\");\n\
           alias = fn;\n\
           alias(\"later\");\n\
         }\n",
    );

    let read_symbol = bound.resolve_symbol(bound.root_scope, "read").unwrap();
    let exact_alias_facts = checked.call_target_evidence.iter().any(|fact| {
        source.text_for_span(fact.span).unwrap().trim() == "alias"
            && matches!(
                fact.kind,
                CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol }
                    if symbol == read_symbol
            )
    });

    assert!(exact_alias_facts, "{:#?}", checked.call_target_evidence);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_routes_labeled_breaks_and_continues_through_control_flow() {
    let (_, bound, checked) = check_typescript_script(
        464,
        "function demo(value: string | number | null) {\n\
           outer: {\n\
             if (value === null) {\n\
               break outer;\n\
             }\n\
             value = \"ready\";\n\
           }\n\
           value;\n\
         }\n\
         function loopDemo() {\n\
           let value: string | null = null;\n\
           outer: for (; value === null; value = \"done\") {\n\
             while (true) {\n\
               continue outer;\n\
             }\n\
           }\n\
           value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scopes = child_scopes_of_kind(&bound, root, ScopeKind::Function);
    let demo_scope = function_scopes[0];
    let loop_scope = function_scopes[1];
    let demo_value = bound.resolve_symbol(demo_scope, "value").unwrap();
    let loop_value = bound.resolve_symbol(loop_scope, "value").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(demo_value)
            .last()
            .map(|reference| reference.ty.to_string()),
        Some("string | null".to_string())
    );
    assert_eq!(
        checked
            .references_for_symbol(loop_value)
            .last()
            .map(|reference| reference.ty.to_string()),
        Some("string".to_string())
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_exact_assignment_facts_across_joined_branches() {
    let (source, bound, checked) = check_typescript_script(
        462,
        "function read(value: string): string {\n\
           return value;\n\
         }\n\
         class Service {\n\
           ping() {}\n\
         }\n\
         function demo(flag: boolean, service: Service) {\n\
           let callAlias: (value: string) => string;\n\
           let receiver: { ping(): void };\n\
           if (flag) {\n\
             callAlias = read;\n\
             receiver = service;\n\
           } else {\n\
             callAlias = read;\n\
             receiver = service;\n\
           }\n\
           callAlias(\"ok\");\n\
           receiver.ping;\n\
         }\n",
    );

    let read_symbol = bound.resolve_symbol(bound.root_scope, "read").unwrap();
    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();

    assert!(checked.call_target_evidence.iter().any(|fact| {
        source.text_for_span(fact.span).unwrap().trim() == "callAlias"
            && matches!(
                &fact.kind,
                CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol }
                    if *symbol == read_symbol
            )
    }));
    assert!(checked.call_target_evidence.iter().any(|fact| {
        source.text_for_span(fact.span).unwrap().trim() == "receiver.ping"
            && matches!(
                &fact.kind,
                CheckedCallTargetEvidenceKind::ReceiverMethod {
                    receiver_type,
                    member_name,
                    proof_kind: ReceiverMethodProofKind::ClassMethod,
                    ..
                } if *receiver_type == service_symbol && member_name == "ping"
            )
    }));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_propagates_try_catch_finally_environments() {
    let (_, bound, checked) = check_typescript_script(
        47,
        "function demo(value: string | null) {\n\
         try {\n\
           value;\n\
         } catch (error: number | undefined) {\n\
           error;\n\
         } finally {\n\
           value = \"settled\";\n\
         }\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let catch_scope = bound
        .scopes
        .iter()
        .enumerate()
        .find_map(|(index, scope)| (scope.kind == ScopeKind::Catch).then_some(ScopeId::new(index)))
        .unwrap();
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let error = bound.resolve_symbol(catch_scope, "error").unwrap();
    let value_types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let error_types = checked
        .references_for_symbol(error)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        value_types,
        vec!["string | null", "string | null", "string"]
    );
    assert_eq!(error_types, vec!["number | undefined"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_on_strict_literal_equality_paths() {
    let (_, bound, checked) = check_typescript_script(
        48,
        "function demo(value: string | number | boolean) {\n\
         if (value === \"ready\") {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
         if (value !== 1) {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | number | boolean",
            "string",
            "string | number | boolean",
            "string | number | boolean",
            "string | number | boolean",
            "number",
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_correlates_equality_across_compared_flow_targets() {
    let (_, bound, checked) = check_typescript_script(
        168,
        "function demo(left: string | number, right: string | boolean, holder: { value: string | number } | null, tag: string | boolean | null) {\n\
         if (left === right) {\n\
           left;\n\
           right;\n\
         } else {\n\
           left;\n\
           right;\n\
         }\n\
         if (holder && holder.value === tag) {\n\
           holder.value;\n\
           tag;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let left = bound.resolve_symbol(function_scope, "left").unwrap();
    let right = bound.resolve_symbol(function_scope, "right").unwrap();
    let tag = bound.resolve_symbol(function_scope, "tag").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(left)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string | number", "string", "string | number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(right)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string | boolean", "string", "string | boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(tag)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string | boolean | null", "string"]
    );
    assert_eq!(
        member_reference_types(&checked, "holder.value"),
        vec!["string | number", "string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_switch_case_bodies_and_flags_unreachable_cases() {
    let (_, bound, checked) = check_typescript_script(
        49,
        "function demo(value: string | number | boolean | null) {\n\
         switch (value) {\n\
           case \"ready\":\n\
             value;\n\
             break;\n\
             value;\n\
           case 1:\n\
             value;\n\
             break;\n\
           case null:\n\
             value;\n\
             break;\n\
           case true:\n\
             value;\n\
             break;\n\
           case undefined:\n\
             value;\n\
             break;\n\
           default:\n\
             value;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | number | boolean | null",
            "string",
            "number",
            "null",
            "boolean",
            "string | number | boolean",
        ]
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("switch case is unreachable")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_keeps_fallthrough_cases_reachable_and_preserves_default_narrowing() {
    let (_, bound, checked) = check_typescript_script(
        59,
        "function demo(value: string | null) {\n\
         switch (value) {\n\
           case null:\n\
             value = \"fallback\";\n\
           default:\n\
             value;\n\
           case undefined:\n\
             value;\n\
             break;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "null", "string", "string"]);
    assert!(
        checked
            .diagnostics
            .iter()
            .all(|diagnostic| !diagnostic.message.contains("switch case is unreachable")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_narrows_tagged_union_member_accesses_from_discriminator_equality() {
    let (_, _, checked) = check_typescript_script(
        173,
        "type Circle = { kind: \"circle\"; radius: number };\n\
         type Square = { kind: \"square\"; side: number };\n\
         type Shape = Circle | Square;\n\
         function demo(shape: Shape) {\n\
           if (shape.kind === \"circle\") {\n\
             shape.radius;\n\
           } else {\n\
             shape.side;\n\
           }\n\
           if (shape.kind !== \"square\") {\n\
             shape.radius;\n\
           } else {\n\
             shape.side;\n\
           }\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "shape.radius"),
        vec!["number", "number"]
    );
    assert_eq!(
        member_reference_types(&checked, "shape.side"),
        vec!["number", "number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_nested_tagged_union_member_accesses_from_discriminator_paths() {
    let (_, _, checked) = check_typescript_script(
        174,
        "interface Start {\n\
           meta: { kind: \"start\" };\n\
           payload: { value: number };\n\
         }\n\
         interface Stop {\n\
           meta: { kind: \"stop\" };\n\
           reason: string;\n\
         }\n\
         function demo(event: Start | Stop) {\n\
           if (event.meta.kind === \"start\") {\n\
             event.payload.value;\n\
           } else {\n\
             event.reason;\n\
           }\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "event.payload.value"),
        vec!["number"]
    );
    assert_eq!(
        member_reference_types(&checked, "event.reason"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_switch_cases_from_tagged_union_discriminators() {
    let (_, _, checked) = check_typescript_script(
        175,
        "type Load = { type: \"load\"; url: string };\n\
         type Save = { type: \"save\"; path: string };\n\
         type Request = Load | Save;\n\
         function demo(request: Request) {\n\
           switch (request.type) {\n\
             case \"load\":\n\
               request.url;\n\
               break;\n\
             case \"save\":\n\
               request.path;\n\
               break;\n\
           }\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "request.url"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "request.path"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_carries_nullish_residual_flow_into_default_and_late_cases() {
    let (_, bound, checked) = check_typescript_script(
        60,
        "function demo(value: string | null | undefined) {\n\
         switch (value) {\n\
           case null:\n\
             break;\n\
           default:\n\
             value;\n\
             break;\n\
           case undefined:\n\
             value;\n\
             break;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | null | undefined",
            "string | undefined",
            "undefined"
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_incompatible_initializers_without_poisoning_flow_types() {
    let (_, bound, checked) = check_typescript_script(
        48,
        "function demo(flag: boolean) {\n\
         let value: string = flag ? \"ready\" : 1;\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string"]);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(
                "initializer type `string | number` is not assignable to declared type `string`"
            )),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_reports_incompatible_assignments_without_losing_declared_narrowing() {
    let (_, bound, checked) = check_typescript_script(
        49,
        "function demo(value: string | null) {\n\
         value = 1;\n\
         if (value !== null) {\n\
           value;\n\
         }\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "string | null", "string"]);
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(
                "assigned value type `number` is not assignable to declared type `string | null`"
            )),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_reports_declared_return_type_mismatches() {
    let (_, _, checked) = check_typescript_script(
        50,
        "function blockBody(value: string | null): string {\n\
         if (value === null) {\n\
           return 1;\n\
         }\n\
         return value;\n\
        }\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("return type `number` is not assignable to declared return type `string`")),
        "{:#?}",
        checked.diagnostics
    );
    let return_mismatch_count = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic
                .message
                .contains("return type `number` is not assignable to declared return type `string`")
        })
        .count();
    assert_eq!(return_mismatch_count, 1, "{:#?}", checked.diagnostics);
}

#[test]
fn checker_prunes_never_returning_assignment_branches_from_following_flow() {
    let (_, bound, checked) = check_typescript_script(
        150,
        "function fail(): never {\n\
         throw 1;\n\
         }\n\
         function demo(value: string | number) {\n\
         if (typeof value === \"string\") {\n\
         value = fail();\n\
         }\n\
         value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[1];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | number", "string", "number"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_allows_never_terminating_function_tails_for_declared_returns() {
    let (_, _, checked) = check_typescript_script(
        151,
        "function fail(): never {\n\
         throw 1;\n\
         }\n\
         function demo(flag: boolean): string {\n\
         if (flag) {\n\
         return \"ok\";\n\
         }\n\
         fail();\n\
         }\n",
    );

    assert!(
        checked.diagnostics.iter().all(|diagnostic| !diagnostic
            .message
            .contains("function may complete without returning")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_reports_missing_reachable_returns_for_typed_functions() {
    let (_, _, checked) = check_typescript_script(
        152,
        "function demo(flag: boolean): string {\n\
         if (flag) {\n\
         return \"ok\";\n\
         }\n\
         }\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("function may complete without returning a value assignable to declared return type `string`")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_records_specialization_evidence_for_narrowed_values_and_literal_shapes() {
    let (source, _, checked) = check_typescript_script(
        51,
        "function demo(value: { label: string } | null) {\n\
         if (value) {\n\
           callee(value, value!, [1], { ready: true }, () => 1, 9);\n\
         }\n\
        }\n",
    );

    let evidence = checked
        .specialization_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().to_string(),
                fact.evidence,
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&("value".to_string(), SpecializationEvidence::HeapObject)));
    assert!(evidence.contains(&("value!".to_string(), SpecializationEvidence::HeapObject)));
    assert!(evidence.contains(&(
        "[1]".to_string(),
        SpecializationEvidence::ObjectFamily(AllocationFamily::Array)
    )));
    assert!(evidence.contains(&(
        "{ ready: true }".to_string(),
        SpecializationEvidence::ObjectFamily(AllocationFamily::Object)
    )));
    assert!(evidence.contains(&(
        "() => 1".to_string(),
        SpecializationEvidence::ObjectFamily(AllocationFamily::Callable)
    )));
    assert!(evidence.contains(&("9".to_string(), SpecializationEvidence::I32Constant(9))));
}

#[test]
fn checker_records_fixed_shape_bounds_evidence_and_computed_index_types() {
    let (source, _, checked) = check_typescript_script(
        53,
        "function demo(tuple: [number, { value: string }], resty: [number, ...string[]]) {\n\
         tuple[0];\n\
         tuple[1].value;\n\
         resty[0];\n\
         resty[1];\n\
         tuple[\"0\"];\n\
        }\n",
    );

    assert_eq!(member_reference_types(&checked, "tuple[0]"), vec!["number"]);
    assert_eq!(member_reference_types(&checked, "tuple[1]"), vec!["object"]);
    assert_eq!(
        member_reference_types(&checked, "tuple[1].value"),
        vec!["string"]
    );
    assert_eq!(member_reference_types(&checked, "resty[0]"), vec!["number"]);
    assert_eq!(member_reference_types(&checked, "resty[1]"), vec!["object"]);
    assert_eq!(
        member_reference_types(&checked, "tuple[\"0\"]"),
        vec!["unknown"]
    );

    let bounds = checked
        .bounds_check_evidence
        .iter()
        .map(|fact| {
            (
                source
                    .text_for_span(fact.span)
                    .expect("bounds evidence span should resolve")
                    .trim()
                    .to_string(),
                fact.kind,
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(
        bounds,
        vec![
            (
                "tuple[0]".to_string(),
                CheckedBoundsCheckEvidenceKind::FixedLength {
                    index: 0,
                    length: 2,
                },
            ),
            (
                "tuple[1]".to_string(),
                CheckedBoundsCheckEvidenceKind::FixedLength {
                    index: 1,
                    length: 2,
                },
            ),
            (
                "resty[0]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::ArrayObjectLength,
                },
            ),
            (
                "resty[1]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::ArrayObjectLength,
                },
            ),
        ]
    );
}

#[test]
fn checker_records_runtime_length_bounds_evidence_for_arrays_and_typed_arrays() {
    let (source, _, checked) = check_typescript_script(
        54,
        "function demo(list: number[], items: { value: string }[], bytes: Uint8Array, i: number) {\n\
         list[i];\n\
         items[i].value;\n\
         bytes[i];\n\
         list[0];\n\
         bytes[0];\n\
         list[\"0\"];\n\
        }\n",
    );

    assert_eq!(member_reference_types(&checked, "list[i]"), vec!["number"]);
    assert_eq!(member_reference_types(&checked, "items[i]"), vec!["object"]);
    assert_eq!(
        member_reference_types(&checked, "items[i].value"),
        vec!["string"]
    );
    assert_eq!(member_reference_types(&checked, "bytes[i]"), vec!["number"]);
    assert_eq!(
        member_reference_types(&checked, "list[\"0\"]"),
        vec!["unknown"]
    );

    let bounds = checked
        .bounds_check_evidence
        .iter()
        .map(|fact| {
            (
                source
                    .text_for_span(fact.span)
                    .expect("bounds evidence span should resolve")
                    .trim()
                    .to_string(),
                fact.kind,
            )
        })
        .collect::<Vec<_>>();

    assert_eq!(
        bounds,
        vec![
            (
                "list[i]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::ArrayObjectLength,
                },
            ),
            (
                "items[i]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::ArrayObjectLength,
                },
            ),
            (
                "bytes[i]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::TypedArrayElementLength,
                },
            ),
            (
                "list[0]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::ArrayObjectLength,
                },
            ),
            (
                "bytes[0]".to_string(),
                CheckedBoundsCheckEvidenceKind::RuntimeLength {
                    metadata: IndexedLengthMetadataKind::TypedArrayElementLength,
                },
            ),
        ]
    );
}

#[test]
fn checker_records_exact_local_call_target_evidence_for_identifier_wrappers() {
    let (source, bound, checked) = check_typescript_script(
        52,
        "function callee() {}\n\
         class Service {}\n\
         callee;\n\
         (callee);\n\
         callee!;\n\
         callee as unknown;\n\
         Service;\n",
    );

    let callee_symbol = bound.resolve_symbol(bound.root_scope, "callee").unwrap();
    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "callee".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(evidence.contains(&(
        "(callee)".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(evidence.contains(&(
        "callee!".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(evidence.contains(&(
        "callee as unknown".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(evidence.contains(&(
        "Service".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: service_symbol
        }
    )));
}

#[test]
fn checker_records_call_target_and_receiver_proofs_through_alias_bindings() {
    let (source, bound, checked) = check_typescript_script(
        53,
        "function callee() {}\n\
         class Service {\n\
           ping() {}\n\
         }\n\
         const alias = callee;\n\
         const ServiceAlias = Service;\n\
         const service = new ServiceAlias();\n\
         const serviceAlias = service;\n\
         alias;\n\
         ServiceAlias;\n\
         serviceAlias.ping;\n",
    );

    let callee_symbol = bound.resolve_symbol(bound.root_scope, "callee").unwrap();
    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "alias".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(evidence.contains(&(
        "ServiceAlias".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: service_symbol
        }
    )));
    assert!(evidence.contains(&(
        "serviceAlias.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
}

#[test]
fn checker_records_receiver_slot_evidence_through_destructured_parameter_bindings() {
    let (source, bound, checked) = check_typescript_script(
        53,
        "class Service {\n\
           ping() {}\n\
           value: number;\n\
         }\n\
         function invoke({ service }: { service: Service }) {\n\
           service.ping;\n\
           service.value;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "service.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "service.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: service_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
}

#[test]
fn checker_records_receiver_slot_evidence_through_destructured_local_bindings() {
    let (source, bound, checked) = check_typescript_script(
        53,
        "class Service {\n\
           ping() {}\n\
           value: number;\n\
         }\n\
         function invoke(holder: { service: Service }) {\n\
           const { service: alias } = holder;\n\
           alias.ping;\n\
           alias.value;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "alias.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "alias.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: service_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
}

#[test]
fn checker_records_slot_evidence_for_destructured_parameter_properties_from_exact_receivers() {
    let (source, bound, checked) = check_typescript_script(
        191,
        "class Box {\n\
           value: number;\n\
           ping(): number { return this.value; }\n\
         }\n\
         function read({ value, ping }: Box) {\n\
           value;\n\
           ping;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(slot_evidence.contains(&(
        "value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: box_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
}

#[test]
fn checker_requires_descriptor_guards_for_destructured_local_bindings_after_descriptor_boundaries()
{
    let (source, bound, checked) = check_typescript_script(
        192,
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box, descriptor: any) {\n\
           Reflect.defineProperty(box, \"value\", descriptor);\n\
           const { value } = box;\n\
           value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(slot_evidence.contains(&(
        "value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
}

#[test]
fn checker_records_slot_evidence_for_destructuring_assignment_properties_from_exact_receivers() {
    let (source, bound, checked) = check_typescript_script(
        193,
        "class Box {\n\
           value: number;\n\
           ping(): number { return this.value; }\n\
         }\n\
         function read(box: Box) {\n\
           let current = 0;\n\
           let currentPing = box.ping;\n\
           ({ value: current, ping: currentPing } = box);\n\
           current;\n\
           currentPing;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(slot_evidence.contains(&(
        "value: current".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "ping: currentPing".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: box_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
}

#[test]
fn checker_requires_descriptor_guards_for_destructuring_assignment_after_descriptor_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        194,
        "class Box {\n\
           value: number;\n\
         }\n\
         function read(box: Box, descriptor: any) {\n\
           let current = 0;\n\
           Reflect.defineProperty(box, \"value\", descriptor);\n\
           ({ value: current } = box);\n\
           current;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(slot_evidence.contains(&(
        "value: current".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
}

#[test]
fn checker_records_receiver_method_proofs_for_class_and_interface_members() {
    let (source, bound, checked) = check_typescript_script(
        54,
        "class Service {\n\
           ping() {}\n\
           static ping() {}\n\
          }\n\
         interface Worker {\n\
           ping(): void;\n\
           callable?: (value: number) => string;\n\
           value: number;\n\
         }\n\
         const service = new Service();\n\
         let worker: Worker;\n\
         service.ping;\n\
         worker.ping;\n\
         worker.callable;\n\
         worker.value;\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let worker_symbol = bound.resolve_symbol(bound.root_scope, "Worker").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "service.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "worker.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: worker_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::InterfaceMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "worker.callable".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: worker_symbol,
            member_name: "callable".to_string(),
            proof_kind: ReceiverMethodProofKind::InterfaceFunctionProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(
        !evidence.iter().any(|(text, _)| text == "worker.value"),
        "{evidence:#?}"
    );
}

#[test]
fn checker_records_member_slot_proofs_for_class_and_interface_data_properties() {
    let (source, bound, checked) = check_typescript_script(
        62,
        "class Box {\n\
           value: number;\n\
           get blocked(): number { return 1; }\n\
         }\n\
         interface Worker {\n\
           value: number;\n\
           callable?: () => void;\n\
         }\n\
         const box = new Box();\n\
         let worker: Worker;\n\
         box.value;\n\
         worker.value;\n\
         box.blocked;\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let worker_symbol = bound.resolve_symbol(bound.root_scope, "Worker").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "worker.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: worker_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::InterfaceDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(
        !evidence.iter().any(|(text, _)| text == "box.blocked"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_exact_local_call_target_evidence_through_any_aliases() {
    let (source, _, checked) = check_typescript_script(
        55,
        "function callee(value: number) {}\n\
         const alias: any = callee;\n\
         alias;\n\
         alias(\"oops\");\n",
    );

    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "alias"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_receiver_method_proofs_through_any_erased_receivers() {
    let (source, _, checked) = check_typescript_script(
        56,
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         const service: any = new Service();\n\
         service.ping;\n\
         service.ping(\"oops\");\n",
    );

    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "service.ping"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_property_slot_proofs_through_any_erased_receivers() {
    let (source, _, checked) = check_typescript_script(
        63,
        "class Box {\n\
           value: number;\n\
         }\n\
         const box: any = new Box();\n\
         box.value;\n",
    );

    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "box.value"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_exact_local_call_target_evidence_in_direct_eval_scopes() {
    let (source, _, checked) = check_typescript_script(
        57,
        "function callee(value: number) {}\n\
         function demo() {\n\
           eval(\"callee = undefined\");\n\
           callee;\n\
         }\n",
    );

    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "callee"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_receiver_method_proofs_in_direct_eval_scopes() {
    let (source, _, checked) = check_typescript_script(
        58,
        "class Service {\n\
           ping(value: number): number { return value; }\n\
         }\n\
         function demo(service: Service) {\n\
           eval(\"service = undefined\");\n\
           service.ping;\n\
         }\n",
    );

    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "service.ping"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_property_slot_proofs_in_direct_eval_scopes() {
    let (source, _, checked) = check_typescript_script(
        64,
        "class Box {\n\
           value: number;\n\
         }\n\
         function demo(box: Box) {\n\
           eval(\"box = undefined\");\n\
           box.value;\n\
         }\n",
    );

    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| source.text_for_span(fact.span).unwrap().trim().to_string())
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|text| text == "box.value"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_keeps_exact_local_call_target_evidence_when_eval_is_shadowed() {
    let (source, bound, checked) = check_typescript_script(
        59,
        "function callee() {}\n\
         function demo() {\n\
           const eval = (source: string) => source;\n\
           eval(\"callee = undefined\");\n\
           callee;\n\
         }\n",
    );

    let callee_symbol = bound.resolve_symbol(bound.root_scope, "callee").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "callee".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: callee_symbol
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_limits_direct_eval_boundaries_to_the_current_function_scope() {
    let (source, bound, checked) = check_typescript_script(
        60,
        "function blocked() {}\n\
         function safe() {}\n\
         function outer() {\n\
           function inner() {\n\
             eval(\"blocked = undefined\");\n\
             blocked;\n\
           }\n\
           (safe);\n\
         }\n",
    );

    let safe_symbol = bound.resolve_symbol(bound.root_scope, "safe").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "(safe)".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: safe_symbol
        }
    )));
    assert!(
        !evidence.iter().any(|(text, _)| text == "blocked"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_receiver_method_proofs_for_accessors_properties_or_computed_members() {
    let (source, bound, checked) = check_typescript_script(
        61,
        "class Service {\n\
           get ping(): number { return 1; }\n\
           set ping(value: number) {}\n\
           value: number;\n\
           method() {}\n\
         }\n\
         const service = new Service();\n\
         service.ping;\n\
         service.value;\n\
         service[\"method\"];\n\
         service.method;\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|(text, _)| text == "service.ping"),
        "{evidence:#?}"
    );
    assert!(
        !evidence.iter().any(|(text, _)| text == "service.value"),
        "{evidence:#?}"
    );
    assert!(
        !evidence
            .iter()
            .any(|(text, _)| text == "service[\"method\"]"),
        "{evidence:#?}"
    );
    assert!(evidence.contains(&(
        "service.method".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "method".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_records_property_slot_proofs_only_for_plain_data_members() {
    let (source, bound, checked) = check_typescript_script(
        65,
        "class Box {\n\
           get value(): number { return 1; }\n\
           data: number;\n\
           method() {}\n\
         }\n\
         const box = new Box();\n\
         box.value;\n\
         box[\"data\"];\n\
         box.data;\n\
         box.method;\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(
        !evidence.iter().any(|(text, _)| text == "box.value"),
        "{evidence:#?}"
    );
    assert!(
        !evidence.iter().any(|(text, _)| text == "box[\"data\"]"),
        "{evidence:#?}"
    );
    assert!(evidence.contains(&(
        "box.data".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "data".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.method".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: box_symbol,
            member_name: "method".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_requires_prototype_guards_for_same_receiver_prototype_mutation_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        166,
        "class Service {\n\
           ping(): void {}\n\
         }\n\
         function safe(safeService: Service) {\n\
           safeService.ping;\n\
         }\n\
         function demo(mutatedService: Service) {\n\
           Object.setPrototypeOf(mutatedService, {});\n\
           mutatedService.ping;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(call_evidence.contains(&(
        "mutatedService.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::prototype_version(),
        }
    )));
    assert!(slot_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "mutatedService.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::prototype_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_requires_descriptor_guards_for_same_receiver_descriptor_mutation_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        167,
        "class Box {\n\
           value: number;\n\
         }\n\
         function safe(safeBox: Box) {\n\
           safeBox.value;\n\
         }\n\
         function demo(box: Box) {\n\
           Object.defineProperty(box, \"value\", { get() { return 1; } });\n\
           box.value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "safeBox.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_receiver_evidence_for_other_members_after_descriptor_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        172,
        "class Service {\n\
           value: number;\n\
           ping(): void {}\n\
         }\n\
         function demo(service: Service, descriptor: any) {\n\
           Object.defineProperty(service, \"value\", descriptor);\n\
           service.ping;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "service.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "service.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_requires_descriptor_guards_for_same_member_descriptor_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        173,
        "class Service {\n\
           ping(): void {}\n\
          }\n\
          function demo(service: Service, replacement: any) {\n\
           Object.defineProperty(service, \"ping\", replacement);\n\
           service.ping;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "service.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(slot_evidence.contains(&(
        "service.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_property_slot_evidence_before_descriptor_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        170,
        "class Box {\n\
           value: number;\n\
         }\n\
         function demo(box: Box, key: any, descriptor: any) {\n\
           box.value;\n\
           Reflect.defineProperty(box, key, descriptor);\n\
           box.value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_property_slot_evidence_for_unmutated_receivers_after_descriptor_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        174,
        "class Box {\n\
           value: number;\n\
         }\n\
         function demo(safeBox: Box, mutatedBox: Box, descriptor: any) {\n\
           Reflect.defineProperty(mutatedBox, \"value\", descriptor);\n\
           safeBox.value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "safeBox.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(
        !evidence.iter().any(|(text, _)| text == "mutatedBox.value"),
        "{evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_requires_descriptor_guards_for_same_receiver_delete_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        168,
        "class Box {\n\
           value: number;\n\
         }\n\
         function safe(safeBox: Box) {\n\
           safeBox.value;\n\
         }\n\
         function demo(box: Box) {\n\
           delete box.value;\n\
           box.value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "safeBox.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_requires_descriptor_guards_for_reflect_delete_property_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        176,
        "class Box {\n\
           value: number;\n\
         }\n\
         function safe(safeBox: Box) {\n\
           safeBox.value;\n\
         }\n\
         function demo(box: Box) {\n\
           Reflect.deleteProperty(box, \"value\");\n\
           box.value;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "safeBox.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_property_slot_evidence_for_other_members_after_delete_boundaries() {
    let (source, bound, checked) = check_typescript_script(
        175,
        "class Box {\n\
           value: number;\n\
           other: number;\n\
         }\n\
         function demo(box: Box) {\n\
           delete box.other;\n\
           box.value;\n\
           box.other;\n\
         }\n",
    );

    let box_symbol = bound.resolve_symbol(bound.root_scope, "Box").unwrap();
    let evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "box.value".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "value".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(evidence.contains(&(
        "box.other".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverProperty {
            receiver_type: box_symbol,
            member_name: "other".to_string(),
            proof_kind: ReceiverPropertyProofKind::ClassDataProperty,
            guard_requirement: ReceiverSlotGuardRequirement::descriptor_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_receiver_evidence_on_unmutated_branches() {
    let (source, bound, checked) = check_typescript_script(
        171,
        "class Service {\n\
           ping(): void {}\n\
         }\n\
         function demo(flag: boolean, safeService: Service, mutatedService: Service, proto: any) {\n\
           if (flag) {\n\
             safeService.ping;\n\
           } else {\n\
             Reflect.setPrototypeOf(mutatedService, proto);\n\
             mutatedService.ping;\n\
           }\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(call_evidence.contains(&(
        "mutatedService.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::prototype_version(),
        }
    )));
    assert!(slot_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(slot_evidence.contains(&(
        "mutatedService.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::prototype_version(),
        }
    )));
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_does_not_record_exact_local_or_receiver_evidence_for_proxy_tainted_symbols() {
    let (source, bound, checked) = check_typescript_script(
        169,
        "function safe() {}\n\
         class Service {\n\
           ping(): void {}\n\
         }\n\
         const safeAlias = safe;\n\
         const proxyAlias = new Proxy(safe, {}) as typeof safe;\n\
         const safeService = new Service();\n\
         const proxyService = new Proxy(new Service(), {}) as Service;\n\
         safeAlias;\n\
         proxyAlias;\n\
         safeService.ping;\n\
         proxyService.ping;\n",
    );

    let safe_symbol = bound.resolve_symbol(bound.root_scope, "safe").unwrap();
    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let call_evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();
    let slot_evidence = checked
        .member_slot_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(call_evidence.contains(&(
        "safeAlias".to_string(),
        CheckedCallTargetEvidenceKind::ExactLocalSymbol {
            symbol: safe_symbol,
        }
    )));
    assert!(
        !call_evidence.iter().any(|(text, _)| text == "proxyAlias"),
        "{call_evidence:#?}"
    );
    assert!(call_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(
        !call_evidence
            .iter()
            .any(|(text, _)| text == "proxyService.ping"),
        "{call_evidence:#?}"
    );
    assert!(slot_evidence.contains(&(
        "safeService.ping".to_string(),
        CheckedMemberSlotEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        }
    )));
    assert!(
        !slot_evidence
            .iter()
            .any(|(text, _)| text == "proxyService.ping"),
        "{slot_evidence:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_records_receiver_method_proofs_after_non_null_receiver_narrowing() {
    let (source, bound, checked) = check_typescript_script(
        57,
        "class Service {\n\
           ping(): void {}\n\
         }\n\
         let service: Service | null = new Service();\n\
         if (service) {\n\
           service.ping;\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    let evidence = checked
        .call_target_evidence
        .iter()
        .map(|fact| {
            (
                source.text_for_span(fact.span).unwrap().trim().to_string(),
                fact.kind.clone(),
            )
        })
        .collect::<Vec<_>>();

    assert!(evidence.contains(&(
        "service.ping".to_string(),
        CheckedCallTargetEvidenceKind::ReceiverMethod {
            receiver_type: service_symbol,
            member_name: "ping".to_string(),
            proof_kind: ReceiverMethodProofKind::ClassMethod,
            guard_requirement: ReceiverSlotGuardRequirement::NONE,
        },
    )));
}

#[test]
fn checker_narrows_while_loop_exits_from_loop_carried_assignments() {
    let (_, bound, checked) = check_typescript_script(
        58,
        "function demo(value: string | null) {\n\
         while (value !== null) {\n\
           value = null;\n\
         }\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "string", "null"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_applies_for_loop_updates_after_continue_when_computing_exit_types() {
    let (_, bound, checked) = check_typescript_script(
        59,
        "function demo(value: string | null) {\n\
         for (; value !== null; value = null) {\n\
           continue;\n\
         }\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "string", "null"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_do_while_exits_from_post_body_conditions() {
    let (_, bound, checked) = check_typescript_script(
        55,
        "function demo(value: string | null) {\n\
         do {\n\
           value = null;\n\
         } while (value !== null);\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "null", "null"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_keeps_switch_breaks_local_when_analyzing_enclosing_loops() {
    let (_, bound, checked) = check_typescript_script(
        56,
        "function demo(value: string | null, flag: boolean) {\n\
         while (value !== null) {\n\
           switch (flag) {\n\
             case true:\n\
               break;\n\
             default:\n\
               break;\n\
           }\n\
           value = null;\n\
         }\n\
         value;\n\
        }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null", "string", "null"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_with_exact_local_type_predicate_calls() {
    let (_, bound, checked) = check_typescript_script(
        57,
        "function isString(value: unknown): value is string {\n\
         return typeof value === \"string\";\n\
         }\n\
         function demo(value: string | number | null) {\n\
         if (isString(value)) {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[1];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec!["string | number | null", "string", "number | null"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_applies_assertion_function_type_predicates_to_following_flow() {
    let (_, bound, checked) = check_typescript_script(
        58,
        "function assertString(value: string | number | null): asserts value is string {\n\
         if (typeof value !== \"string\") {\n\
           throw 1;\n\
         }\n\
         }\n\
         function demo(value: string | number | null) {\n\
         assertString(value);\n\
         value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[1];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | number | null", "string"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_applies_truthy_assertion_functions_to_following_flow() {
    let (_, bound, checked) = check_typescript_script(
        59,
        "function assertPresent(value: string | null | undefined): asserts value {\n\
         if (value == null) {\n\
           throw 1;\n\
         }\n\
         }\n\
         function demo(value: string | null | undefined) {\n\
         assertPresent(value);\n\
         value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[1];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(types, vec!["string | null | undefined", "string"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_with_receiver_predicate_and_assertion_members() {
    let (_, bound, checked) = check_typescript_script(
        170,
        "class Guard {\n\
         isString(value: unknown): value is string {\n\
           return typeof value === \"string\";\n\
         }\n\
         assertString(value: string | number | null): asserts value is string {\n\
           if (typeof value !== \"string\") {\n\
             throw 1;\n\
           }\n\
         }\n\
         }\n\
         function demo(guard: Guard, value: string | number | null) {\n\
           if (guard.isString(value)) {\n\
             value;\n\
           } else {\n\
             value;\n\
           }\n\
           guard.assertString(value);\n\
           value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | number | null",
            "string",
            "number | null",
            "string | number | null",
            "string",
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_with_receiver_callable_property_predicates() {
    let (_, bound, checked) = check_typescript_script(
        171,
        "interface Guard {\n\
         isString: (value: unknown) => value is string;\n\
         assertPresent: (value: string | null | undefined) => asserts value;\n\
         }\n\
         function demo(guard: Guard, value: string | null | undefined) {\n\
           if (guard.isString(value)) {\n\
             value;\n\
           } else {\n\
             value;\n\
           }\n\
           guard.assertPresent(value);\n\
           value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        types,
        vec![
            "string | null | undefined",
            "string",
            "null | undefined",
            "string | null | undefined",
            "string",
        ]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_named_type_references_and_intersections() {
    let (_, bound, checked) = check_typescript_script(
        60,
        "interface Worker {\n\
         ping(): void;\n\
         }\n\
         class Service {}\n\
         enum Status {\n\
         Ready,\n\
         Done,\n\
         }\n\
         type MaybeWorker = Worker | null;\n\
         type ConcreteService = Service & { ready: boolean };\n\
         function demo(worker: MaybeWorker, service: ConcreteService | undefined, status: Status | null) {\n\
         worker;\n\
         service;\n\
         if (service) {\n\
           service;\n\
         }\n\
         status;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let worker = bound.resolve_symbol(function_scope, "worker").unwrap();
    let service = bound.resolve_symbol(function_scope, "service").unwrap();
    let status = bound.resolve_symbol(function_scope, "status").unwrap();

    let worker_types = checked
        .references_for_symbol(worker)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let service_types = checked
        .references_for_symbol(service)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let status_types = checked
        .references_for_symbol(status)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert_eq!(worker_types, vec!["object | null"]);
    assert_eq!(
        service_types,
        vec!["object | undefined", "object | undefined", "object"]
    );
    assert_eq!(status_types, vec!["number | null"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_narrows_with_instanceof_and_in_conditions() {
    let (_, bound, checked) = check_typescript_script(
        61,
        "class Service {}\n\
         function demo(value: Service | string | null, container: { ready: boolean } | string | null) {\n\
         if (value instanceof Service) {\n\
           value;\n\
         } else {\n\
           value;\n\
         }\n\
         if (\"ready\" in container) {\n\
           container;\n\
         } else {\n\
           container;\n\
         }\n\
         container;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let container = bound.resolve_symbol(function_scope, "container").unwrap();

    let value_types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let container_types = checked
        .references_for_symbol(container)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert_eq!(
        value_types,
        vec!["string | object | null", "object", "string | object | null"]
    );
    assert_eq!(
        container_types,
        vec!["string | object | null", "object", "object", "object"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_local_and_aliased_call_result_types_for_flow_and_diagnostics() {
    let (_, bound, checked) = check_typescript_script(
        62,
        "function read(flag: boolean): string | null {\n\
         return flag ? \"ready\" : null;\n\
         }\n\
         const readAlias = read;\n\
         const bad: number = readAlias(true);\n\
         function demo(flag: boolean) {\n\
         const value = readAlias(flag);\n\
         value;\n\
         if (value !== null) {\n\
         value;\n\
         }\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[1];
    let value = bound.resolve_symbol(function_scope, "value").unwrap();
    let value_types = checked
        .references_for_symbol(value)
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert_eq!(
        value_types,
        vec!["string | null", "string | null", "string"]
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(
                "initializer type `string | null` is not assignable to declared type `number`"
            )),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_infers_callable_parameter_receiver_and_constructor_result_types() {
    let (_, bound, checked) = check_typescript_script(
        63,
        "class Service {\n\
         ping(): string {\n\
         return \"ok\";\n\
         }\n\
         }\n\
         interface Worker {\n\
         ping(): number;\n\
         callable?: (value: string) => boolean;\n\
         }\n\
         const ServiceAlias = Service;\n\
         function demo(service: Service, worker: Worker, fn: (value: string) => boolean) {\n\
         const serviceResult = service.ping();\n\
         const workerResult = worker.ping();\n\
         const callableResult = worker.callable!(\"ready\");\n\
         const fnResult = fn(\"ready\");\n\
         const constructed = new ServiceAlias();\n\
         serviceResult;\n\
         workerResult;\n\
         callableResult;\n\
         fnResult;\n\
         constructed;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let service_result = bound
        .resolve_symbol(function_scope, "serviceResult")
        .unwrap();
    let worker_result = bound
        .resolve_symbol(function_scope, "workerResult")
        .unwrap();
    let callable_result = bound
        .resolve_symbol(function_scope, "callableResult")
        .unwrap();
    let fn_result = bound.resolve_symbol(function_scope, "fnResult").unwrap();
    let constructed = bound.resolve_symbol(function_scope, "constructed").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(service_result)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(worker_result)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(callable_result)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(fn_result)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(constructed)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["object"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_function_and_constructor_overloads() {
    let (_, bound, checked) = check_typescript_script(
        164,
        "declare function read(value: string): string;\n\
         declare function read(value: number): number;\n\
         function read(value: string | number): string | number {\n\
           return value;\n\
         }\n\
         class Box {\n\
           constructor(value: string);\n\
           constructor(value: number);\n\
           constructor(value: string | number) {}\n\
         }\n\
         const text = read(\"ready\");\n\
         const count = read(1);\n\
         const textBox = new Box(\"ready\");\n\
         const countBox = new Box(1);\n\
         text;\n\
         count;\n\
         textBox;\n\
         countBox;\n",
    );

    let root = bound.root_scope;
    let text = bound.resolve_symbol(root, "text").unwrap();
    let count = bound.resolve_symbol(root, "count").unwrap();
    let text_box = bound.resolve_symbol(root, "textBox").unwrap();
    let count_box = bound.resolve_symbol(root, "countBox").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(text_box)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["object"]
    );
    assert_eq!(
        checked
            .references_for_symbol(count_box)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["object"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_no_overload_match_diagnostics() {
    let (_, _, checked) = check_typescript_script(
        165,
        "declare function read(value: string): string;\n\
         declare function read(value: number): number;\n\
         function read(value: string | number): string | number {\n\
           return value;\n\
         }\n\
         class Box {\n\
           constructor(value: string);\n\
           constructor(value: number);\n\
           constructor(value: string | number) {}\n\
         }\n\
         read(true);\n\
         new Box(true);\n",
    );

    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("no overload matches this call")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("no overload matches this constructor")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_resolves_receiver_member_overloads_across_merged_interfaces() {
    let (_, bound, checked) = check_typescript_script(
        166,
        "interface Worker {\n\
           act(value: string): string;\n\
         }\n\
         interface Worker {\n\
           act(value: number): number;\n\
         }\n\
         class Service {\n\
           ping(value: string): string;\n\
           ping(value: number): number;\n\
           ping(value: string | number): string | number {\n\
             return value;\n\
           }\n\
         }\n\
         function demo(service: Service, worker: Worker) {\n\
           const serviceText = service.ping(\"ready\");\n\
           const serviceCount = service.ping(1);\n\
           const workerText = worker.act(\"ready\");\n\
           const workerCount = worker.act(1);\n\
           serviceText;\n\
           serviceCount;\n\
           workerText;\n\
           workerCount;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let service_text = bound.resolve_symbol(function_scope, "serviceText").unwrap();
    let service_count = bound
        .resolve_symbol(function_scope, "serviceCount")
        .unwrap();
    let worker_text = bound.resolve_symbol(function_scope, "workerText").unwrap();
    let worker_count = bound.resolve_symbol(function_scope, "workerCount").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(service_text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(service_count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(worker_text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(worker_count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_prefers_more_specific_function_and_member_overloads() {
    let (_, _, checked) = check_typescript_script(
        180,
        "declare function choose<T>(value: T): number;\n\
         declare function choose(value: string): string;\n\
         declare function choose(value: string | number): boolean;\n\
         interface Service {\n\
           choose<T>(value: T): number;\n\
           choose(value: string): string;\n\
           choose(value: string | number): boolean;\n\
         }\n\
         function demo(service: Service) {\n\
           const text = choose(\"ready\");\n\
           const count = choose(1);\n\
           const memberText = service.choose(\"ready\");\n\
           const memberCount = service.choose(1);\n\
           text;\n\
           count;\n\
           memberText;\n\
           memberCount;\n\
         }\n",
    );

    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "text")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "count")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "memberText")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "memberCount")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_best_overload_candidate_diagnostics() {
    let (_, _, checked) = check_typescript_script(
        181,
        "declare function choose(value: string): string;\n\
         declare function choose(value: number, count: number): number;\n\
         class Box {\n\
           constructor(value: string);\n\
           constructor(value: number, count: number);\n\
           constructor(value: string | number, count?: number) {}\n\
         }\n\
         choose(true);\n\
         choose(1);\n\
         new Box(true);\n\
         new Box(1);\n",
    );

    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("no overload matches this call")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("argument 1 type `boolean` is not assignable to parameter type `string`")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("call expects at least 2 argument(s) but got 1")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("no overload matches this constructor")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("constructor expects at least 2 argument(s) but got 1")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_reports_generic_overload_best_candidate_diagnostics() {
    let (_, _, checked) = check_typescript_script(
        412,
        "declare function choose<T extends string>(value: T): T;\n\
         declare function choose(value: number, count: number): number;\n\
         interface Service {\n\
           pick<T extends string>(value: T): T;\n\
           pick(value: number, count: number): number;\n\
         }\n\
         declare const service: Service;\n\
         choose<boolean>(true);\n\
         choose<number>(1);\n\
         service.pick<boolean>(true);\n\
         service.pick<number>(1);\n",
    );

    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("no overload matches this call")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(
                "type argument 1 type `boolean` is not assignable to type parameter constraint `string`"
            )),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains(
                "type argument 1 type `number` is not assignable to type parameter constraint `string`"
            )),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_reports_call_argument_and_arity_diagnostics() {
    let (_, _, checked) = check_typescript_script(
        64,
        "class Service {\n\
         ping(value: string): number {\n\
         return 1;\n\
         }\n\
         }\n\
         interface Worker {\n\
         callable?: (value: string) => boolean;\n\
         }\n\
         function read(value: string, count?: number): string {\n\
         return value;\n\
         }\n\
         const readAlias = read;\n\
         function demo(service: Service, worker: Worker) {\n\
         readAlias();\n\
         readAlias(1);\n\
         readAlias(\"ok\", 1, 2);\n\
         service.ping(1);\n\
         worker.callable!(1);\n\
         }\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("call expects at least 1 argument(s) but got 0")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("call expects at most 2 argument(s) but got 3")),
        "{:#?}",
        checked.diagnostics
    );
    let first_argument_mismatches = checked
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic
                .message
                .contains("argument 1 type `number` is not assignable to parameter type `string`")
        })
        .count();
    assert_eq!(first_argument_mismatches, 3, "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_constructor_argument_and_arity_diagnostics_through_aliases() {
    let (_, _, checked) = check_typescript_script(
        65,
        "class Service {\n\
         constructor(name: string, retries = 1) {}\n\
         }\n\
         const ServiceAlias = Service;\n\
         new ServiceAlias();\n\
         new ServiceAlias(1);\n\
         new ServiceAlias(\"ready\", 1, 2);\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("constructor expects at least 1 argument(s) but got 0")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("constructor expects at most 2 argument(s) but got 3")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("argument 1 type `number` is not assignable to parameter type `string`")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_accepts_default_and_rest_parameter_arity() {
    let (_, _, checked) = check_typescript_script(
        66,
        "function log(prefix = \"ok\", ...values: number[]) {}\n\
         log();\n\
         log(\"ready\", 1, 2, 3);\n\
         class Service {\n\
         constructor(name = \"ready\") {}\n\
         }\n\
         new Service();\n",
    );

    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_predicate_and_assertion_call_expression_result_types() {
    let (_, bound, checked) = check_typescript_script(
        67,
        "function isString(value: unknown): value is string {\n\
          return typeof value === \"string\";\n\
          }\n\
          function assertPresent(value: string | null): asserts value {\n\
         if (value === null) {\n\
         throw 1;\n\
         }\n\
         }\n\
         function demo(value: string | number | null) {\n\
         const matches = isString(value);\n\
         const asserted = assertPresent(value as string | null);\n\
         matches;\n\
         asserted;\n\
         value;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[2];
    let matches = bound.resolve_symbol(function_scope, "matches").unwrap();
    let asserted = bound.resolve_symbol(function_scope, "asserted").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(matches)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(asserted)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["undefined"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_receiver_predicate_and_assertion_call_expression_result_types() {
    let (_, bound, checked) = check_typescript_script(
        172,
        "interface Guard {\n\
           isString(value: unknown): value is string;\n\
           assertPresent(value: string | null): asserts value;\n\
         }\n\
         function demo(guard: Guard, value: string | number | null) {\n\
           const matches = guard.isString(value);\n\
           const asserted = guard.assertPresent(value as string | null);\n\
           matches;\n\
           asserted;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let matches = bound.resolve_symbol(function_scope, "matches").unwrap();
    let asserted = bound.resolve_symbol(function_scope, "asserted").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(matches)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(asserted)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["undefined"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_binary_expression_result_types_for_locals_and_diagnostics() {
    let (_, bound, checked) = check_typescript_script(
        169,
        "function demo(left: string | number, right: string | boolean, count: number, label: string) {\n\
          const equal = left === right;\n\
          const less = count < 3;\n\
          const sum = count + 1;\n\
          const joined = label + count;\n\
          const bit = count & 1;\n\
          const badCompare: number = left === right;\n\
          const badMath: string = count - 1;\n\
          equal;\n\
          less;\n\
          sum;\n\
          joined;\n\
          bit;\n\
         }\n",
    );

    let root = bound.root_scope;
    let function_scope = child_scopes_of_kind(&bound, root, ScopeKind::Function)[0];
    let equal = bound.resolve_symbol(function_scope, "equal").unwrap();
    let less = bound.resolve_symbol(function_scope, "less").unwrap();
    let sum = bound.resolve_symbol(function_scope, "sum").unwrap();
    let joined = bound.resolve_symbol(function_scope, "joined").unwrap();
    let bit = bound.resolve_symbol(function_scope, "bit").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(equal)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(less)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["boolean"]
    );
    assert_eq!(
        checked
            .references_for_symbol(sum)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(joined)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(bit)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("initializer type `boolean` is not assignable to declared type `number`")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("initializer type `number` is not assignable to declared type `string`")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_infers_member_expression_types_and_path_narrowing() {
    let (_, _, checked) = check_typescript_script(
        68,
        "function demo(payload: { status: string | null; nested: { count: number | null } | null }) {\n\
         payload.status;\n\
         if (payload.status != null) {\n\
           payload.status;\n\
         } else {\n\
           payload.status;\n\
         }\n\
         if (payload.nested && payload.nested.count != null) {\n\
           payload.nested;\n\
           payload.nested.count;\n\
         }\n\
        }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.status"),
        vec!["string | null", "string | null", "string", "null",]
    );
    assert_eq!(
        member_reference_types(&checked, "payload.nested"),
        vec!["object | null", "object", "object", "object"]
    );
    assert_eq!(
        member_reference_types(&checked, "payload.nested.count"),
        vec!["number | null", "number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_invalidates_member_path_facts_after_property_and_base_assignments() {
    let (_, _, checked) = check_typescript_script(
        69,
        "function demo(boxed: { nested: { count: number | null } | null }) {\n\
         if (boxed.nested && boxed.nested.count != null) {\n\
           boxed.nested.count;\n\
           boxed.nested = { count: null };\n\
           boxed.nested.count;\n\
           boxed = { nested: { count: null } };\n\
           boxed.nested.count;\n\
         }\n\
        }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "boxed.nested.count"),
        vec!["number | null", "number", "number | null", "number | null",]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_generic_function_and_method_return_types_from_arguments() {
    let (_, bound, checked) = check_typescript_script(
        167,
        "function identity<T>(value: T): T {\n\
         return value;\n\
         }\n\
         class Service {\n\
         wrap<T>(value: T): T {\n\
         return value;\n\
         }\n\
         }\n\
         const text = identity(\"ready\");\n\
         const count = identity(1);\n\
         const mixed = identity(true ? \"ready\" : 1);\n\
         const service = new Service();\n\
         const wrappedText = service.wrap(\"ready\");\n\
         const wrappedCount = service.wrap(1);\n\
         text;\n\
         count;\n\
         mixed;\n\
         wrappedText;\n\
         wrappedCount;\n",
    );

    let root = bound.root_scope;
    let text = bound.resolve_symbol(root, "text").unwrap();
    let count = bound.resolve_symbol(root, "count").unwrap();
    let mixed = bound.resolve_symbol(root, "mixed").unwrap();
    let wrapped_text = bound.resolve_symbol(root, "wrappedText").unwrap();
    let wrapped_count = bound.resolve_symbol(root, "wrappedCount").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(mixed)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string | number"]
    );
    assert_eq!(
        checked
            .references_for_symbol(wrapped_text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(wrapped_count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_generic_constraint_violations() {
    let (_, _, checked) = check_typescript_script(
        168,
        "function choose<T extends string | number>(value: T): T {\n\
         return value;\n\
         }\n\
         choose(true);\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains(
                "argument 1 type `boolean` is not assignable to type parameter constraint `string | number`"
            )),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_tracks_generic_class_property_shapes_through_constructor_aliases() {
    let (_, _, checked) = check_typescript_script(
        169,
        "class Box<T> {\n\
           value: T;\n\
           constructor(value: T) {\n\
             this.value = value;\n\
           }\n\
         }\n\
         const BoxAlias = Box;\n\
         const textBox = new BoxAlias(\"ready\");\n\
         const mixedBox = new BoxAlias(true ? \"ready\" : 1);\n\
         const { value: text } = textBox;\n\
         const { value: mixed } = mixedBox;\n\
         text;\n\
         mixed;\n\
         textBox.value;\n\
         mixedBox.value;\n",
    );

    let text = checked
        .references
        .iter()
        .find(|reference| reference.name == "text")
        .expect("text binding should be referenced");
    let mixed = checked
        .references
        .iter()
        .find(|reference| reference.name == "mixed")
        .expect("mixed binding should be referenced");

    assert_eq!(text.ty.to_string(), "string");
    assert_eq!(mixed.ty.to_string(), "string | number");
    assert_eq!(
        member_reference_types(&checked, "textBox.value"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "mixedBox.value"),
        vec!["string | number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_generic_class_property_shapes_from_constructor_arguments() {
    let (_, bound, checked) = check_typescript_script(
        170,
        "class Box<T> {\n\
           value: T;\n\
           constructor(value: T) {\n\
             this.value = value;\n\
           }\n\
         }\n\
         const textBox = new Box(\"ready\");\n\
         const countBox = new Box(1);\n\
         const { value: text } = textBox;\n\
         const { value: count } = countBox;\n\
         text;\n\
         count;\n\
         textBox.value;\n\
         countBox.value;\n",
    );

    let root = bound.root_scope;
    let text = bound.resolve_symbol(root, "text").unwrap();
    let count = bound.resolve_symbol(root, "count").unwrap();

    assert_eq!(
        checked
            .references_for_symbol(text)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references_for_symbol(count)
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert_eq!(
        member_reference_types(&checked, "textBox.value"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "countBox.value"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_tracks_nested_generic_binding_shapes_across_class_interface_and_type_alias_declarations()
{
    let (_, _, checked) = check_typescript_script(
        171,
        "type Payload = {\n\
           label: string;\n\
         };\n\
         interface Cell<T> {\n\
           value: T;\n\
         }\n\
         type Wrapper<T> = {\n\
           item: T;\n\
         };\n\
         class Holder<T> {\n\
           value: T;\n\
           constructor(value: T) {\n\
             this.value = value;\n\
           }\n\
         }\n\
         function demo(cell: Cell<Payload>, wrapper: Wrapper<Payload>, holder: Holder<Payload>) {\n\
           cell.value.label;\n\
           wrapper.item.label;\n\
           holder.value.label;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "cell.value.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "wrapper.item.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "holder.value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_instantiates_generic_class_and_interface_member_signatures_from_receiver_types() {
    let (_, _, checked) = check_typescript_script(
        172,
        "class Box<T> {\n\
           value: T;\n\
           constructor(value: T) {\n\
             this.value = value;\n\
           }\n\
           fetch(): T {\n\
             return this.value;\n\
           }\n\
         }\n\
         interface Service<T> {\n\
           pick(): T;\n\
           make: () => T;\n\
         }\n\
         const textBox: Box<string> = new Box(\"ready\");\n\
         const fromClass = textBox.fetch();\n\
         function demo(service: Service<string>) {\n\
           const fromMethod = service.pick();\n\
           const fromProperty = service.make();\n\
           fromMethod;\n\
           fromProperty;\n\
         }\n\
         fromClass;\n",
    );

    let from_class = checked
        .references
        .iter()
        .filter(|reference| reference.name == "fromClass")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let from_method = checked
        .references
        .iter()
        .filter(|reference| reference.name == "fromMethod")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let from_property = checked
        .references
        .iter()
        .filter(|reference| reference.name == "fromProperty")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert!(
        from_class.iter().all(|ty| ty == "string"),
        "{from_class:#?}"
    );
    assert!(
        from_method.iter().all(|ty| ty == "string"),
        "{from_method:#?}"
    );
    assert!(
        from_property.iter().all(|ty| ty == "string"),
        "{from_property:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_instantiates_generic_type_alias_member_signatures_and_receiver_shapes() {
    let (_, _, checked) = check_typescript_script(
        173,
        "type Payload = {\n\
           label: string;\n\
         };\n\
         type Wrapper<T> = {\n\
           value: T;\n\
           call(): T;\n\
           factory: () => T;\n\
         };\n\
         function demo(text: Wrapper<string>, nested: Wrapper<Payload>) {\n\
           const fromMethod = text.call();\n\
           const fromProperty = text.factory();\n\
           const { value } = nested;\n\
           value.label;\n\
           fromMethod;\n\
           fromProperty;\n\
         }\n",
    );

    let from_method = checked
        .references
        .iter()
        .filter(|reference| reference.name == "fromMethod")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let from_property = checked
        .references
        .iter()
        .filter(|reference| reference.name == "fromProperty")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert!(
        from_method.iter().all(|ty| ty == "string"),
        "{from_method:#?}"
    );
    assert!(
        from_property.iter().all(|ty| ty == "string"),
        "{from_property:#?}"
    );
    assert_eq!(
        member_reference_types(&checked, "value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_uses_explicit_type_arguments_for_generic_calls_new_and_member_calls() {
    let (_, _, checked) = check_typescript_script(
        174,
        "function makeDefault<T>(): T {\n\
           throw 1;\n\
         }\n\
         class Box<T> {\n\
           value: T;\n\
           wrap<U>(): U {\n\
             throw 1;\n\
           }\n\
         }\n\
         const text = makeDefault<string>();\n\
         const box = new Box<string>();\n\
         const wrapped = box.wrap<number>();\n\
         text;\n\
         box.value;\n\
         wrapped;\n",
    );

    let text_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "text")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    let wrapped_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "wrapped")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();

    assert!(
        text_types.iter().all(|ty| ty == "string"),
        "{text_types:#?}"
    );
    assert!(
        wrapped_types.iter().all(|ty| ty == "number"),
        "{wrapped_types:#?}"
    );
    assert_eq!(
        member_reference_types(&checked, "box.value"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_explicit_type_argument_arity_and_constraint_diagnostics() {
    let (_, _, checked) = check_typescript_script(
        175,
        "function makeDefault<T>(): T {\n\
           throw 1;\n\
         }\n\
         function choose<T extends string | number>(value: T): T {\n\
           return value;\n\
         }\n\
         class Box<T> {\n\
           value: T;\n\
         }\n\
         makeDefault<string, number>();\n\
         choose<boolean>(true);\n\
         new Box<string, number>();\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("call expects 1 type argument(s) but got 2")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic
                .message
                .contains("type argument 1 type `boolean` is not assignable to type parameter constraint `string | number`")),
        "{:#?}",
        checked.diagnostics
    );
    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("constructor expects 1 type argument(s) but got 2")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_preserves_generic_function_return_shapes_from_inferred_arguments() {
    let (_, _, checked) = check_typescript_script(
        176,
        "function identity<T>(value: T): T {\n\
           return value;\n\
         }\n\
         const payload = identity({ label: \"ready\" });\n\
         const inline = identity({ label: \"again\" }).label;\n\
         payload.label;\n\
         inline;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"],
        "{:#?}",
        checked.references
    );
    let inline_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "inline")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        inline_types.iter().all(|ty| ty == "string"),
        "{inline_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_generic_method_return_shapes_from_receiver_type_arguments() {
    let (_, _, checked) = check_typescript_script(
        177,
        "type Payload = {\n\
           label: string;\n\
         };\n\
         class Box<T> {\n\
           value: T;\n\
           fetch(): T {\n\
             return this.value;\n\
           }\n\
         }\n\
         function demo(box: Box<Payload>) {\n\
           const payload = box.fetch();\n\
           const inline = box.fetch().label;\n\
           payload.label;\n\
           inline;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"]
    );
    let inline_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "inline")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        inline_types.iter().all(|ty| ty == "string"),
        "{inline_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_infers_unannotated_arrow_return_types_into_call_sites() {
    let (_, _, checked) = check_typescript_script(
        178,
        "const scale = () => {\n\
           const seed = 3;\n\
           return seed + 0.5;\n\
         };\n\
         const value = scale();\n\
         value;\n",
    );

    let value_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "value")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(value_types.iter().all(|ty| ty == "number"), "{value_types:#?}");
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_defaults_untyped_parameters_and_dependent_returns_to_any() {
    let (_, _, checked) = check_typescript_script(
        179,
        "const identity = (value) => value;\n\
         const result = identity(1);\n\
         result;\n",
    );

    let result_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "result")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(result_types.iter().all(|ty| ty == "any"), "{result_types:#?}");
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_collapses_unannotated_mixed_function_returns_to_any() {
    let (_, _, checked) = check_typescript_script(
        180,
        "function pick(flag: boolean) {\n\
           if (flag) {\n\
             return 1;\n\
           }\n\
           return false;\n\
         }\n\
         const result = pick(true);\n\
         result;\n",
    );

    let result_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "result")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(result_types.iter().all(|ty| ty == "any"), "{result_types:#?}");
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_generic_returned_receiver_shapes_for_chained_member_calls() {
    let (_, _, checked) = check_typescript_script(
        181,
        "type Service<T> = {\n\
           pick(): T;\n\
         };\n\
         function createService<T>(value: T): Service<T> {\n\
           throw value;\n\
         }\n\
         const service = createService({ label: \"ready\" });\n\
         const payload = service.pick();\n\
         const inline = createService({ label: \"again\" }).pick().label;\n\
         payload.label;\n\
         inline;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"]
    );
    let inline_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "inline")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        inline_types.iter().all(|ty| ty == "string"),
        "{inline_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_inline_object_shapes_for_explicit_call_and_new_type_arguments() {
    let (_, _, checked) = check_typescript_script(
        179,
        "function make<T>(): T {\n\
           throw 1;\n\
         }\n\
         class Box<T> {\n\
           value: T;\n\
         }\n\
         const payload = make<{ label: string }>();\n\
         const box = new Box<{ label: string }>();\n\
         payload.label;\n\
         box.value.label;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_instantiates_type_reference_defaults_from_earlier_type_parameters() {
    let (_, _, checked) = check_typescript_script(
        185,
        "interface Cell<T, U = T> {\n\
           value: U;\n\
         }\n\
         type Wrapper<T, U = T> = {\n\
           item: U;\n\
         };\n\
         class Holder<T, U = T> {\n\
           value: U;\n\
         }\n\
         function demo(cell: Cell<{ label: string }>, wrapper: Wrapper<{ label: string }>, holder: Holder<{ label: string }>) {\n\
           cell.value.label;\n\
           wrapper.item.label;\n\
           holder.value.label;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "cell.value.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "wrapper.item.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "holder.value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_accepts_omitted_trailing_explicit_type_arguments_when_defaults_exist() {
    let (_, _, checked) = check_typescript_script(
        186,
        "function make<T, U = T>(): U {\n\
           throw 1;\n\
         }\n\
         class Holder<T, U = T> {\n\
           value: U;\n\
           wrap<V = U>(): V {\n\
             throw 1;\n\
           }\n\
         }\n\
         const payload = make<{ label: string }>();\n\
         const holder = new Holder<{ label: string }>();\n\
         const wrapped = holder.wrap();\n\
         payload.label;\n\
         holder.value.label;\n\
         wrapped.label;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "holder.value.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "wrapped.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_reports_constraint_violations_for_type_parameters_that_depend_on_earlier_arguments() {
    let (_, _, checked) = check_typescript_script(
        187,
        "function choose<T extends string | number, U extends T = T>(value: T, next: U): U {\n\
           return next;\n\
         }\n\
         choose<string, number>(\"ready\", 1);\n",
    );

    assert!(
        checked.diagnostics.iter().any(|diagnostic| diagnostic
            .message
            .contains("type argument 2 type `number` is not assignable to type parameter constraint `string`")),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn checker_propagates_generic_interface_heritage_across_multi_base_extends() {
    let (_, _, checked) = check_typescript_script(
        188,
        "interface Box<T> {\n\
           value: T;\n\
           pick(): T;\n\
         }\n\
         interface Named {\n\
           name: string;\n\
         }\n\
         interface NamedBox<U> extends Box<U>, Named {}\n\
         function demo(box: NamedBox<{ label: string }>) {\n\
           const picked = box.pick();\n\
           picked.label;\n\
           box.value.label;\n\
           box.name;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "picked.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value.label"),
        vec!["string"]
    );
    assert_eq!(member_reference_types(&checked, "box.name"), vec!["string"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_propagates_generic_class_heritage_across_renamed_type_parameters() {
    let (_, _, checked) = check_typescript_script(
        189,
        "class Box<T> {\n\
           value: T;\n\
           pick(): T {\n\
             return this.value;\n\
           }\n\
         }\n\
         class NamedBox<U> extends Box<U> {\n\
           name: string;\n\
         }\n\
         function demo(box: NamedBox<{ label: string }>) {\n\
           const picked = box.pick();\n\
           picked.label;\n\
           box.value.label;\n\
           box.name;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "picked.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value.label"),
        vec!["string"]
    );
    assert_eq!(member_reference_types(&checked, "box.name"), vec!["string"]);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_generic_indexed_access_types_through_object_and_tuple_shapes() {
    let (_, _, checked) = check_typescript_script(
        210,
        "type Payload = {\n\
           label: string;\n\
           count: number;\n\
         };\n\
         type ValueOf<T> = T[\"value\"];\n\
        type First<T> = [T, number][0];\n\
        interface Cell<T> {\n\
          value: T;\n\
        }\n\
        function demo(cell: Cell<Payload>, wrapped: ValueOf<Cell<Payload>>, first: First<Payload>) {\n\
          wrapped.label;\n\
          first.label;\n\
          cell.value.label;\n\
        }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "wrapped.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "first.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "cell.value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_keyof_indexed_access_alias_shapes_and_types() {
    let (_, _, checked) = check_typescript_script(
        211,
        "type Payload = {\n\
           label: string;\n\
           count: number;\n\
         };\n\
         type Boxed<T> = {\n\
           value: T;\n\
         };\n\
         type BoxedValue<T> = Boxed<T>[keyof Boxed<T>];\n\
         type Values = Payload[keyof Payload];\n\
         function demo(boxed: BoxedValue<Payload>, value: Values) {\n\
           boxed.label;\n\
           value;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "boxed.label"),
        vec!["string"]
    );
    let value_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "value")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        value_types.iter().all(|ty| ty == "string | number"),
        "{value_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_indexed_access_through_alias_keys_and_array_number_lookup() {
    let (_, _, checked) = check_typescript_script(
        212,
        "type Payload = {\n\
           label: string;\n\
           count: number;\n\
         };\n\
         type Keys = \"label\" | \"count\";\n\
         type Value = Payload[Keys];\n\
         type Element<T> = T[number];\n\
         function demo(value: Value, item: Element<Payload[]>) {\n\
           item.label;\n\
           value;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "item.label"),
        vec!["string"]
    );
    let value_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "value")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        value_types.iter().all(|ty| ty == "string | number"),
        "{value_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_generic_key_parameter_indexed_access_aliases() {
    let (_, _, checked) = check_typescript_script(
        213,
        "type Select<T, K extends keyof T> = T[K];\n\
         function demo(value: Select<{ label: string }, keyof { label: string }>) {\n\
           value;\n\
         }\n",
    );

    let value_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "value")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        value_types.iter().all(|ty| ty == "string"),
        "{value_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_generic_conditional_type_alias_branches() {
    let (_, _, checked) = check_typescript_script(
        214,
        "type SelectBox<T> = T extends string ? { label: T } : { value: T };\n\
         function demo(text: SelectBox<string>, count: SelectBox<number>) {\n\
           text.label;\n\
           count.value;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "text.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "count.value"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_distributes_generic_conditional_type_aliases_over_union_arguments() {
    let (_, _, checked) = check_typescript_script(
        220,
        "type OnlyStringBox<T> = T extends string ? { label: T } : never;\n\
         function demo(value: OnlyStringBox<string | number>) {\n\
           value.label;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_distributes_alias_backed_union_arguments_through_conditional_types() {
    let (_, _, checked) = check_typescript_script(
        221,
        "type Maybe<T> = T | undefined;\n\
         type OnlyStringBox<T> = T extends string ? { label: T } : never;\n\
         function demo(value: OnlyStringBox<Maybe<string>>) {\n\
           value.label;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "value.label"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_optionalizes_branch_only_properties_on_distributed_object_unions() {
    let (source, _, checked) = check_typescript_script(
        223,
        "type Select<T> = T extends string ? { text: T } : { raw: T };\n\
         function demo(value: Select<string | number>) {\n\
           const maybeText = value.text;\n\
           const maybeRaw = value.raw;\n\
           const wrongText: string = value.text;\n\
           const wrongRaw: number = value.raw;\n\
         }\n",
    );

    let text_types = reference_type_for_source_text(&source, &checked, "value.text");
    assert!(
        text_types.iter().all(|ty| ty == "string | undefined"),
        "{text_types:#?}"
    );
    let raw_types = reference_type_for_source_text(&source, &checked, "value.raw");
    assert!(
        raw_types.iter().all(|ty| ty == "number | undefined"),
        "{raw_types:#?}"
    );

    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![
            (
                "value.text".to_string(),
                "initializer type `string | undefined` is not assignable to declared type `string`"
                    .to_string()
            ),
            (
                "value.raw".to_string(),
                "initializer type `number | undefined` is not assignable to declared type `number`"
                    .to_string()
            ),
        ]
    );
}

#[test]
fn checker_optionalizes_nested_branch_only_properties_on_distributed_object_unions() {
    let (source, _, checked) = check_typescript_script(
        224,
        "type Select<T> = T extends string ? { nested: { text: T } } : { nested: { raw: T } };\n\
         function demo(value: Select<string | number>) {\n\
           const maybeText = value.nested.text;\n\
           const maybeRaw = value.nested.raw;\n\
           const wrongText: string = value.nested.text;\n\
           const wrongRaw: number = value.nested.raw;\n\
         }\n",
    );

    let nested_text_types = reference_type_for_source_text(&source, &checked, "value.nested.text");
    assert!(
        nested_text_types
            .iter()
            .all(|ty| ty == "string | undefined"),
        "{nested_text_types:#?}"
    );
    let nested_raw_types = reference_type_for_source_text(&source, &checked, "value.nested.raw");
    assert!(
        nested_raw_types.iter().all(|ty| ty == "number | undefined"),
        "{nested_raw_types:#?}"
    );

    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![
            (
                "value.nested.text".to_string(),
                "initializer type `string | undefined` is not assignable to declared type `string`"
                    .to_string()
            ),
            (
                "value.nested.raw".to_string(),
                "initializer type `number | undefined` is not assignable to declared type `number`"
                    .to_string()
            ),
        ]
    );
}

#[test]
fn checker_distributes_conditional_mapped_key_sources_over_union_arguments() {
    let (_, _, checked) = check_typescript_script(
        222,
        "type StringKey<T> = T extends string ? \"label\" : never;\n\
         type Selected<T> = { [K in StringKey<T>]: { text: K } };\n\
         function demo(value: Selected<string | number>) {\n\
           value.label.text;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "value.label.text"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_mapped_type_optional_properties_from_keyof_generic_shapes() {
    let (_, _, checked) = check_typescript_script(
        215,
        "type OptionalClone<T> = { [K in keyof T]?: T[K] };\n\
         function demo(value: OptionalClone<{ label: string; count: number }>) {\n\
           value.label;\n\
           value.count;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "value.label"),
        vec!["string | undefined"]
    );
    assert_eq!(
        member_reference_types(&checked, "value.count"),
        vec!["number | undefined"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_mapped_type_remaps_and_conditional_member_values() {
    let (_, _, checked) = check_typescript_script(
        216,
        "type Tagged<T> = { [K in keyof T as K]: T[K] extends string ? { text: T[K] } : { raw: T[K] } };\n\
         function demo(value: Tagged<{ label: string; count: number }>) {\n\
           value.label.text;\n\
           value.count.raw;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "value.label.text"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "value.count.raw"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_tracks_type_literal_string_and_number_index_signatures() {
    let (_, _, checked) = check_typescript_script(
        217,
        "function demo(byName: { [name: string]: { label: string } }, byIndex: { [index: number]: { count: number } }) {\n\
         byName[\"user\"].label;\n\
         byName[0].label;\n\
         byIndex[0].count;\n\
        }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "byName[\"user\"].label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "byName[0].label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "byIndex[0].count"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_generic_indexed_access_through_index_signatures() {
    let (_, _, checked) = check_typescript_script(
        218,
        "type Lookup<T> = T[string];\n\
         type NumericLookup<T> = T[number];\n\
         function demo(name: Lookup<{ [key: string]: { label: string } }>, count: NumericLookup<{ [index: number]: { value: number } }>) {\n\
           name.label;\n\
           count.value;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "name.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "count.value"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_index_signatures_and_required_modifiers_through_mapped_types() {
    let (_, _, checked) = check_typescript_script(
        219,
        "type CloneMap<T> = { [K in keyof T]: T[K] };\n\
         type OptionalMap<T> = { [K in keyof T]?: T[K] };\n\
         type RequiredMap<T> = { [K in keyof T]-?: T[K] };\n\
         function demo(\n\
           optionalNames: OptionalMap<{ [name: string]: string }>,\n\
           requiredValue: RequiredMap<{ label?: string }>,\n\
           numeric: CloneMap<{ [index: number]: { count: number } }>\n\
         ) {\n\
           optionalNames[\"x\"];\n\
           optionalNames[0];\n\
           requiredValue.label;\n\
           numeric[0].count;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "optionalNames[\"x\"]"),
        vec!["string | undefined"]
    );
    assert_eq!(
        member_reference_types(&checked, "optionalNames[0]"),
        vec!["string | undefined"]
    );
    assert_eq!(
        member_reference_types(&checked, "requiredValue.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "numeric[0].count"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_evaluates_indexed_access_through_mapped_type_aliases() {
    let (_, _, checked) = check_typescript_script(
        217,
        "type Clone<T> = { [K in keyof T as K]: T[K] };\n\
         type Values<T> = Clone<T>[keyof Clone<T>];\n\
         function demo(value: Values<{ label: string; count: number }>) {\n\
           value;\n\
         }\n",
    );

    let value_types = checked
        .references
        .iter()
        .filter(|reference| reference.name == "value")
        .map(|reference| reference.ty.to_string())
        .collect::<Vec<_>>();
    assert!(
        value_types.iter().all(|ty| ty == "string | number"),
        "{value_types:#?}"
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_types_namespace_members_and_direct_namespace_calls_and_constructors() {
    let (_, _, checked) = check_typescript_module(
        190,
        "type Payload = {\n\
           label: string;\n\
         };\n\
         namespace Registry {\n\
           export const version: string = \"ready\";\n\
           export function make(): Payload {\n\
             throw 1;\n\
           }\n\
           export class Box {\n\
             value: string;\n\
             constructor(value: string) {\n\
               this.value = value;\n\
             }\n\
           }\n\
           export namespace Nested {\n\
             export function pick(): number {\n\
               return 1;\n\
             }\n\
           }\n\
         }\n\
         const version = Registry.version;\n\
         const payload = Registry.make();\n\
         const inline = Registry.make().label;\n\
         const box = new Registry.Box(\"ready\");\n\
         const nested = Registry.Nested.pick();\n\
         version;\n\
         payload.label;\n\
         inline;\n\
         box.value;\n\
         nested;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "payload.label"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value"),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "version")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "inline")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "nested")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_propagates_namespace_callable_and_constructor_aliases() {
    let (_, _, checked) = check_typescript_module(
        191,
        "namespace Registry {\n\
           export function make(): string {\n\
             return \"ready\";\n\
           }\n\
           export class Box {\n\
             value: string;\n\
             constructor(value: string) {\n\
               this.value = value;\n\
             }\n\
           }\n\
         }\n\
         const makeAlias = Registry.make;\n\
         const BoxAlias = Registry.Box;\n\
         const value = makeAlias();\n\
         const box = new BoxAlias(\"ready\");\n\
         value;\n\
         box.value;\n",
    );

    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "value")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_consumes_prepared_multi_file_ambient_declarations() {
    let ambient = prepare_script_ambient_declarations(&[
        "declare interface Service {\n\
           run(input: string): number;\n\
         }\n\
         declare namespace Registry {\n\
           export const version: number;\n\
         }\n",
        "declare interface Service {\n\
           label: string;\n\
         }\n\
         declare namespace Registry {\n\
           export namespace Nested {\n\
             export function parse(input: string): number;\n\
           }\n\
         }\n",
    ]);
    let (source, bound, checked) = check_typescript_script_with_ambient(
        &ambient,
        400,
        "function demo(service: Service) {\n\
           service.run(\"ok\");\n\
           service.label;\n\
           Registry.version;\n\
           Registry.Nested.parse(\"value\");\n\
         }\n",
    );

    let service_symbol = bound.resolve_symbol(bound.root_scope, "Service").unwrap();
    assert_eq!(
        member_reference_types(&checked, "service.label"),
        vec!["string"]
    );
    assert_eq!(
        reference_type_for_source_text(&source, &checked, "Registry.version"),
        vec!["number"]
    );
    assert!(
        checked.call_target_evidence.iter().any(|fact| {
            source
                .text_for_span(fact.span)
                .is_some_and(|text| text.trim() == "service.run")
                && matches!(
                    &fact.kind,
                    CheckedCallTargetEvidenceKind::ReceiverMethod {
                        receiver_type,
                        member_name,
                        proof_kind: ReceiverMethodProofKind::InterfaceMethod,
                        guard_requirement,
                    } if *receiver_type == service_symbol
                        && member_name == "run"
                        && *guard_requirement == ReceiverSlotGuardRequirement::NONE
                )
        }),
        "{:#?}",
        checked.call_target_evidence
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_qualified_type_references_from_prepared_ambient_declarations() {
    let ambient = prepare_script_ambient_declarations(&["declare namespace Registry {\n\
           export interface Result {\n\
             value: number;\n\
           }\n\
         }\n"]);
    let (_, _, checked) = check_typescript_script_with_ambient(
        &ambient,
        401,
        "function demo(result: Registry.Result) {\n\
           result.value;\n\
         }\n",
    );

    assert_eq!(
        member_reference_types(&checked, "result.value"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_types_class_namespace_merge_value_members() {
    let (_, _, checked) = check_typescript_module(
        192,
        "class Service {\n\
           value: string;\n\
           constructor(value: string) {\n\
             this.value = value;\n\
           }\n\
         }\n\
         namespace Service {\n\
           export const version: string = \"1\";\n\
           export function make(): Service {\n\
             return new Service(\"ready\");\n\
           }\n\
         }\n\
         const version = Service.version;\n\
         const service = Service.make();\n\
         version;\n\
         service.value;\n",
    );

    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "version")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "service.value"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_import_equals_aliases_for_namespace_values_calls_and_types() {
    let (_, _, checked) = check_typescript_module(
        193,
        "namespace Registry {\n\
           export namespace Nested {\n\
             export interface Result {\n\
               value: number;\n\
             }\n\
             export function make(): Result {\n\
               throw 1;\n\
             }\n\
           }\n\
           export class Box {\n\
             value: string;\n\
             constructor(value: string) {\n\
               this.value = value;\n\
             }\n\
           }\n\
         }\n\
         import Nested = Registry.Nested;\n\
         import BoxCtor = Registry.Box;\n\
         const result = Nested.make();\n\
         const inline = Nested.make().value;\n\
         const box = new BoxCtor(\"ready\");\n\
         function demo(value: Nested.Result) {\n\
           value.value;\n\
         }\n\
         result.value;\n\
         inline;\n\
         box.value;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "result.value"),
        vec!["number"]
    );
    assert_eq!(
        member_reference_types(&checked, "value.value"),
        vec!["number"]
    );
    assert_eq!(
        member_reference_types(&checked, "box.value"),
        vec!["string"]
    );
    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "inline")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_exported_import_equals_aliases_from_namespace_value_surfaces() {
    let (_, _, checked) = check_typescript_module(
        194,
        "namespace Registry {\n\
           export namespace Nested {\n\
             export function parse(): number {\n\
               return 1;\n\
             }\n\
           }\n\
           export import Alias = Nested;\n\
         }\n\
         const value = Registry.Alias.parse();\n\
         value;\n",
    );

    assert_eq!(
        checked
            .references
            .iter()
            .filter(|reference| reference.name == "value")
            .map(|reference| reference.ty.to_string())
            .collect::<Vec<_>>(),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_resolves_require_import_equals_aliases_against_ambient_external_modules() {
    let ambient = prepare_script_ambient_declarations(&["declare module \"legacy\" {\n\
           export interface Result {\n\
             value: number;\n\
           }\n\
           export function make(): Result;\n\
           export class Box {\n\
             value: string;\n\
             constructor(value: string);\n\
           }\n\
         }\n"]);
    let (_, _, checked) = check_typescript_module_with_ambient(
        &ambient,
        402,
        "import Legacy = require(\"legacy\");\n\
         const result = Legacy.make();\n\
         function demo(value: Legacy.Result) {\n\
           value.value;\n\
         }\n\
         result.value;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "result.value"),
        vec!["number"]
    );
    assert_eq!(
        member_reference_types(&checked, "value.value"),
        vec!["number"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_class_instance_shapes_through_require_import_equals_aliases() {
    let ambient = prepare_script_ambient_declarations(&["declare module \"legacy\" {\n\
           export class Box {\n\
             value: string;\n\
             constructor(value: string);\n\
           }\n\
         }\n"]);
    let (_, _, checked) = check_typescript_module_with_ambient(
        &ambient,
        403,
        "import Legacy = require(\"legacy\");\n\
         import BoxCtor = Legacy.Box;\n\
         const aliased = new BoxCtor(\"ready\");\n\
         const direct = new Legacy.Box(\"steady\");\n\
         aliased.value;\n\
         direct.value;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "aliased.value"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "direct.value"),
        vec!["string"]
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn checker_preserves_generic_return_shapes_through_require_import_equals_aliases() {
    let ambient = prepare_script_ambient_declarations(&["declare module \"catalog\" {\n\
           export interface Result<T> {\n\
             value: T;\n\
             nested: { label: T };\n\
           }\n\
           export function wrap<T>(value: T): Result<T>;\n\
         }\n"]);
    let (source, _, checked) = check_typescript_module_with_ambient(
        &ambient,
        404,
        "import Catalog = require(\"catalog\");\n\
         const value = Catalog.wrap(\"ready\");\n\
         value.value;\n\
         value.nested.label;\n\
         const wrong: number = value.value;\n",
    );

    let value_types = member_reference_types(&checked, "value.value");
    assert!(value_types.iter().all(|ty| ty == "string"), "{value_types:#?}");
    let nested_label_types = member_reference_types(&checked, "value.nested.label");
    assert!(
        nested_label_types.iter().all(|ty| ty == "string"),
        "{nested_label_types:#?}"
    );
    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![(
            "value.value".to_string(),
            "initializer type `string` is not assignable to declared type `number`".to_string(),
        )]
    );
}

#[test]
fn checker_merges_reopened_external_module_generic_defaults_from_prepared_ambient_files() {
    let ambient = prepare_script_ambient_declarations(&[
        "declare module \"catalog\" {\n\
           export interface Result<T, U = T> {\n\
             left: T;\n\
             right: U;\n\
           }\n\
         }\n",
        "declare module \"catalog\" {\n\
           export type Right<T> = Result<T>[\"right\"];\n\
           export function wrap<T>(value: T): Result<T>;\n\
         }\n",
    ]);
    let (source, _, checked) = check_typescript_module_with_ambient(
        &ambient,
        406,
        "import Catalog = require(\"catalog\");\n\
         const value = Catalog.wrap(\"ready\");\n\
         value.left;\n\
         value.right;\n\
         const ok: Catalog.Right<string> = value.right;\n\
         const wrong: number = value.right;\n",
    );

    let left_types = member_reference_types(&checked, "value.left");
    assert!(left_types.iter().all(|ty| ty == "string"), "{left_types:#?}");
    let right_types = member_reference_types(&checked, "value.right");
    assert!(right_types.iter().all(|ty| ty == "string"), "{right_types:#?}");
    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![(
            "value.right".to_string(),
            "initializer type `string` is not assignable to declared type `number`".to_string(),
        )]
    );
}

#[test]
fn checker_merges_reopened_external_module_overloads_from_prepared_ambient_files() {
    let ambient = prepare_script_ambient_declarations(&[
        "declare module \"legacy\" {\n\
           export interface Parse {\n\
             (value: string): { text: string };\n\
           }\n\
         }\n",
        "declare module \"legacy\" {\n\
           export interface Parse {\n\
             <T extends number>(value: T): { raw: T };\n\
           }\n\
           export const parse: Parse;\n\
         }\n",
    ]);
    let (source, _, checked) = check_typescript_module_with_ambient(
        &ambient,
        407,
        "import Legacy = require(\"legacy\");\n\
         Legacy.parse(\"ready\").text;\n\
         Legacy.parse(1).raw;\n\
         Legacy.parse(true);\n\
         const wrong: number = Legacy.parse(\"ready\").text;\n",
    );

    assert_eq!(
        member_reference_types(&checked, "Legacy.parse(\"ready\").text"),
        vec!["string"]
    );
    assert_eq!(
        member_reference_types(&checked, "Legacy.parse(1).raw"),
        vec!["number"]
    );
    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![
            (
                "Legacy.parse(true)".to_string(),
                "no overload matches this call".to_string(),
            ),
            (
                "value".to_string(),
                "argument 1 type `boolean` is not assignable to parameter type `number`"
                    .to_string(),
            ),
            (
                "Legacy.parse(\"ready\").text".to_string(),
                "initializer type `string` is not assignable to declared type `number`"
                    .to_string(),
            ),
        ]
    );
}

#[test]
fn checker_preserves_generic_namespace_return_shapes_from_prepared_ambient_declarations() {
    let ambient = prepare_script_ambient_declarations(&["declare namespace Registry {\n\
           export interface Box<T> {\n\
             value: T;\n\
             nested: { current: T };\n\
           }\n\
           export function wrap<T>(value: T): Box<T>;\n\
         }\n"]);
    let (source, _, checked) = check_typescript_script_with_ambient(
        &ambient,
        405,
        "const value = Registry.wrap(\"ready\");\n\
         value.value;\n\
         value.nested.current;\n\
         const wrongValue: number = value.value;\n\
         const wrongNested: number = value.nested.current;\n",
    );

    let value_types = member_reference_types(&checked, "value.value");
    assert!(value_types.iter().all(|ty| ty == "string"), "{value_types:#?}");
    let nested_current_types = member_reference_types(&checked, "value.nested.current");
    assert!(
        nested_current_types.iter().all(|ty| ty == "string"),
        "{nested_current_types:#?}"
    );
    let diagnostics = checked
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                source
                    .text_for_span(diagnostic.span)
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                diagnostic.message.clone(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        diagnostics,
        vec![
            (
                "value.value".to_string(),
                "initializer type `string` is not assignable to declared type `number`"
                    .to_string()
            ),
            (
                "value.nested.current".to_string(),
                "initializer type `string` is not assignable to declared type `number`"
                    .to_string()
            ),
        ]
    );
}
