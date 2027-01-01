#!/usr/bin/env bash
# Two-pass mutation-testing runner for the holo workspace.
#
# Pass 1 runs each mutated crate's own unit tests (sub-second per mutant).
# Pass 2 re-tests only surviving mutants (`--iterate --baseline=skip`) against
# the relevant integration test binaries in `crates/holo/tests/`, validating
# each stage's unmutated baseline first, avoiding the slow `tests/backup.rs`
# suite for non-backup crates, and using `cargo-nextest` (fail-fast) for
# `holo-backup` survivors.

set -euo pipefail

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)

# Give the baseline and every mutant the same small set of cases. A failure
# on a mutant is expected, so don't shrink it or save it as a regression.
export PROPTEST_RNG_SEED="${PROPTEST_RNG_SEED:-42}"
export PROPTEST_CASES="${PROPTEST_CASES:-32}"
export PROPTEST_MAX_SHRINK_ITERS=0
export PROPTEST_DISABLE_FAILURE_PERSISTENCE=1

usage() {
    cat >&2 <<'EOF'
Usage:
  scripts/mutants.sh --diff [--base <ref>] [cargo-mutants args...]
  scripts/mutants.sh --package <crate> [cargo-mutants args...]
  scripts/mutants.sh --workspace [cargo-mutants args...]

Environment variables:
  MUTANTS_BASE              Base git ref for --diff (default: origin/main)
  MUTANTS_IN_PLACE          Set to 1 to pass --in-place (used in CI)
  MUTANTS_JOBS              Default parallel jobs when not in-place (default: 2)
  MUTANTS_OUT_DIR           Output root directory (default: mutants.out)
  MUTANTS_BUILD_TIMEOUT     Build timeout in seconds for Pass 2 (default: 300)
  MUTANTS_PASS2_TIMEOUT     Test timeout in seconds for fast Pass 2 stages (default: 120)
  MUTANTS_BACKUP_TIMEOUT    Test timeout in seconds for backup nextest stage (default: 1800)
  MUTANTS_BASELINE_TIMEOUT  Timeout in seconds for Pass 2 baseline runs (default: build + stage timeout)
  PROPTEST_RNG_SEED         Property test seed for all stages (default: 42)
  PROPTEST_CASES            Cases per property for all stages (default: 32)
EOF
    exit 1
}

mode=""
base_ref="${MUTANTS_BASE:-origin/main}"
single_pkg=""
extra_args=()

while [ $# -gt 0 ]; do
    if [ -z "$mode" ]; then
        case "$1" in
            --diff)
                mode="diff"
                shift
                ;;
            --package)
                [ $# -ge 2 ] || usage
                mode="package"
                single_pkg="$2"
                shift 2
                ;;
            --package=*)
                mode="package"
                single_pkg="${1#--package=}"
                [ -n "$single_pkg" ] || usage
                shift
                ;;
            --workspace)
                mode="workspace"
                shift
                ;;
            -h|--help)
                usage
                ;;
            *)
                usage
                ;;
        esac
    else
        case "$1" in
            --base)
                [ "$mode" = "diff" ] || { extra_args=("$@"); break; }
                [ $# -ge 2 ] || usage
                base_ref="$2"
                shift 2
                ;;
            --base=*)
                [ "$mode" = "diff" ] || { extra_args=("$@"); break; }
                base_ref="${1#--base=}"
                shift
                ;;
            -h|--help)
                usage
                ;;
            *)
                extra_args=("$@")
                break
                ;;
        esac
    fi
done

[ -n "$mode" ] || usage

# Inspect caller-supplied cargo-mutants flags before `--` so we don't pass
# duplicate/conflicting options, can validate package filters, and can match
# build/feature flags in Pass 2 baseline verification.
has_in_place=0
has_jobs=0
has_iterate=0
has_timeout=0
has_build_timeout=0
has_list=0
has_package=0
has_shard=0
has_config=0
has_no_config=0
baseline_profile=""
list_filter_args=()
pass1_run_args=()
pass2_run_args=()
requested_packages=()
baseline_feature_args=()
baseline_extra_cargo_args=()
baseline_extra_cargo_test_args=()
baseline_passthrough_args=()

