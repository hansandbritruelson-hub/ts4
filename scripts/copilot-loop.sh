#!/usr/bin/env bash

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: ./scripts/copilot-loop.sh [--once] [--max-iterations N]

Runs GitHub Copilot CLI in programmatic mode over this repository until one of
the stop conditions is met.

Stop conditions:
  - done.txt exists
  - .ts4-stop exists
  - --once completes one iteration
  - --max-iterations N reaches N iterations

Environment overrides:
  COPILOT_MODEL                    Model name to pass to Copilot CLI (default: gpt-5.4)
  COPILOT_AGENT                    Optional custom agent name
  DONE_FILE                        Override done flag path
  STOP_FILE                        Override stop flag path
  STATE_DIR                        Override state/log directory
  COPILOT_MAX_AUTOPILOT_CONTINUES  Max autopilot continues (default: 12)
    COPILOT_RETRY_DELAY_SECONDS      Initial retry delay in seconds (default: 15)
    COPILOT_MAX_RETRY_DELAY_SECONDS  Max retry delay in seconds (default: 300)
EOF
}

require_file() {
    local path="$1"
    if [[ ! -f "$path" ]]; then
        echo "Required file not found: $path" >&2
        exit 1
    fi
}

build_prompt() {
    cat <<'EOF'
Task: continue the highest-value remaining ts4 work in the current repository direction.

-----
You are working inside the ts4 repository, a Rust native TypeScript/JavaScript compiler and runtime intended to replace Bun.js for performance-sensitive workloads.


Mandatory operating rules:
- Work on the most difficult remaining item first.
- Read README.md, checklist.md, .github/copilot-instructions.md, and the relevant docs under docs/architecture/ before making changes.
- Treat checklist.md as a living document. Add, remove, or reorder items when better architectural understanding warrants it.
- The first shipping backend is LLVM-based. Keep the IR/backend boundary swappable and do not reopen that decision casually.
- VThreads are 1:1 thread-backed concurrency domains with their own serialized event loops. Do not assume work stealing or concurrent callbacks within one VThread.
- `VThread.run(fn, ...args)` uses ordinary JavaScript-style reference semantics for heap values by default: object identity is preserved, closures retain access to outer lexical environments, and structured clone is not the default behavior.
- The existing architecture notes are authoritative. In particular, preserve and build on aot-stack-maps.md, addon-abi.md, allocator-benchmarks.md, allocator-design.md, backend-decision.md, async-context.md, callable-layout.md, dynamic-code.md, gc-design.md, handle-scope-abi.md, object-model.md, storage-layout.md, weak-references.md, and vthread-model.md instead of restating or drifting from them.
- Choose the highest-value unchecked checklist item that directly advances GC, allocator, object model, metadata/ABI, JIT/eval, vThread semantics, Node compatibility, the compiler pipeline, or the native parallel test runner.
- Complete a substantial, coherent batch of tightly related work in this session, not a trivial one-file tweak. Stay on the same high-value slice and keep going while there is obvious validated follow-through work available.
- Prefer end-to-end progress within one slice: for example design doc plus README/checklist sync, or implementation plus tests plus focused validation, or bootstrap scaffolding plus build wiring plus smoke validation.
- Do not spend a full session and large token budget on a tiny feature or a few superficial line edits if a larger safe same-slice chunk is available.
- No toy stubs, placeholder runtimes, or throwaway code.
- Keep the end-state architecture in mind. Avoid shortcuts that force rewrites later.
- Update checklist.md to reflect real progress.
- Update README.md if the architecture changes.
- Add or improve focused tests, benchmarks, or validation for each shipped change.
- Run the narrowest relevant validation before finishing.
- Leave the repository in a clean, comprehensible state.
- If blocked, reduce the blocker directly by writing the missing design doc, benchmark, harness, or implementation slice that most directly unlocks the hardest problem.
- Only write done.txt when the checklist is effectively complete for the declared scope, and include a concise summary of what is complete and what remains intentionally deferred.

Please do as much as you can in each turn because I don't have a lot of money and need to save tokens.

Make it production quality, but be efficient by doing as much as you can while you have a full context.


After the edits before you quit, output a concise summary of what you did.
EOF
}

read_numeric_state_file() {
    local path="$1"

    if [[ -f "$path" ]]; then
        local value
        value="$(tr -d '[:space:]' < "$path")"
        if [[ "$value" =~ ^[0-9]+$ ]]; then
            echo "$value"
            return
        fi
    fi
    echo 0
}

read_iteration() {
    read_numeric_state_file "$ITERATION_FILE"
}

read_completed_iteration() {
    read_numeric_state_file "$COMPLETED_ITERATION_FILE"
}

read_active_iteration() {
    if [[ -f "$ACTIVE_ITERATION_FILE" ]]; then
        local value
        value="$(tr -d '[:space:]' < "$ACTIVE_ITERATION_FILE")"
        if [[ "$value" =~ ^[0-9]+$ && "$value" -gt 0 ]]; then
            echo "$value"
            return
        fi
    fi
    echo 0
}

write_active_state() {
    local iteration="$1"

    printf '%s\n' "$iteration" > "$ACTIVE_ITERATION_FILE"
}

