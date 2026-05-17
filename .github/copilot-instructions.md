# ts4 Repository Instructions

This repository is building ts4: a native TypeScript and JavaScript compiler/runtime in Rust whose goal is to replace Bun.js for performance-sensitive workloads while remaining strongly compatible with Node.js APIs.

Follow these rules on every task:

1. Work on the most difficult remaining item first.
2. Treat `checklist.md` as the source of truth for sequencing, but also as a living document. Pick the highest-value unchecked item that reduces architectural risk, and update the checklist when new ideas, corrections, or reordered priorities are warranted.
3. Prioritize these areas before lower-leverage work: GC, allocator, object model, metadata/ABI, JIT for `eval` and `new Function`, vThread semantics, Node compatibility, and the native parallel test runner.
4. Do not build toy interpreters, placeholder runtimes, throwaway scaffolding, or temporary abstractions that would obviously need to be deleted later.
5. Keep the end-state design in mind. No shortcuts that undermine a world-class compiler/runtime.
6. The core implementation language is Rust. Auxiliary tooling is fine when justified, but core compiler/runtime logic should stay native.
7. Assume the runtime needs a hybrid AOT + JIT architecture. Do not pretend that full JavaScript support can be pure AOT while still supporting dynamic code generation.
8. The first shipping backend is LLVM-based. Keep the compiler backend boundary swappable so a future custom backend remains possible if it is justified by measurements and architecture needs.
9. vThreads are 1:1 thread-backed concurrency domains with their own serialized event loops. Do not assume work stealing, M:N scheduling, or concurrent callbacks within the same vThread unless the repository docs later change.
10. `VThread.run(fn, ...args)` uses ordinary JavaScript-style reference semantics for heap values by default: object identity is preserved, closures retain access to outer lexical environments, and structured clone is not the default behavior.
11. Prefer typed fixed layouts plus dynamic side dictionaries for expando fields. Do not assume hidden-class speculation is the universal answer.
12. Be rigorous about concurrency. Do not claim race-free shared mutable access without explicit synchronization or ownership semantics.
13. Be rigorous about GC. Interesting ideas are welcome, but correctness must be grounded in a formal invariant, measurable pause behavior, and concrete barriers/safepoints.
14. Every meaningful implementation slice should end with focused validation: targeted tests, benchmarks, or the narrowest relevant build/check.
14. Each session should aim to complete a substantial, coherent batch of tightly related work, not a trivial one-line tweak. Prefer finishing the largest safe same-slice chunk you can still validate in one session.
15. Do not stop after a tiny docs-only or checklist-only change if the same architecture or implementation slice still has obvious, validated follow-through work available in the current session.
16. Keep `README.md` current when the architecture changes.
17. Keep `checklist.md` current when progress changes status or reveals new required work.
18. Prefer production-grade diagnostics, observability, and low-noise tooling over ad hoc debug spam.
19. The test runner should be parallel by default, selector-driven, concise in output, and designed for all-core execution.
20. Avoid destructive shell commands in automation. Never use commands such as forceful history rewrites or broad deletion unless explicitly required and justified.
21. Only create `done.txt` when the declared project scope is truly complete enough to justify it, and include a concise summary of what is done and what remains intentionally deferred.