i=0
in_test_args=0
while [ "$i" -lt "${#extra_args[@]}" ]; do
    arg="${extra_args[$i]}"
    if [ "$in_test_args" -eq 1 ]; then
        pass1_run_args+=("$arg")
        pass2_run_args+=("$arg")
        baseline_passthrough_args+=("$arg")
        i=$((i + 1))
        continue
    fi
    case "$arg" in
        --)
            in_test_args=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --in-place)
            has_in_place=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        -j|--jobs)
            has_jobs=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        -j*|--jobs=*)
            has_jobs=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --iterate)
            has_iterate=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        # Forward caller --baseline only to Pass 1; Pass 2 always validates its
        # own matching baseline and invokes cargo-mutants with --baseline=skip
        # because cargo-mutants 27.1.0 runs its built-in baseline against the
        # mutated package instead of --test-package.
        --baseline)
            pass1_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
            fi
            ;;
        --baseline=*)
            pass1_run_args+=("$arg")
            ;;
        -t|--timeout|--timeout-multiplier)
            has_timeout=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        -t*|--timeout=*|--timeout-multiplier=*)
            has_timeout=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --build-timeout|--build-timeout-multiplier)
            has_build_timeout=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        --build-timeout=*|--build-timeout-multiplier=*)
            has_build_timeout=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --profile)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                baseline_profile="${extra_args[$i]}"
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        --profile=*)
            baseline_profile="${arg#--profile=}"
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --features)
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
                baseline_feature_args+=(--features "${extra_args[$i]}")
            fi
            ;;
        --features=*)
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            baseline_feature_args+=("$arg")
            ;;
        --all-features|--no-default-features)
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            baseline_feature_args+=("$arg")
            ;;
        -C|--cargo-arg)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
                baseline_extra_cargo_args+=("${extra_args[$i]}")
            fi
            ;;
        --cargo-arg=*)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            baseline_extra_cargo_args+=("${arg#--cargo-arg=}")
            ;;
        -C*)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            baseline_extra_cargo_args+=("${arg#-C}")
            ;;
        --cargo-test-arg)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
                baseline_extra_cargo_test_args+=("${extra_args[$i]}")
            fi
            ;;
        --cargo-test-arg=*)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            baseline_extra_cargo_test_args+=("${arg#--cargo-test-arg=}")
            ;;
        --config)
            has_config=1
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        --config=*)
            has_config=1
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --no-config)
            has_no_config=1
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --list|--list-files)
            has_list=1
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        --shard|--sharding)
            has_shard=1
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        --shard=*|--sharding=*)
            has_shard=1
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        # Forward package filters only to discovery `--list --json`, not into per-package runs.
        -p|--package)
            has_package=1
            list_filter_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                requested_packages+=("${extra_args[$i]}")
            fi
            ;;
        -p*)
            has_package=1
            list_filter_args+=("$arg")
            requested_packages+=("${arg#-p}")
            ;;
        --package=*)
            has_package=1
            list_filter_args+=("$arg")
            requested_packages+=("${arg#--package=}")
            ;;
        # Forward other pure filter/config options to both discovery and execution.
        -f|--file|-e|--exclude|-F|--re|-E|--exclude-re|--skip-calls|--skip-calls-defaults|--error)
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                pass1_run_args+=("${extra_args[$i]}")
                pass2_run_args+=("${extra_args[$i]}")
            fi
            ;;
        -f*|-e*|-F*|-E*|--file=*|--exclude=*|--re=*|--exclude-re=*|--skip-calls=*|--skip-calls-defaults=*|--error=*)
            list_filter_args+=("$arg")
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
        *)
            pass1_run_args+=("$arg")
            pass2_run_args+=("$arg")
            ;;
    esac
    i=$((i + 1))
done

