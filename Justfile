# Soundrobe — development commands
# Requires: just (https://github.com/casey/just)

set dotenv-load := true
set dotenv-path := ".env.local"

project := "soundrobe"

default:
    @echo "── Soundrobe dev commands ──"
    @echo ""
    @echo "Run the web service:"
    @echo "  just dev <library>        serve one library, with live reload of src/"
    @echo "  just web-library <folder> build and serve one library"
    @echo "  just web-local <root>     build and serve every library under a folder"
    @echo ""
    @echo "Develop:"
    @echo "  just install              install dependencies"
    @echo "  just build                build the browser workspace"
    @echo "  just test                 run all tests of the service"
    @echo "  just typecheck            run TypeScript type checker"
    @echo "  just check                typecheck + test"
    @echo "  just smoke-openrouter     run credentialed OpenRouter release gate"
    @echo "  just smoke-background     run the offline background-tagging smoke over synthetic media"
    @echo "  just eval-auto-tag        run deterministic metadata-only auto-tag evaluation"
    @echo "  just eval-auto-tag-ground-truth audit the complete reviewed expectation ledger"
    @echo "  just eval-auto-tag-repro  audit frozen pools, equivalence, and cold/warm identity"
    @echo "  just eval-auto-tag-profiles  report deterministic metrics for all three input profiles"
    @echo "  just eval-auto-tag-subset  review the frozen representative corpus subset"
    @echo "  just eval-auto-tag-suite  check expanded batch membership and frozen input locks"
    @echo "  just eval-auto-tag-dummies <corpus> <output>  create offline silent dummy media"
    @echo "  just collect-auto-tag-evidence  plan or run one bounded resumable evidence batch"
    @echo "  just eval-auto-tag-score  score reviewed native evaluation results offline"
    @echo "  just eval-auto-tag-live   run the explicit credentialed native evaluation"
    @echo ""
    @echo "Desktop app (releases paused):"
    @echo "  just desktop-install      install its dependencies"
    @echo "  just desktop-dev          start the Tauri app with Vite HMR"
    @echo "  just desktop-check        typecheck + test"
    @echo "  just desktop-build        build for production"
    @echo "  just desktop-dist <target>  build distributable (mac|win|linux)"
    @echo "  just desktop-dist-mac-intel cross-build deterministic Intel macOS bundles"
    @echo "  just smoke-assistant      run live native assistant loopback"
    @echo "  just smoke-assistant-ai   run credentialed assistant behavior tests"
    @echo "  just smoke-group-albums   run the credentialed assistant grouping test"
    @echo "  just smoke-cover-picker   run macOS native picker cancel gate"
    @echo ""
    @echo "Legacy fe-* aliases remain temporarily and print deprecation notices."

_deps-check:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -x node_modules/.bin/vite ]; then
        echo "→ App dependencies not found, installing..."
        npm install
        echo "✓ App dependencies installed"
    fi

install:
    npm install

# Serves `library` with Vite in front, so an edit under src/ shows at once at
# http://localhost:5173. Ends when the server does: Vite would otherwise go on
# and pass requests to whatever else listens on the server's port.
dev library: _deps-check
    #!/usr/bin/env bash
    set -euo pipefail
    export SOUNDROBE_ADDITIONAL_ORIGINS="${SOUNDROBE_ADDITIONAL_ORIGINS:-http://localhost:8080},http://localhost:5173"
    node_modules/.bin/vite --strictPort &
    trap 'kill $! 2>/dev/null || true' EXIT
    just web-library {{quote(library)}}

