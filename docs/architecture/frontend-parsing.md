# Frontend Parsing Strategy

## Decision Summary

ts4 will use a **hand-written, goal-aware lexer** plus a **hand-written recursive-descent parser with explicit precedence parsing for expressions**. The parser will build a **lossless full-fidelity green tree** first, and later phases will project typed AST, binder symbols, and checker state from that tree instead of re-tokenizing source text.

The frozen first frontend boundary is:

1. **Source text and spans** are tracked in UTF-8 byte offsets with explicit file ids and line-start tables.
2. **Lexing is context-sensitive**: the scanner owns template/JSX mode stacks, regex-versus-division disambiguation, keyword recognition, shebang/comments/trivia retention, and the parse-goal-dependent rules for Script, Module, and FunctionConstructor inputs.
3. **Parsing is hand-written**: statements, declarations, types, and module items use recursive descent; expressions use a small precedence table instead of a generated LR/GLR machine.
4. **The syntax tree is lossless**: punctuation, trivia, comments, directive prologues, and recovery placeholders remain represented in the tree so formatting, source maps, incremental caches, and differential tests do not need a second parser.
5. **Dynamic code uses the same frontend**: direct `eval`, indirect `eval`, `new Function`, and generated modules all enter through the same token/span/tree boundary and differ only in parse goal, environment binding, and later lowering context.

This choice is now reflected in `src/frontend/` via the shared parse-goal/options contract, source/span utilities, the canonical token/keyword tables, and a hand-written lexer that already retains trivia, distinguishes regex-versus-division, tracks template and parser-driven JSX modes, surfaces escaped-keyword / unterminated-literal flags, and exposes both full-fidelity token streams and a parser-facing trivia-skipping cursor.

## Why Hand-Written Instead Of Generated

ts4's grammar surface is not a good fit for an early parser-generator-first approach:

1. JavaScript and TypeScript are full of context-sensitive ambiguities: regex literal versus division, `<T>() => {}` versus JSX, `async` arrow heads, contextual keywords, decorators, and TypeScript type-versus-expression lookahead.
2. ts4 needs parser behavior that composes cleanly with the runtime contracts already frozen elsewhere: dynamic-code parse goals, direct-`eval` environment materialization boundaries, and full-fidelity source identities for tooling.
3. The repository eventually needs incremental reparsing, syntax-preserving edits, and differential testing against `tsc`; a lossless green-tree model with explicit recovery is a better long-term fit than a generated parser whose internal states become the architecture.

That does **not** mean ad hoc parsing. The parser still needs a documented contract, strict token classification, stable lookahead checkpoints, deterministic recovery sets, and focused regression coverage.

## Relationship To Existing Architecture

This document builds on:

- `compiler-pipeline.md` for the HIR/MIR/LIR boundary and the requirement that the frontend preserve environment, exception, and effect structure before lowering
- `dynamic-code.md` for parse-goal selection and the direct-eval / indirect-eval / function-constructor / generated-module split
- `object-model.md` and `callable-layout.md` for the metadata and environment concepts that the binder/lowering phases eventually target

The frontend does not get to redefine those contracts. Its job is to produce the exact source-level structure needed to feed them.

## Source Text And Span Contract

The frontend source abstraction is frozen as:

- one `SourceText` per logical file or generated fragment
- one stable `FileId`
- UTF-8 byte offsets for token and node spans
- explicit line-start tables that recognize `\n`, `\r\n`, lone `\r`, `U+2028`, and `U+2029`

Why byte offsets first:

1. Rust source slices and emitted diagnostics naturally index UTF-8 bytes.
2. The JIT/debug/unwind pipeline already thinks in exact code/source locations rather than editor-specific character counts.
3. Full-fidelity syntax storage and incremental cache keys need deterministic, compact span boundaries before any display-layer grapheme conversion.

Display-oriented column mapping can happen later in diagnostics. The parser/lexer boundary should stay byte-exact.

## Parse Goals And Options

The shared parse-goal surface is:

- **Script**: ordinary file bodies and direct/indirect eval scripts
- **Module**: ESM source and generated modules
- **FunctionConstructor**: the `new Function(...)` source unit

The frozen option axes are:

- language mode: JavaScript versus TypeScript
- JSX enabled versus disabled
- decorator mode: disabled, Stage 3 ECMAScript decorators, or TypeScript legacy decorators
- future-syntax policy: stable-only, Stage 3, or explicit feature-gated experiments

Two important constraints are frozen immediately:

1. **Function-constructor parsing is JavaScript-only and JSX-off**. `new Function` follows JavaScript runtime semantics, not TypeScript source-file affordances.
2. **Module parse goals imply module-only syntax behavior** such as strict mode, top-level `await`, and `import.meta`.

That keeps the dynamic-code contract in `dynamic-code.md` aligned with the eventual source frontend instead of letting the JIT grow a second parser policy.

## Lexing Strategy

The lexer will be a single hand-written scanner with explicit mode/state, not a regex pile and not a generated DFA that hides context from the rest of the frontend.

Required scanner responsibilities:

1. Preserve full-fidelity trivia (`whitespace`, `line terminators`, `line comments`, `block comments`, `shebang`).
2. Distinguish identifiers, private identifiers, literals, punctuators, contextual keywords, strict-mode reserved words, and always-reserved keywords.
3. Track mode transitions for:
   - template literal chunks
   - JSX text/tags
   - regex literal contexts versus division operators
4. Surface token flags needed by parsing without re-scanning source:
   - escaped keyword spelling
   - preceding line terminator
   - unterminated literal/trivia state
5. Recognize the canonical punctuator and keyword tables frozen in `src/frontend/syntax.rs`.

The scanner should expose both a raw full-fidelity token stream and a parser-facing cursor that can cheaply skip trivia while preserving trivia ownership in the tree.

## Parsing Strategy

The parser will be:

- **recursive descent** for declarations, statements, module items, class elements, JSX children, and TypeScript-specific syntactic forms
- **precedence-driven** for expressions and type operators where operator binding is clearer than nested ad hoc descent
- **checkpoint-based** for ambiguous prefixes that require bounded speculative parsing (`<T>() => {}`, `async (...) =>`, type arguments versus JSX tags)

The parser must own explicit helper entrypoints for:

1. script bodies
2. module bodies
3. function-constructor parameter lists and bodies
4. individual expression/type parsing for binder/checker and dynamic-code entry helpers

The parser must not depend on the binder to decide basic syntax shape. Binder/checker can validate or reinterpret some constructs later, but the syntax tree itself must be deterministic and stable.

## Full-Fidelity Tree Boundary

The first stable tree boundary is a **lossless green tree**:

- immutable nodes and tokens
- trivia preserved, not discarded
- error and missing-node placeholders represented explicitly
- typed AST wrappers layered on top rather than embedded into the parser's mutable state

Why green tree first:

1. differential tests against `tsc` need stable spans and recoverable malformed syntax
2. incremental parsing wants immutable reusable subtrees
3. formatter/lint/tooling layers should not need a separate parse pass
4. the compiler pipeline benefits from a stable frontend artifact before binder/checker lowering exists