if [ -z "$baseline_profile" ]; then
    if [ "$has_no_config" -eq 1 ]; then
        baseline_profile="test"
    else
        baseline_profile="mutants"
    fi
fi

# cargo-mutants removes `--iterate` exclusions before applying `--shard`,
# which shifts shard indices between Pass 1 and Pass 2 and can drop survivors.
if [ "$has_shard" -eq 1 ] && [ "$has_list" -eq 0 ]; then
    printf 'error: --shard/--sharding cannot be used with the two-pass runner because cargo-mutants applies --iterate before sharding; invoke `cargo mutants` directly for single-pass sharding\n' >&2
    exit 1
fi

# Pass 2's manual baseline assumes `.cargo/mutants.toml` (or `--no-config`)
# rather than parsing arbitrary custom config files.
if [ "$has_config" -eq 1 ] && [ "$has_list" -eq 0 ]; then
    printf 'error: --config cannot be used with the two-pass runner (supported with --list); invoke `cargo mutants --config ...` directly\n' >&2
    exit 1
fi

if [ "$mode" = "package" ] && [ "$has_package" -eq 1 ]; then
    printf 'error: --package cannot be combined with extra -p/--package filters\n' >&2
    exit 1
fi

is_in_place=0
mode_args=()
if [ "$has_in_place" -eq 1 ]; then
    is_in_place=1
elif [ "${MUTANTS_IN_PLACE:-0}" = "1" ]; then
    if [ "$has_jobs" -eq 1 ]; then
        printf 'error: MUTANTS_IN_PLACE=1 cannot be combined with -j/--jobs\n' >&2
        exit 1
    fi
    is_in_place=1
    mode_args+=(--in-place)
elif [ "$has_jobs" -eq 0 ] && [ -z "${CARGO_MUTANTS_JOBS:-}" ]; then
    mode_args+=(-j "${MUTANTS_JOBS:-2}")
fi

out_root="${MUTANTS_OUT_DIR:-mutants.out}"
build_timeout="${MUTANTS_BUILD_TIMEOUT:-300}"
pass2_timeout="${MUTANTS_PASS2_TIMEOUT:-120}"
backup_timeout="${MUTANTS_BACKUP_TIMEOUT:-1800}"

diff_file=""
inplace_lock_fd=""
cleanup() {
    if [ -n "$diff_file" ]; then
        rm -f "$diff_file"
    fi
    if [ -n "$inplace_lock_fd" ]; then
        eval "exec ${inplace_lock_fd}>&-" || true
    fi
}
trap cleanup EXIT

require_jq() {
    if ! command -v jq >/dev/null 2>&1; then
        printf 'error: jq is required (run through `mise run mutants` or install jq)\n' >&2
        exit 1
    fi
}

workspace_packages=()
load_workspace_packages() {
    require_jq
    local meta_json pkg_lines
    meta_json=$(cargo metadata --no-deps --format-version=1)
    pkg_lines=$(printf '%s\n' "$meta_json" | jq -r '.packages[].name' | sort -u)
    workspace_packages=()
    if [ -n "$pkg_lines" ]; then
        mapfile -t workspace_packages <<< "$pkg_lines"
    fi
}

validate_package_name() {
    local want=$1
    local known
    for known in "${workspace_packages[@]}"; do
        if [ "$known" = "$want" ]; then
            return 0
        fi
    done
    printf 'error: unknown workspace package %q (valid packages: %s)\n' "$want" "${workspace_packages[*]}" >&2
    exit 1
}