# `library_root` must contain one directory per browser-visible library, matching
# the /libraries mount layout used by the container service.
web-local library_root: _deps-check
    #!/usr/bin/env bash
    set -euo pipefail
    library_root={{quote(library_root)}}
    if [ ! -d "$library_root" ]; then
        echo "Library root does not exist: $library_root" >&2
        exit 1
    fi
    data_dir="${SOUNDROBE_DATA_DIR:-$HOME/.soundrobe}"
    mkdir -p "$data_dir"
    npm run build
    exec env \
        SOUNDROBE_LISTEN_ADDR="${SOUNDROBE_LISTEN_ADDR:-127.0.0.1:8080}" \
        SOUNDROBE_PUBLIC_URL="${SOUNDROBE_PUBLIC_URL:-http://127.0.0.1:8080}" \
        SOUNDROBE_ADDITIONAL_ORIGINS="${SOUNDROBE_ADDITIONAL_ORIGINS:-http://localhost:8080}" \
        SOUNDROBE_LIBRARY_ROOT_DIR="$library_root" \
        AUTO_TAG_ACOUSTID_ENABLED="${AUTO_TAG_ACOUSTID_ENABLED:-true}" \
        SOUNDROBE_WEB_ROOT="$PWD/dist" \
        SOUNDROBE_DATA_DIR="$data_dir" \
        cargo run --manifest-path src-tauri/Cargo.toml --bin soundrobe-server

# Serves `library` alone, for a library that sits beside unrelated folders.
# SOUNDROBE_STAGING_DIR, when set, may name a folder beside the library, never
# inside it or around it.
web-library library: _deps-check
    #!/usr/bin/env bash
    set -euo pipefail
    library={{quote(library)}}
    if [ ! -d "$library" ]; then
        echo "Library does not exist: $library" >&2
        exit 1
    fi
    data_dir="${SOUNDROBE_DATA_DIR:-$HOME/.soundrobe}"
    mkdir -p "$data_dir"
    npm run build
    exec env \
        SOUNDROBE_LISTEN_ADDR="${SOUNDROBE_LISTEN_ADDR:-127.0.0.1:8080}" \
        SOUNDROBE_PUBLIC_URL="${SOUNDROBE_PUBLIC_URL:-http://127.0.0.1:8080}" \
        SOUNDROBE_ADDITIONAL_ORIGINS="${SOUNDROBE_ADDITIONAL_ORIGINS:-http://localhost:8080}" \
        SOUNDROBE_LIBRARY_DIR="$(cd "$library" && pwd)" \
        AUTO_TAG_ACOUSTID_ENABLED="${AUTO_TAG_ACOUSTID_ENABLED:-true}" \
        SOUNDROBE_WEB_ROOT="$PWD/dist" \
        SOUNDROBE_DATA_DIR="$data_dir" \
        cargo run --manifest-path src-tauri/Cargo.toml --bin soundrobe-server

build: _deps-check
    npm run build

# Every suite runs and is reported by name, so one failure cannot hide another.
test: _deps-check
    npm test

typecheck: _deps-check
    npm run typecheck

check: typecheck test
    echo "✓ All checks passed"

smoke-openrouter:
    cd src-tauri && cargo test live_openrouter_returns_schema_constrained_json -- --ignored --nocapture

# Explicitly selected real-data gate; the Rust test copies media before reading tags.
smoke-auto-tag-latency source:
    SOUNDROBE_LATENCY_SOURCE={{quote(source)}} cargo test --manifest-path src-tauri/Cargo.toml live_auto_tag_deepseek_latency -- --ignored --nocapture

# Offline and deterministic: generated FLACs from the reviewed synthetic album,
# resolved through a stubbed provider. No credentials, no real media, no network.
smoke-background:
    cd src-tauri && cargo test --lib server::tests::background_smoke -- --ignored --nocapture

# Deterministic corpus/profile/selection contracts; no credentials or media writes.
eval-auto-tag:
    cd src-tauri && cargo test --lib commands::auto_tag::eval_tests
    cd src-tauri && cargo test --lib commands::track_matcher::guarded_tests

# Offline reconciliation of every corpus case against its reviewed expectation ledger.
eval-auto-tag-ground-truth:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_GROUND_TRUTH_RUN_ID:-ground-truth-$(date -u +%Y%m%dT%H%M%SZ)}"
    output_dir="${SOUNDROBE_AUTO_TAG_GROUND_TRUTH_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    exec python3 scripts/audit_auto_tag_ground_truth.py \
        --corpus "${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}" \
        --expectations "${SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS:-$PWD/test/fixtures/tauri/auto-tag-eval/expectations.json}" \
        --output-dir "$output_dir" \
        --expected-case-count 321 \
        --expected-track-count 2841 \
        --run-id "$run_id"