clear_active_state() {
    rm -f "$ACTIVE_ITERATION_FILE"
}

session_name_for_iteration() {
    local iteration="$1"
    printf 'ts4 copilot iteration %04d' "$iteration"
}

retry_delay_seconds() {
    local attempt="$1"
    local delay="$RETRY_DELAY_SECONDS"
    local step=1

    while (( step < attempt && delay < MAX_RETRY_DELAY_SECONDS )); do
        delay=$((delay * 2))
        if (( delay > MAX_RETRY_DELAY_SECONDS )); then
            delay="$MAX_RETRY_DELAY_SECONDS"
        fi
        step=$((step + 1))
    done

    echo "$delay"
}

run_iteration() {
    local iteration="$1"
    local attempt="$2"
    local prompt log_file session_name attempt_log

    prompt="$(build_prompt)"

    log_file="$LOG_DIR/iteration-$(printf '%04d' "$iteration").log"
    session_name="$(session_name_for_iteration "$iteration")"
    attempt_log="$(mktemp "$STATE_DIR/iteration-${iteration}-attempt-${attempt}-XXXXXX.log")"

    {
        printf '== ts4 copilot iteration %04d ==\n' "$iteration"
        printf 'attempt: %d\n' "$attempt"
        printf 'action: start\n'
        printf 'session: %s\n' "$session_name"
        printf 'root: %s\n' "$ROOT_DIR"
        printf 'model: %s\n' "$MODEL"
        if [[ -n "$AGENT_NAME" ]]; then
            printf 'agent: %s\n' "$AGENT_NAME"
        fi
        printf '\n'
    } | tee -a "$log_file"

    local -a command=(
        copilot
        -p "$prompt"
        --model "$MODEL"
        '--effort=high'
        --autopilot
        --max-autopilot-continues "$MAX_AUTOPILOT_CONTINUES"
        --no-ask-user
    )

    command+=(--name "$session_name")

    if [[ -n "$AGENT_NAME" ]]; then
        command+=(--agent "$AGENT_NAME")
    fi

    command+=(
        --allow-tool=write
        --allow-tool=shell
        '--deny-tool=shell(rm)'
        '--deny-tool=shell(git push)'
        '--deny-tool=shell(git reset)'
        '--deny-tool=shell(git clean)'
        '--deny-tool=shell(sudo)'
        '--deny-tool=shell(curl)'
        '--deny-tool=shell(wget)'
        '--deny-tool=shell(ssh)'
        '--deny-tool=shell(scp)'
    )

    set +e
    (
        cd "$ROOT_DIR"
        "${command[@]}"
    ) 2>&1 | tee -a "$log_file" "$attempt_log"
    local -a pipeline_status=("${PIPESTATUS[@]}")
    set -e

    local copilot_status="${pipeline_status[0]}"

    if (( copilot_status == 0 )); then
        rm -f "$attempt_log"
        return 0
    fi

    if (( copilot_status == 130 || copilot_status == 143 )); then
        rm -f "$attempt_log"
        echo "Copilot iteration $iteration interrupted; exiting." >&2
        return "$copilot_status"
    fi

    rm -f "$attempt_log"
    echo "Copilot iteration $iteration failed with status $copilot_status. See $LOG_DIR for details." >&2
    return "$copilot_status"
}

RUN_ONCE=0
MAX_ITERATIONS=0