validate_requested_packages() {
    if [ "$mode" = "package" ]; then
        load_workspace_packages
        validate_package_name "$single_pkg"
    elif [ ${#requested_packages[@]} -gt 0 ]; then
        load_workspace_packages
        local raw item
        local -a parts
        for raw in "${requested_packages[@]}"; do
            IFS=',' read -r -a parts <<< "$raw"
            for item in "${parts[@]}"; do
                validate_package_name "$item"
            done
        done
    fi
}

validate_requested_packages

audit_mutants_policy() {
    if ! command -v python3 >/dev/null 2>&1; then
        printf 'error: python3 is required to audit testing policy and mutation exclusions\n' >&2
        exit 1
    fi
    python3 "$script_dir/proptest-diff.py" --audit-only
}

audit_mutants_policy

diff_args=()
prepare_diff() {
    if ! git rev-parse --verify --quiet "$base_ref" >/dev/null; then
        printf 'error: base ref %s not found; fetch it or set MUTANTS_BASE\n' "$base_ref" >&2
        exit 1
    fi
    local untracked_rs
    untracked_rs=$(git ls-files --others --exclude-standard -- '*.rs')
    if [ -n "$untracked_rs" ]; then
        printf 'error: untracked Rust source files are not included in git diff:\n%s\nRun `git add` (or `git add -N`) before `mise run mutants`.\n' "$untracked_rs" >&2
        exit 1
    fi
    local merge_base
    merge_base=$(git merge-base "$base_ref" HEAD)
    diff_file=$(mktemp "${TMPDIR:-/tmp}/holo-mutants-diff.XXXXXX")
    git -c diff.mnemonicPrefix=false -c diff.noprefix=false -c diff.relative=false \
        diff --no-ext-diff --no-color "$merge_base" -- > "$diff_file"
    if [ ! -s "$diff_file" ]; then
        printf 'No changes against %s; skipping mutation tests.\n' "$base_ref"
        exit 0
    fi
    diff_args=(--in-diff "$diff_file")
}

discover_packages() {
    local list_json=$1
    local pkg_lines
    require_jq
    # Use command substitution rather than process substitution so failures in
    # `jq` or `sort` propagate under `set -euo pipefail`.
    pkg_lines=$(printf '%s\n' "$list_json" | jq -r 'if type != "array" then error("expected array") else .[] | .package // error("missing package") end' | sort -u)
    packages=()
    if [ -n "$pkg_lines" ]; then
        mapfile -t packages <<< "$pkg_lines"
    fi
}

workspace_args=()
if [ "$has_package" -eq 0 ]; then
    workspace_args=(--workspace)
fi

# Short-circuit pure listing commands directly to `cargo mutants`.
# Avoid `exec` so the EXIT trap removes `$diff_file`.
if [ "$has_list" -eq 1 ]; then
    case "$mode" in
        diff)
            prepare_diff
            cargo mutants --in-diff "$diff_file" "${workspace_args[@]}" "${extra_args[@]}"
            exit $?
            ;;
        package)
            cargo mutants -p "$single_pkg" "${pass1_run_args[@]}"
            exit $?
            ;;
        workspace)
            cargo mutants "${workspace_args[@]}" "${extra_args[@]}"
            exit $?
            ;;
    esac
fi

packages=()
case "$mode" in
    diff)
        prepare_diff
        list_json=$(cargo mutants --in-diff "$diff_file" "${workspace_args[@]}" --list --json "${list_filter_args[@]}")
        discover_packages "$list_json"
        if [ ${#packages[@]} -eq 0 ]; then
            printf 'No mutants generated for diff against %s.\n' "$base_ref"
            exit 0
        fi
        ;;
    package)
        packages=("$single_pkg")
        ;;
    workspace)
        list_json=$(cargo mutants "${workspace_args[@]}" --list --json "${list_filter_args[@]}")
        discover_packages "$list_json"
        if [ ${#packages[@]} -eq 0 ]; then
            printf 'No mutants generated.\n'
            exit 0
        fi
        ;;
esac

# Serialize concurrent `--in-place` runs across the entire checkout/worktree,
# even if they point at different MUTANTS_OUT_DIR locations.
if [ "$is_in_place" -eq 1 ]; then
    if ! command -v flock >/dev/null 2>&1; then
        printf 'error: flock is required for --in-place runs to prevent concurrent source mutations\n' >&2
        exit 1
    fi
    git_dir=$(git rev-parse --absolute-git-dir)
    inplace_lock="$git_dir/holo-mutants-inplace.lock"
    exec {inplace_lock_fd}>"$inplace_lock"
    if ! flock -n "$inplace_lock_fd"; then
        printf 'error: another --in-place mutation run is already active in this checkout\n' >&2
        exit 1
    fi
fi

pass1_target_arg() {
    case "$1" in
        holo) printf '%s' '--cargo-arg=--bin=holo' ;;
        *) printf '%s' '--cargo-arg=--lib' ;;
    esac
}