# Offline reproducibility gate for frozen provider snapshots and retained native replay.
eval-auto-tag-repro:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_REPRO_RUN_ID:-reproducibility-$(date -u +%Y%m%dT%H%M%SZ)}"
    output_dir="${SOUNDROBE_AUTO_TAG_REPRO_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    native_results="${SOUNDROBE_AUTO_TAG_REPRO_NATIVE_RESULTS:-$PWD/.planning/debug/enya-2026-09-13-followup/synthetic-corpus/results.json}"
    exec python3 scripts/audit_auto_tag_reproducibility.py \
        --candidate-pools "${SOUNDROBE_AUTO_TAG_EVAL_CANDIDATE_POOLS:-$PWD/test/fixtures/tauri/auto-tag-eval/candidate-pools.json}" \
        --equivalence "${SOUNDROBE_AUTO_TAG_REPRO_EQUIVALENCE:-$PWD/.planning/debug/enya-2026-09-13-followup/synthetic-corpus/equivalence.json}" \
        --native-results "$native_results" \
        --output-dir "$output_dir" \
        --run-id "$run_id"

# Offline denominator and profile-shape report; native records remain separate.
eval-auto-tag-profiles:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_PROFILE_RUN_ID:-profile-baseline-$(date -u +%Y%m%dT%H%M%SZ)}"
    output_dir="${SOUNDROBE_AUTO_TAG_PROFILE_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    exec python3 scripts/audit_auto_tag_profiles.py \
        --corpus "${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}" \
        --expectations "${SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS:-$PWD/test/fixtures/tauri/auto-tag-eval/expectations.json}" \
        --output-dir "$output_dir" \
        --run-id "$run_id" \
        --native "folder_filename=${SOUNDROBE_AUTO_TAG_PROFILE_DISCOVERY_RESULTS:-$PWD/.planning/debug/enya-2026-09-13-followup/synthetic-corpus/results.json}" \
        --native "assisted_without_ids=${SOUNDROBE_AUTO_TAG_PROFILE_ASSISTED_RESULTS:-$PWD/.planning/debug/auto-tag-eval/baseline-assisted-2026-09-14/cold.jsonl}" \
        --native "tagged_recovery=${SOUNDROBE_AUTO_TAG_PROFILE_RECOVERY_RESULTS:-$PWD/.planning/debug/auto-tag-eval/baseline-recovery-2026-09-14/results.json}"

# Offline provider-backed review of the representative subset; unresolved rows remain unscored.
eval-auto-tag-subset:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_SUBSET_RUN_ID:-reviewed-subset-$(date -u +%Y%m%dT%H%M%SZ)}"
    output_dir="${SOUNDROBE_AUTO_TAG_SUBSET_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    exec python3 scripts/review_auto_tag_subset.py \
        --corpus "${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}" \
        --manifest "${SOUNDROBE_AUTO_TAG_SUBSET_MANIFEST:-$PWD/test/fixtures/tauri/auto-tag-eval/reviewed-subset.json}" \
        --fixture-root "${SOUNDROBE_AUTO_TAG_SUBSET_FIXTURE_ROOT:-$PWD/test/fixtures/tauri/auto-tag-eval}" \
        --output-dir "$output_dir"

# Check the frozen multi-corpus suite without regenerating reviewed membership.
eval-auto-tag-suite:
    python3 -B scripts/build_auto_tag_eval_suite.py \
        --fixture-root test/fixtures/tauri \
        --corpus test/fixtures/tauri/auto-tag-eval/corpus.json \
        --corpus test/fixtures/tauri/auto-tag-eval/artist-batch-extension/corpus.json \
        --corpus test/fixtures/tauri/auto-tag-eval/curated-hard-cases/corpus.json \
        --corpus test/fixtures/tauri/auto-tag-eval/library-sample/corpus.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-subset.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-billie-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-cjk-artist-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-cjk-library-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-expansion-2-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-cjk-artist-2-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-library-2-20261108.json \
        --reviewed-manifest test/fixtures/tauri/auto-tag-eval/reviewed-curated-2-20261108.json \
        --candidate-pools test/fixtures/tauri/auto-tag-eval/candidate-pools.json \
        --discovery test/fixtures/tauri/auto-tag-eval/provider-discovery.json \
        --output test/fixtures/tauri/auto-tag-eval/batch-suite.json --check