while (($# > 0)); do
    case "$1" in
        --once)
            RUN_ONCE=1
            shift
            ;;
        --max-iterations)
            if (($# < 2)); then
                echo "Missing value for --max-iterations" >&2
                usage
                exit 2
            fi
            if [[ ! "$2" =~ ^[0-9]+$ ]]; then
                echo "Invalid value for --max-iterations: $2" >&2
                usage
                exit 2
            fi
            MAX_ITERATIONS="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Unknown argument: $1" >&2
            usage
            exit 2
            ;;
    esac
done

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DONE_FILE="${DONE_FILE:-$ROOT_DIR/done.txt}"
STOP_FILE="${STOP_FILE:-$ROOT_DIR/.ts4-stop}"
STATE_DIR="${STATE_DIR:-$ROOT_DIR/.copilot-loop}"
LOG_DIR="$STATE_DIR/logs"
ITERATION_FILE="$STATE_DIR/iteration"
COMPLETED_ITERATION_FILE="$STATE_DIR/completed-iteration"
ACTIVE_ITERATION_FILE="$STATE_DIR/active-iteration"
MODEL="${COPILOT_MODEL:-gpt-5.4}"
AGENT_NAME="${COPILOT_AGENT:-}"
MAX_AUTOPILOT_CONTINUES="${COPILOT_MAX_AUTOPILOT_CONTINUES:-12}"
RETRY_DELAY_SECONDS="${COPILOT_RETRY_DELAY_SECONDS:-15}"
MAX_RETRY_DELAY_SECONDS="${COPILOT_MAX_RETRY_DELAY_SECONDS:-300}"

for required in \
    "$ROOT_DIR/README.md" \
    "$ROOT_DIR/checklist.md" \
    "$ROOT_DIR/.github/copilot-instructions.md" \
    "$ROOT_DIR/docs/architecture/aot-stack-maps.md" \
    "$ROOT_DIR/docs/architecture/backend-decision.md" \
    "$ROOT_DIR/docs/architecture/allocator-benchmarks.md" \
    "$ROOT_DIR/docs/architecture/allocator-design.md" \
    "$ROOT_DIR/docs/architecture/compiler-pipeline.md" \
    "$ROOT_DIR/docs/architecture/frontend-parsing.md" \
    "$ROOT_DIR/docs/architecture/async-context.md" \
    "$ROOT_DIR/docs/architecture/callable-layout.md" \
    "$ROOT_DIR/docs/architecture/dynamic-code.md" \
    "$ROOT_DIR/docs/architecture/gc-design.md" \
    "$ROOT_DIR/docs/architecture/handle-scope-abi.md" \
    "$ROOT_DIR/docs/architecture/addon-abi.md" \
    "$ROOT_DIR/docs/architecture/object-model.md" \
    "$ROOT_DIR/docs/architecture/product-milestone.md" \
    "$ROOT_DIR/docs/architecture/semantic-baseline.md" \
    "$ROOT_DIR/docs/architecture/storage-layout.md" \
    "$ROOT_DIR/docs/architecture/target-platforms.md" \
    "$ROOT_DIR/docs/architecture/weak-references.md" \
    "$ROOT_DIR/docs/architecture/vthread-model.md"
do
    require_file "$required"
done

if ! command -v copilot >/dev/null 2>&1; then
    cat >&2 <<'EOF'
The `copilot` binary was not found.

Install GitHub Copilot CLI first, then rerun this script.
Docs: https://docs.github.com/en/copilot/how-tos/set-up/install-copilot-cli
EOF
    exit 1
fi

mkdir -p "$LOG_DIR"

if [[ ! "$RETRY_DELAY_SECONDS" =~ ^[0-9]+$ || ! "$MAX_RETRY_DELAY_SECONDS" =~ ^[0-9]+$ ]]; then
    echo "Retry delay environment values must be non-negative integers." >&2
    exit 2
fi

if (( MAX_RETRY_DELAY_SECONDS < RETRY_DELAY_SECONDS )); then
    MAX_RETRY_DELAY_SECONDS="$RETRY_DELAY_SECONDS"
fi

completed_iterations="$(read_completed_iteration)"

while true; do
    if [[ -f "$DONE_FILE" ]]; then
        echo "Done flag present at $DONE_FILE; exiting."
        exit 0
    fi

    if [[ -f "$STOP_FILE" ]]; then
        echo "Stop flag present at $STOP_FILE; exiting."
        exit 0
    fi

    local_active_iteration="$(read_active_iteration)"

    if (( local_active_iteration > 0 )); then
        current_iteration="$local_active_iteration"
    else
        if [[ ! -f "$COMPLETED_ITERATION_FILE" ]]; then
            legacy_iteration="$(read_iteration)"
        else
            legacy_iteration=0
        fi

        if (( legacy_iteration > 0 )); then
            current_iteration="$legacy_iteration"
            write_active_state "$current_iteration"
        else
            if (( MAX_ITERATIONS > 0 && completed_iterations >= MAX_ITERATIONS )); then
                echo "Reached max iterations ($MAX_ITERATIONS); exiting."
                exit 0
            fi

            current_iteration=$((completed_iterations + 1))
            write_active_state "$current_iteration"
        fi
    fi

    if (( MAX_ITERATIONS > 0 && current_iteration > MAX_ITERATIONS )); then
        echo "Reached max iterations ($MAX_ITERATIONS); exiting."
        exit 0
    fi

    attempt=1

    while true; do
        if run_iteration "$current_iteration" "$attempt"; then
            printf '%s\n' "$current_iteration" > "$ITERATION_FILE"
            printf '%s\n' "$current_iteration" > "$COMPLETED_ITERATION_FILE"
            clear_active_state
            completed_iterations="$current_iteration"

            if (( RUN_ONCE )); then
                echo "Completed iteration $current_iteration; exiting due to --once."
                exit 0
            fi

            break
        fi

        status="$?"
        if (( status == 130 || status == 143 )); then
            exit "$status"
        fi

        write_active_state "$current_iteration"

        if [[ -f "$DONE_FILE" ]]; then
            echo "Done flag present at $DONE_FILE; exiting."
            exit 0
        fi

        if [[ -f "$STOP_FILE" ]]; then
            echo "Stop flag present at $STOP_FILE; exiting."
            exit 0
        fi

        delay_seconds="$(retry_delay_seconds "$attempt")"
        echo "Retrying iteration $current_iteration in $delay_seconds seconds with a fresh session." | tee -a "$LOG_DIR/iteration-$(printf '%04d' "$current_iteration").log"
        sleep "$delay_seconds"
        attempt=$((attempt + 1))
    done

    if (( RUN_ONCE )); then
        echo "Completed iteration $current_iteration; exiting due to --once."
        exit 0
    fi

    if (( RUN_ONCE )); then
        echo "Completed one iteration; exiting due to --once."
        exit 0
    fi
done