escape_regex() {
    printf '%s\n' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'
}

# Record any timed-out mutants from the latest stage into `$timeouts_file` and
# append exact `-E` exclusions to `timeout_exclude_args` so subsequent Pass 2
# stages test remaining `missed.txt` survivors without re-hanging on timeouts.
collect_stage_timeouts() {
    local pkg_out=$1
    local timeouts_file=$2
    local stage_timeouts="$pkg_out/mutants.out/timeout.txt"
    [ -s "$stage_timeouts" ] || return 0

    had_timeout=1
    local line escaped
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        if [ ! -f "$timeouts_file" ] || ! grep -Fqx -- "$line" "$timeouts_file"; then
            printf '%s\n' "$line" >> "$timeouts_file"
            escaped=$(escape_regex "$line")
            timeout_exclude_args+=(-E "^${escaped}$")
        fi
    done < "$stage_timeouts"
}

has_survivors() {
    local pkg_out=$1
    [ -s "$pkg_out/mutants.out/missed.txt" ]
}

# Runs a Pass 2 iterate stage against selected targets in package `holo`.
# Always validates the matching unmutated baseline before running with `--baseline=skip`.
# Args: <pkg> <pkg_out> <label> <tool: cargo|nextest> <timeout> <cargo_target_args...>
run_pass2_stage() {
    local pkg=$1
    local pkg_out=$2
    local label=$3
    local tool=$4
    local timeout_secs=$5
    shift 5
    local target_args=("$@")

    printf '\n=== [%s] Pass 2: %s ===\n' "$pkg" "$label"

    local baseline_cmd=()
    if [ "$tool" = "nextest" ]; then
        baseline_cmd=(cargo nextest run "--cargo-profile=$baseline_profile")
    else
        baseline_cmd=(cargo test "--profile=$baseline_profile")
    fi
    if [ "$has_no_config" -eq 0 ]; then
        baseline_cmd+=(--locked)
    fi
    baseline_cmd+=(--package=holo)
    if [ ${#baseline_feature_args[@]} -gt 0 ]; then
        baseline_cmd+=("${baseline_feature_args[@]}")
    fi
    baseline_cmd+=("${target_args[@]}")
    if [ ${#baseline_extra_cargo_args[@]} -gt 0 ]; then
        baseline_cmd+=("${baseline_extra_cargo_args[@]}")
    fi
    if [ ${#baseline_extra_cargo_test_args[@]} -gt 0 ]; then
        baseline_cmd+=("${baseline_extra_cargo_test_args[@]}")
    fi
    if [ ${#baseline_passthrough_args[@]} -gt 0 ]; then
        baseline_cmd+=("${baseline_passthrough_args[@]}")
    fi

    if ! command -v timeout >/dev/null 2>&1; then
        printf 'error: timeout (GNU coreutils) is required to bound Pass 2 baseline runs\n' >&2
        return 1
    fi

    local baseline_timeout="${MUTANTS_BASELINE_TIMEOUT:-$((build_timeout + timeout_secs))}"
    local base_rc=0
    timeout --signal=TERM --kill-after=10 "$baseline_timeout" "${baseline_cmd[@]}" || base_rc=$?
    if [ "$base_rc" -eq 130 ] || [ "$base_rc" -eq 143 ]; then
        exit "$base_rc"
    fi
    if [ "$base_rc" -ne 0 ]; then
        printf 'error: [%s] unmutated baseline failed for %s (exit %d)\n' "$pkg" "$label" "$base_rc" >&2
        return 4
    fi

    local stage_args=(
        -p "$pkg"
        --output "$pkg_out"
        --test-package holo
        --baseline=skip
    )
    if [ ${#diff_args[@]} -gt 0 ]; then
        stage_args+=("${diff_args[@]}")
    fi
    if [ "$tool" = "nextest" ]; then
        stage_args+=(--test-tool=nextest)
    fi
    if [ "$has_iterate" -eq 0 ]; then
        stage_args+=(--iterate)
    fi
    if [ "$has_timeout" -eq 0 ]; then
        stage_args+=(--timeout "$timeout_secs")
    fi
    if [ "$has_build_timeout" -eq 0 ]; then
        stage_args+=(--build-timeout "$build_timeout")
    fi
    if [ ${#mode_args[@]} -gt 0 ]; then
        stage_args+=("${mode_args[@]}")
    fi
    for t in "${target_args[@]}"; do
        stage_args+=("--cargo-arg=$t")
    done
    if [ ${#timeout_exclude_args[@]} -gt 0 ]; then
        stage_args+=("${timeout_exclude_args[@]}")
    fi
    if [ ${#pass2_run_args[@]} -gt 0 ]; then
        stage_args+=("${pass2_run_args[@]}")
    fi

    local rc=0
    cargo mutants "${stage_args[@]}" || rc=$?
    return "$rc"
}

run_pass2_if_needed() {
    local pkg=$1
    local pkg_out=$2
    local timeouts_file=$3
    local label=$4
    local tool=$5
    local timeout_secs=$6
    shift 6

    if [ "$stage_rc" -ne 2 ] && [ "$stage_rc" -ne 3 ]; then
        return 0
    fi
    if ! has_survivors "$pkg_out"; then
        return 0
    fi

    stage_rc=0
    run_pass2_stage "$pkg" "$pkg_out" "$label" "$tool" "$timeout_secs" "$@" || stage_rc=$?
    collect_stage_timeouts "$pkg_out" "$timeouts_file"
}

run_package_unlocked() {
    local pkg=$1
    local pkg_out=$2
    local timeouts_file="$pkg_out/timeouts-all.txt"
    local pass1_target
    pass1_target=$(pass1_target_arg "$pkg")

    # Remove only runner-owned output directories so a caller setting
    # MUTANTS_OUT_DIR to an existing directory (e.g. `crates`) never loses source files.
    rm -f -- "$timeouts_file"
    if [ "$has_iterate" -eq 0 ]; then
        rm -rf -- "$pkg_out/mutants.out" "$pkg_out/mutants.out.old"
    fi
    mkdir -p "$pkg_out"

    had_timeout=0
    timeout_exclude_args=()

    printf '\n=== [%s] Pass 1: unit tests ===\n' "$pkg"
    local pass1_args=(
        -p "$pkg"
        --output "$pkg_out"
        "$pass1_target"
    )
    if [ ${#diff_args[@]} -gt 0 ]; then
        pass1_args+=("${diff_args[@]}")
    fi
    if [ ${#mode_args[@]} -gt 0 ]; then
        pass1_args+=("${mode_args[@]}")
    fi
    if [ ${#pass1_run_args[@]} -gt 0 ]; then
        pass1_args+=("${pass1_run_args[@]}")
    fi

    stage_rc=0
    cargo mutants "${pass1_args[@]}" || stage_rc=$?
    collect_stage_timeouts "$pkg_out" "$timeouts_file"

    # Exit 0 = all caught/unviable; Exit 2 = missed only; Exit 3 = timeout (may
    # also have `missed.txt` survivors that should still run through Pass 2);
    # any other exit code (baseline=4, diff=5/6, usage=1, software=70) stops.
    if [ "$stage_rc" -eq 2 ] || [ "$stage_rc" -eq 3 ]; then
        case "$pkg" in
            holo)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, update, system, templates tests" cargo "$pass2_timeout" \
                    --test=cli --test=update --test=system --test=templates
                ;;
            holo-agent)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "holo bin, cli, update, templates tests" cargo "$pass2_timeout" \
                    --bin=holo --test=cli --test=update --test=templates
                ;;
            holo-backup)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "system tests" cargo "$pass2_timeout" \
                    --test=system
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "backup tests (nextest fail-fast)" nextest "$backup_timeout" \
                    --test=backup
                ;;
            holo-cloudflare)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "dns tests" cargo "$pass2_timeout" \
                    --test=dns
                ;;
            holo-config)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, system, update, templates tests" cargo "$pass2_timeout" \
                    --test=cli --test=system --test=update --test=templates
                ;;
            holo-docker-core)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, images, templates, system tests" cargo "$pass2_timeout" \
                    --test=cli --test=images --test=templates --test=system
                ;;
            holo-docker)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, images, templates tests" cargo "$pass2_timeout" \
                    --test=cli --test=images --test=templates
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "dns tests" cargo "$pass2_timeout" \
                    --test=dns
                ;;
            holo-http)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "update, templates tests" cargo "$pass2_timeout" \
                    --test=update --test=templates
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "dns tests" cargo "$pass2_timeout" \
                    --test=dns
                ;;
            holo-log)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, system tests" cargo "$pass2_timeout" \
                    --test=cli --test=system
                ;;
            holo-release)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "update, templates tests" cargo "$pass2_timeout" \
                    --test=update --test=templates
                ;;
            holo-sys)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "cli, system, update, templates tests" cargo "$pass2_timeout" \
                    --test=cli --test=system --test=update --test=templates
                ;;
            holo-system)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "system, cli tests" cargo "$pass2_timeout" \
                    --test=system --test=cli
                ;;
            holo-templates)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "templates, update, cli tests" cargo "$pass2_timeout" \
                    --test=templates --test=update --test=cli
                ;;
            holo-tui)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "holo bin, cli tests" cargo "$pass2_timeout" \
                    --bin=holo --test=cli
                ;;
            holo-update)
                run_pass2_if_needed "$pkg" "$pkg_out" "$timeouts_file" \
                    "update tests" cargo "$pass2_timeout" \
                    --test=update
                ;;
            *)
                printf 'note: no Pass 2 integration test mapping for %s\n' "$pkg" >&2
                ;;
        esac
    fi

    if [ "$had_timeout" -eq 1 ]; then
        printf '\nTimed-out mutants recorded for %s (%s):\n' "$pkg" "$timeouts_file" >&2
        cat "$timeouts_file" >&2
        if [ "$stage_rc" -eq 0 ] || [ "$stage_rc" -eq 2 ]; then
            stage_rc=3
        fi
    fi

    return "$stage_rc"
}

run_package() {
    local pkg=$1
    local pkg_out="$out_root/$pkg"
    mkdir -p "$out_root"

    local rc=0
    if command -v flock >/dev/null 2>&1; then
        local lock_file="$out_root/.${pkg}.lock"
        local lock_fd
        exec {lock_fd}>"$lock_file"
        if ! flock -n "$lock_fd"; then
            exec {lock_fd}>&-
            printf 'error: another mutation run is already active for %s under %s; set MUTANTS_OUT_DIR to isolate concurrent runs\n' "$pkg" "$out_root" >&2
            return 1
        fi
        run_package_unlocked "$pkg" "$pkg_out" || rc=$?
        exec {lock_fd}>&-
    else
        run_package_unlocked "$pkg" "$pkg_out" || rc=$?
    fi
    return "$rc"
}

overall_rc=0
failed_pkgs=()
for pkg in "${packages[@]}"; do
    pkg_rc=0
    run_package "$pkg" || pkg_rc=$?
    if [ "$pkg_rc" -ne 0 ]; then
        overall_rc=$pkg_rc
        failed_pkgs+=("$pkg (exit $pkg_rc)")
    fi
done

if [ "$overall_rc" -ne 0 ]; then
    printf '\nMutation testing failed for: %s\n' "${failed_pkgs[*]}" >&2
    exit "$overall_rc"
fi