The current frontend now includes that first tree/parser boundary in `src/frontend/tree.rs` and `src/frontend/parser.rs`: immutable lossless nodes/tokens, explicit parse diagnostics, a traversal event stream, and goal-aware Script/Module/FunctionConstructor parsing over an expanded JS/TS grammar slice that now covers the first control-flow, loop, switch, exception-handling, and `for`-header ambiguity surfaces plus class declarations/expressions, heritage clauses, class members/static blocks, object-literal shorthand/computed properties plus getter/setter/async/generator member forms, computed-name class getter/setter/async members, enums, namespaces/modules, exported TypeScript declaration forms, ambient TypeScript declaration forms such as `declare`, `declare global`, `declare module "pkg"`, `const enum`, declaration-only function signatures, ambient namespace/module bodies, and `export import =` aliases, structured array/object binding-pattern parsing for declarations, parameters, catch bindings, and `for` headers, decorator lists on exported declarations, class elements, and parameter positions, the first conditional/yield/tagged-template expression forms, TypeScript `import =` / `export =` forms plus type-only import/export specifiers, TS/module expression cases such as dynamic `import()`, `import.meta`, `new.target`, optional chaining, postfix non-null assertions, and `as`/`satisfies` chains, Stage-3 `using` / `await using` declarations and static `with {}` import/export attribute clauses with parser diagnostics when Stage-3 syntax is disabled, a first structured lossless TypeScript type-expression tree for function/constructor, conditional, mapped, indexed-access, tuple, type-literal, query, predicate, and unary-operator forms while generic parameter/argument lists remain lossless token groups on the same boundary, and a parser-owned lazy-lexing JSX/TSX path that builds JSX element/fragment/attribute/expression nodes while using the lexer's explicit JSX mode controls to distinguish TSX generic-arrow heads from JSX entry. On top of the existing binder, the current checker now carries branch-sensitive flow facts through truthiness, nullish equality, `typeof`, short-circuit/ternary expressions, logical assignment operators, and `try`/`catch`/`finally` joins, and it emits typed-AST compatibility diagnostics for incompatible initializers, assignments, and declared returns without poisoning downstream flow facts after rejected writes.

The first binder bootstrap now also lives in `src/frontend/binder.rs`. It walks the shared green tree directly, builds ts4-owned scope and symbol tables for the current declaration surface, preserves explicit scope boundaries for functions/blocks/catch clauses/classes/namespaces, records import/export tables without collapsing the backend-neutral frontend boundary into checker-only data structures, and now reuses shared symbols/scopes across reopened `namespace` / `module` declarations (including string-literal ambient external modules) plus the class/function/enum namespace-merge patterns that need those scopes. The same binder surface now records exported `import =` aliases as ordinary import/export table entries so declaration-file-style re-export aliases stay visible to later checker/project-graph work.

The first checker bootstrap now also lives in `src/frontend/checker.rs`. It stays intentionally narrow: the pass reuses the binder's symbol tables directly, records simple declared types for local bindings and parameters, tracks reference-site types through nested function/block flow, and performs branch-sensitive narrowing for truthiness, nullish equality, `typeof`, and simple local assignments. That is enough to start feeding later HIR refinement/lowering work without pretending that overload resolution, generic constraint solving, full declaration merging, or the complete TypeScript control-flow lattice are already solved.

## Error Recovery

The parser will use deterministic recovery sets instead of panic-only parsing:

- token-set-based synchronisation at statement, declaration, class-member, and type-member boundaries
- placeholder nodes/tokens for missing required syntax
- retained trivia/comments even around malformed regions
- no silent token dropping that would make differential testing impossible

Recovery quality matters because ts4 eventually needs IDE-grade and incremental workflows, not only batch compilation of perfect input.

## Incremental And Cache Direction

This strategy is intentionally compatible with later frontend caches:

1. `SourceText` + green tree become the immutable frontend cache input.
2. Binder/checker caches key off stable file ids, parse goals, and tree identities rather than raw strings alone.
3. Dynamic-code fragments can reuse the same parser infrastructure while varying only the owning source identity and parse options.

That keeps parser architecture aligned with the existing JIT cache and compiler pipeline instead of introducing a one-off frontend path that would need replacement later.

## Immediate Follow-Through

The next checklist items after this document are:

1. broaden the current green-tree parser from its shipped core statement/expression/import-export/type-annotation slice to the remaining JS/TS grammar without reopening the tree/event contracts
2. land focused parser differential coverage against `tsc`
3. extend the new checker bootstrap from local/parameter branch narrowing into typed-AST-driven declaration merging, richer control-flow facts, and the broader TypeScript semantic surface on top of the shipped binder tables

The important part is that those steps no longer need to reopen the fundamental parser architecture.