# Offline silent media from captured metadata; requires a new, disposable output directory.
eval-auto-tag-dummies corpus output:
    #!/usr/bin/env bash
    set -euo pipefail
    corpus="{{corpus}}"
    output="{{output}}"
    [[ "$corpus" = /* ]] || corpus="$PWD/$corpus"
    [[ "$output" = /* ]] || output="$PWD/$output"
    SOUNDROBE_AUTO_TAG_EVAL_CORPUS="$corpus" \
        SOUNDROBE_AUTO_TAG_EVAL_DUMMY_DIR="$output" \
        cargo test --manifest-path src-tauri/Cargo.toml \
        --lib materialize_auto_tag_eval_dummies -- --ignored --nocapture

# Bounded, resumable live evidence collection; planning is offline by default.
collect-auto-tag-evidence:
    #!/usr/bin/env bash
    set -euo pipefail
    output_dir="${SOUNDROBE_AUTO_TAG_EVIDENCE_DIR:-$PWD/.planning/debug/auto-tag-evidence}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    common_args=(
        --corpus "${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}"
        --expectations "${SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS:-$PWD/test/fixtures/tauri/auto-tag-eval/expectations.json}"
        --reviewed-manifest "${SOUNDROBE_AUTO_TAG_EVIDENCE_REVIEWED_MANIFEST:-$PWD/test/fixtures/tauri/auto-tag-eval/reviewed-subset.json}"
        --output-dir "$output_dir"
        --profile "${SOUNDROBE_AUTO_TAG_EVIDENCE_PROFILE:-folder_filename}"
        --batch-size "${SOUNDROBE_AUTO_TAG_EVIDENCE_BATCH_SIZE:-4}"
        --max-batches "${SOUNDROBE_AUTO_TAG_EVIDENCE_MAX_BATCHES:-1}"
    )
    if [[ "${SOUNDROBE_AUTO_TAG_EVIDENCE_RUN:-0}" == "1" ]]; then
        exec python3 scripts/collect_auto_tag_evidence.py "${common_args[@]}" --run
    fi
    exec python3 scripts/collect_auto_tag_evidence.py "${common_args[@]}"

# Offline scoring for retained native results and reviewed expectation ledgers.
eval-auto-tag-score:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_SCORE_RUN_ID:-scored-$(date -u +%Y%m%dT%H%M%SZ)}"
    output_dir="${SOUNDROBE_AUTO_TAG_SCORE_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$output_dir" != /* ]]; then
        output_dir="$PWD/$output_dir"
    fi
    exec python3 scripts/score_auto_tag_eval.py \
        --corpus "${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}" \
        --expectations "${SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS:-$PWD/test/fixtures/tauri/auto-tag-eval/expectations.json}" \
        --results "${SOUNDROBE_AUTO_TAG_EVAL_RESULTS:-$PWD/.planning/debug/enya-2026-09-13-followup/synthetic-corpus/results.json}" \
        --reviewed-truth "${SOUNDROBE_AUTO_TAG_EVAL_REVIEWED_TRUTH:-$PWD/test/fixtures/tauri/relapse-deluxe/reviewed-truth.json}" \
        --output-dir "$output_dir" \
        --run-id "$run_id"

# Explicit live gate. Filters are comma-separated artist/case IDs and default to clean discovery.
# Native evaluation uses disposable synthetic FLAC inputs generated from the corpus metadata.
eval-auto-tag-live:
    #!/usr/bin/env bash
    set -euo pipefail
    run_id="${SOUNDROBE_AUTO_TAG_EVAL_RUN_ID:-native-$(date -u +%Y%m%dT%H%M%SZ)}"
    artifact_dir="${SOUNDROBE_AUTO_TAG_EVAL_ARTIFACT_DIR:-$PWD/.planning/debug/auto-tag-eval/$run_id}"
    if [[ "$artifact_dir" != /* ]]; then
        artifact_dir="$PWD/$artifact_dir"
    fi
    mkdir -p "$artifact_dir"
    env \
        SOUNDROBE_AUTO_TAG_EVAL_CORPUS="${SOUNDROBE_AUTO_TAG_EVAL_CORPUS:-$PWD/test/fixtures/tauri/auto-tag-eval/corpus.json}" \
        SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS="${SOUNDROBE_AUTO_TAG_EVAL_EXPECTATIONS:-$PWD/test/fixtures/tauri/auto-tag-eval/expectations.json}" \
        SOUNDROBE_AUTO_TAG_EVAL_ARTIFACT_DIR="$artifact_dir" \
        SOUNDROBE_AUTO_TAG_EVAL_RUN_ID="$run_id" \
        SOUNDROBE_AUTO_TAG_EVAL_PROFILE="${SOUNDROBE_AUTO_TAG_EVAL_PROFILE:-folder_filename}" \
        SOUNDROBE_AUTO_TAG_EVAL_ARTISTS="${SOUNDROBE_AUTO_TAG_EVAL_ARTISTS:-}" \
        SOUNDROBE_AUTO_TAG_EVAL_CASES="${SOUNDROBE_AUTO_TAG_EVAL_CASES:-}" \
        cargo test --manifest-path src-tauri/Cargo.toml --lib live_auto_tag_eval -- --ignored --nocapture

model model_name="":
    #!/usr/bin/env bash
    set -euo pipefail
    ENV_FILE=".env.local"
    if [ -n "{{ model_name }}" ]; then
        if [ -f "$ENV_FILE" ] && grep -q '^LLM_MODEL=' "$ENV_FILE" 2>/dev/null; then
            if [[ "$(uname)" == "Darwin" ]]; then
                sed -i '' -E "s|^LLM_MODEL=.*|LLM_MODEL={{ model_name }}|" "$ENV_FILE"
            else
                sed -i -E "s|^LLM_MODEL=.*|LLM_MODEL={{ model_name }}|" "$ENV_FILE"
            fi
            echo "✓ LLM_MODEL updated to {{ model_name }} in $ENV_FILE"
        else
            echo "LLM_MODEL={{ model_name }}" >> "$ENV_FILE"
            echo "✓ LLM_MODEL={{ model_name }} appended to $ENV_FILE"
        fi
    else
        if [ -f "$ENV_FILE" ]; then
            current=$(grep '^LLM_MODEL=' "$ENV_FILE" | cut -d= -f2- || true)
            api_key=$(grep '^LLM_API_KEY=' "$ENV_FILE" | cut -d= -f2- | cut -c1-12 || true)
            echo "Model:  ${current:-not set}"
            if [ -n "$api_key" ]; then
                echo "API key: ${api_key}... (present)"
            else
                echo "API key: not set"
            fi
            echo ""
            echo "Usage:  just model <model-name>"
            echo "        just model openai/gpt-4o"
            echo ""
            echo "See: https://openrouter.ai/models for available models"
        else
            echo "No .env.local found. Create one with:"
            echo '  LLM_API_KEY=sk-or-v1-...'
            echo '  LLM_MODEL=openai/gpt-4o'
            echo ""
            echo "Then run:  just model <model-name>"
        fi
    fi

# ── Desktop app (desktop/) ──────────────────────────────────────────
# Its releases are paused; these commands keep it building and tested.

_desktop-deps-check: _deps-check
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -x desktop/node_modules/.bin/tauri ]; then
        echo "→ Desktop dependencies not found, installing..."
        (cd desktop && npm install)
        echo "✓ Desktop dependencies installed"
    fi

desktop-install: install
    cd desktop && npm install

desktop-dev: _desktop-deps-check
    #!/usr/bin/env bash
    set -euo pipefail
    cd desktop
    : "${LLM_API_KEY:?LLM_API_KEY missing — add it to .env.local}"
    : "${LLM_MODEL:?LLM_MODEL missing — add it to .env.local}"
    exec env \
        SOUNDROBE_LOG="${SOUNDROBE_LOG:-trace}" \
        AUTO_TAG_CHINESE_SCRIPT="${AUTO_TAG_CHINESE_SCRIPT:-simplified}" \
        AUTO_TAG_ACOUSTID_ENABLED="${AUTO_TAG_ACOUSTID_ENABLED:-true}" \
        npm run dev

desktop-build: _desktop-deps-check
    cd desktop && npm run build

desktop-test: _desktop-deps-check
    #!/usr/bin/env bash
    set -uo pipefail
    cd desktop
    status=0
    npm test || status=1
    npm run test:rust || status=1
    exit "$status"

desktop-typecheck: _desktop-deps-check
    cd desktop && npm run typecheck

desktop-check: desktop-typecheck desktop-test
    echo "✓ All desktop checks passed"

desktop-dist target="": _desktop-deps-check
    cd desktop && npm run dist:{{ target }}

desktop-dist-mac-intel: _desktop-deps-check
    cd desktop && CI=true npm run dist:mac -- --target x86_64-apple-darwin

# The assistant and the native cover picker exist only in the desktop app.
smoke-assistant-ai:
    cd desktop/src-tauri && cargo test -- --ignored --nocapture same_intent_read_only_produces_safe_outcome mutating_request_always_has_action_batch_or_tool_call live_missing_genre_value_reaches_conditional_patch_after_inspection live_navidrome_artists_intent_preserves_display_credit_and_collaborators live_group_by_base_title_reaches_schema_valid_mutation

smoke-group-albums:
    cd desktop/src-tauri && cargo test -- --ignored --nocapture live_group_by_base_title_reaches_schema_valid_mutation

smoke-assistant: _desktop-deps-check
    cd desktop && npm run build:e2e && npx wdio run wdio.conf.ts --spec e2e-tauri/live-openrouter.spec.ts

smoke-cover-picker: _desktop-deps-check
    cd desktop && npm run build:e2e && npx wdio run wdio.conf.ts --spec e2e-tauri/live-cover-picker.spec.ts

fe-install:
    @echo "DEPRECATED: use 'just desktop-install'"
    just desktop-install

fe-dev:
    @echo "DEPRECATED: use 'just desktop-dev'"
    just desktop-dev

fe-build:
    @echo "DEPRECATED: use 'just desktop-build'"
    just desktop-build

fe-test:
    @echo "DEPRECATED: use 'just desktop-test'"
    just desktop-test

fe-typecheck:
    @echo "DEPRECATED: use 'just desktop-typecheck'"
    just desktop-typecheck

fe-check:
    @echo "DEPRECATED: use 'just desktop-check'"
    just desktop-check

fe-smoke-openrouter:
    @echo "DEPRECATED: use 'just smoke-openrouter'"
    just smoke-openrouter

fe-smoke-assistant-ai:
    @echo "DEPRECATED: use 'just smoke-assistant-ai'"
    just smoke-assistant-ai

fe-smoke-group-albums:
    @echo "DEPRECATED: use 'just smoke-group-albums'"
    just smoke-group-albums

fe-smoke-assistant:
    @echo "DEPRECATED: use 'just smoke-assistant'"
    just smoke-assistant

fe-smoke-cover-picker:
    @echo "DEPRECATED: use 'just smoke-cover-picker'"
    just smoke-cover-picker
fe-model model_name="":
    @echo "DEPRECATED: use 'just model'"
    just model "{{ model_name }}"

fe-dist target="":
    @echo "DEPRECATED: use 'just desktop-dist'"
    just desktop-dist "{{ target }}"

fe-dist-mac-intel:
    @echo "DEPRECATED: use 'just desktop-dist-mac-intel'"
    just desktop-dist-mac-intel
