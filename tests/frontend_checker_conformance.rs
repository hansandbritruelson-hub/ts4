mod support;

use support::snapshot_harness::assert_snapshot;
use ts4::frontend::{
    BoundSource, CheckedCallTargetEvidenceKind, CheckedSource, FileId, JsxMode, ParseGoal,
    ParseOptions, ReceiverMethodProofKind, SourceText, bind_parsed_source, check_parsed_source,
    parse_source,
};

fn check_typescript_script(file_id: u32, text: &str) -> (SourceText, BoundSource, CheckedSource) {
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

fn checker_summary(source: &SourceText, bound: &BoundSource, checked: &CheckedSource) -> String {
    let mut out = String::new();
    out.push_str("references:\n");
    for reference in checked
        .references
        .iter()
        .filter(|reference| reference.symbol.is_some())
    {
        out.push_str(&format!("  {} => {}\n", reference.name, reference.ty));
    }
    if !checked.call_target_evidence.is_empty() {
        out.push_str("call-target-evidence:\n");
        for fact in &checked.call_target_evidence {
            let snippet = source
                .text_for_span(fact.span)
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            match &fact.kind {
                CheckedCallTargetEvidenceKind::ExactLocalSymbol { symbol } => {
                    out.push_str(&format!(
                        "  {} => exact-local {}\n",
                        snippet,
                        bound.symbol(*symbol).name
                    ));
                }
                CheckedCallTargetEvidenceKind::ReceiverMethod {
                    receiver_type,
                    member_name,
                    proof_kind,
                    guard_requirement,
                } => {
                    let proof = match proof_kind {
                        ReceiverMethodProofKind::ClassMethod => "class-method",
                        ReceiverMethodProofKind::InterfaceMethod => "interface-method",
                        ReceiverMethodProofKind::InterfaceFunctionProperty => {
                            "interface-callable-property"
                        }
                    };
                    let mut guard_suffix = String::new();
                    if guard_requirement.prototype_version {
                        guard_suffix.push_str(" prototype-guard");
                    }
                    if guard_requirement.descriptor_version {
                        guard_suffix.push_str(" descriptor-guard");
                    }
                    out.push_str(&format!(
                        "  {} => receiver {}.{} {}{}\n",
                        snippet,
                        bound.symbol(*receiver_type).name,
                        member_name,
                        proof,
                        guard_suffix
                    ));
                }
            }
        }
    }
    if !checked.specialization_evidence.is_empty() {
        out.push_str("specialization-evidence:\n");
        for fact in &checked.specialization_evidence {
            let snippet = source
                .text_for_span(fact.span)
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            out.push_str(&format!("  {} => {:?}\n", snippet, fact.evidence));
        }
    }
    if !checked.diagnostics.is_empty() {
        out.push_str("diagnostics:\n");
        for diagnostic in &checked.diagnostics {
            let snippet = source
                .text_for_span(diagnostic.span)
                .unwrap_or("")
                .trim()
                .replace('\n', " ");
            out.push_str(&format!("  {} => {}\n", snippet, diagnostic.message));
        }
    }
    out
}

fn assert_checker_snapshot(name: &str, file_id: u32, text: &str, expected: &str) {
    let (source, bound, checked) = check_typescript_script(file_id, text);
    assert_snapshot(name, &checker_summary(&source, &bound, &checked), expected);
}

#[test]
fn checker_conformance_branching_and_diagnostics() {
    assert_checker_snapshot(
        "checker_conformance_branching_and_diagnostics",
        800,
        "function demo(value: string | number | null) {\n\
  if (value === null) {\n\
    value = \"fallback\";\n\
  }\n\
  if (typeof value === \"string\") {\n\
    value;\n\
  } else {\n\
    value;\n\
  }\n\
  switch (value) {\n\
    case \"fallback\":\n\
      value;\n\
      break;\n\
    case null:\n\
      value;\n\
      break;\n\
  }\n\
}\n",
        include_str!("snapshots/frontend_checker_branching.txt"),
    );
}

#[test]
fn checker_conformance_call_target_and_specialization_evidence() {
    assert_checker_snapshot(
        "checker_conformance_call_target_and_specialization_evidence",
        801,
        "function callee() {}\n\
class Service { ping() {} }\n\
const alias = callee;\n\
const service = new Service();\n\
alias;\n\
service.ping;\n\
callee({ ready: true }, [1], () => 1, 9);\n",
        include_str!("snapshots/frontend_checker_evidence.txt"),
    );
}

#[test]
fn checker_conformance_call_and_constructor_diagnostics() {
    assert_checker_snapshot(
        "checker_conformance_call_and_constructor_diagnostics",
        804,
        "class Service {\n\
  constructor(name: string, retries = 1) {}\n\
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
const ServiceAlias = Service;\n\
function demo(service: Service, worker: Worker) {\n\
  readAlias();\n\
  readAlias(1);\n\
  readAlias(\"ok\", 1, 2);\n\
  service.ping(1);\n\
  worker.callable!(1);\n\
  new ServiceAlias();\n\
  new ServiceAlias(1);\n\
  new ServiceAlias(\"ready\", 1, 2);\n\
}\n",
        include_str!("snapshots/frontend_checker_call_diagnostics.txt"),
    );
}

#[test]
fn checker_conformance_iteration_bindings_and_loop_exits() {
    assert_checker_snapshot(
        "checker_conformance_iteration_bindings_and_loop_exits",
        802,
        "function demo(record: { ready: boolean } | null, key: number | string, text: string | null, ch: number | string) {\n\
  for (key in record) {\n\
    key;\n\
    record;\n\
  }\n\
  key;\n\
  record;\n\
  for (const typedKey: number in record) {\n\
    typedKey;\n\
  }\n\
  for (ch of text) {\n\
    ch;\n\
    text;\n\
  }\n\
  ch;\n\
  text;\n\
}\n",
        include_str!("snapshots/frontend_checker_loops.txt"),
    );
}

#[test]
fn checker_conformance_predicate_and_assertion_flow() {
    assert_checker_snapshot(
        "checker_conformance_predicate_and_assertion_flow",
        803,
        "function isString(value: unknown): value is string {\n\
  return typeof value === \"string\";\n\
}\n\
function assertPresent(value: string | null | undefined): asserts value {\n\
  if (value == null) {\n\
    throw 1;\n\
  }\n\
}\n\
function demo(value: string | number | null | undefined) {\n\
  if (isString(value)) {\n\
    value;\n\
  } else {\n\
    value;\n\
  }\n\
  assertPresent(value);\n\
  value;\n\
}\n",
        include_str!("snapshots/frontend_checker_predicates.txt"),
    );
}
