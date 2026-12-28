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
  MUTANTS_BACKUP_TIMEOUT    Test timeout in seconds for backup nextest stage (default: 900)
  MUTANTS_BASELINE_TIMEOUT  Timeout in seconds for Pass 2 baseline runs (default: build + stage timeout)
EOF
    exit 1
}

mode=""
base_ref="${MUTANTS_BASE:-origin/main}"
single_pkg=""
extra_args=()

while [ $# -gt 0 ]; do
    case "$1" in
        --diff)
            [ -z "$mode" ] || usage
            mode="diff"
            shift
            ;;
        --base)
            [ $# -ge 2 ] || usage
            base_ref="$2"
            shift 2
            ;;
        --base=*)
            base_ref="${1#--base=}"
            shift
            ;;
        --package)
            [ -z "$mode" ] || usage
            [ $# -ge 2 ] || usage
            mode="package"
            single_pkg="$2"
            shift 2
            ;;
        --workspace)
            [ -z "$mode" ] || usage
            mode="workspace"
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
done

[ -n "$mode" ] || usage

# Inspect caller-supplied cargo-mutants flags before `--` so we don't pass
# duplicate/conflicting options or combine `--in-place` with `--jobs`.
has_in_place=0
has_jobs=0
has_iterate=0
has_baseline=0
has_timeout=0
has_build_timeout=0
has_list=0
has_package=0
has_shard=0
list_filter_args=()
run_args=()

i=0
in_test_args=0
while [ "$i" -lt "${#extra_args[@]}" ]; do
    arg="${extra_args[$i]}"
    if [ "$in_test_args" -eq 1 ]; then
        run_args+=("$arg")
        i=$((i + 1))
        continue
    fi
    case "$arg" in
        --)
            in_test_args=1
            run_args+=("$arg")
            ;;
        --in-place)
            has_in_place=1
            run_args+=("$arg")
            ;;
        -j|--jobs)
            has_jobs=1
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        -j*|--jobs=*)
            has_jobs=1
            run_args+=("$arg")
            ;;
        --iterate)
            has_iterate=1
            run_args+=("$arg")
            ;;
        --baseline)
            has_baseline=1
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        --baseline=*)
            has_baseline=1
            run_args+=("$arg")
            ;;
        -t|--timeout|--timeout-multiplier)
            has_timeout=1
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        -t*|--timeout=*|--timeout-multiplier=*)
            has_timeout=1
            run_args+=("$arg")
            ;;
        --build-timeout|--build-timeout-multiplier)
            has_build_timeout=1
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        --build-timeout=*|--build-timeout-multiplier=*)
            has_build_timeout=1
            run_args+=("$arg")
            ;;
        --list|--list-files)
            has_list=1
            run_args+=("$arg")
            ;;
        --shard|--sharding)
            has_shard=1
            list_filter_args+=("$arg")
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        --shard=*|--sharding=*)
            has_shard=1
            list_filter_args+=("$arg")
            run_args+=("$arg")
            ;;
        # Forward package filters only to discovery `--list --json`, not into per-package runs.
        -p|--package)
            has_package=1
            list_filter_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
            fi
            ;;
        -p*|--package=*)
            has_package=1
            list_filter_args+=("$arg")
            ;;
        # Forward other pure filter/config options to both discovery and execution.
        -f|--file|-e|--exclude|-F|--re|-E|--exclude-re|--features|--skip-calls|--skip-calls-defaults|--config|--error)
            list_filter_args+=("$arg")
            run_args+=("$arg")
            if [ $((i + 1)) -lt "${#extra_args[@]}" ]; then
                i=$((i + 1))
                list_filter_args+=("${extra_args[$i]}")
                run_args+=("${extra_args[$i]}")
            fi
            ;;
        -f*|-e*|-F*|-E*|--file=*|--exclude=*|--re=*|--exclude-re=*|--features=*|--skip-calls=*|--skip-calls-defaults=*|--config=*|--error=*|--all-features|--no-default-features|--no-config)
            list_filter_args+=("$arg")
            run_args+=("$arg")
            ;;
        *)
            run_args+=("$arg")
            ;;
    esac
    i=$((i + 1))
done

# cargo-mutants removes `--iterate` exclusions before applying `--shard`,
# which shifts shard indices between Pass 1 and Pass 2 and can drop survivors.
if [ "$has_shard" -eq 1 ] && [ "$has_list" -eq 0 ]; then
    printf 'error: --shard/--sharding cannot be used with the two-pass runner because cargo-mutants applies --iterate before sharding; invoke `cargo mutants` directly for single-pass sharding\n' >&2
    exit 1
fi

mode_args=()
if [ "$has_in_place" -eq 0 ] && [ "${MUTANTS_IN_PLACE:-0}" = "1" ]; then
    if [ "$has_jobs" -eq 1 ]; then
        printf 'error: MUTANTS_IN_PLACE=1 cannot be combined with -j/--jobs\n' >&2
        exit 1
    fi
    mode_args+=(--in-place)
elif [ "$has_in_place" -eq 0 ] && [ "$has_jobs" -eq 0 ] && [ -z "${CARGO_MUTANTS_JOBS:-}" ]; then
    mode_args+=(-j "${MUTANTS_JOBS:-2}")
fi

out_root="${MUTANTS_OUT_DIR:-mutants.out}"
build_timeout="${MUTANTS_BUILD_TIMEOUT:-300}"
pass2_timeout="${MUTANTS_PASS2_TIMEOUT:-120}"
backup_timeout="${MUTANTS_BACKUP_TIMEOUT:-900}"

diff_file=""
diff_args=()
cleanup() {
    if [ -n "$diff_file" ]; then
        rm -f "$diff_file"
    fi
}
trap cleanup EXIT

prepare_diff() {
    if ! git rev-parse --verify --quiet "$base_ref" >/dev/null; then
        printf 'error: base ref %s not found; fetch it or set MUTANTS_BASE\n' "$base_ref" >&2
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
    if ! command -v jq >/dev/null 2>&1; then
        printf 'error: jq is required for package discovery (run through `mise run mutants` or install jq)\n' >&2
        exit 1
    fi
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
# Avoid `exec` in diff mode so the EXIT trap removes `$diff_file`.
if [ "$has_list" -eq 1 ]; then
    case "$mode" in
        diff)
            prepare_diff
            cargo mutants --in-diff "$diff_file" "${workspace_args[@]}" "${extra_args[@]}"
            exit $?
            ;;
        package)
            cargo mutants -p "$single_pkg" "${run_args[@]}"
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

pass1_target_arg() {
    case "$1" in
        holo) printf '%s' '--cargo-arg=--bin=holo' ;;
        *) printf '%s' '--cargo-arg=--lib' ;;
    esac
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
        baseline_cmd=(cargo nextest run --cargo-profile=mutants --locked --package=holo "${target_args[@]}")
    else
        baseline_cmd=(cargo test --profile=mutants --locked --package=holo "${target_args[@]}")
    fi

    local baseline_timeout="${MUTANTS_BASELINE_TIMEOUT:-$((build_timeout + timeout_secs))}"
    local base_rc=0
    if command -v timeout >/dev/null 2>&1; then
        timeout --signal=TERM --kill-after=10 "$baseline_timeout" "${baseline_cmd[@]}" || base_rc=$?
    else
        "${baseline_cmd[@]}" || base_rc=$?
    fi
    if [ "$base_rc" -ne 0 ]; then
        printf 'error: [%s] unmutated baseline failed for %s (exit %d)\n' "$pkg" "$label" "$base_rc" >&2
        return 4
    fi

    local stage_args=(
        -p "$pkg"
        --output "$pkg_out"
        --test-package holo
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
    if [ "$has_baseline" -eq 0 ]; then
        stage_args+=(--baseline=skip)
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
    if [ ${#run_args[@]} -gt 0 ]; then
        stage_args+=("${run_args[@]}")
    fi

    local rc=0
    cargo mutants "${stage_args[@]}" || rc=$?
    return "$rc"
}

run_package_unlocked() {
    local pkg=$1
    local pkg_out=$2
    local pass1_target
    pass1_target=$(pass1_target_arg "$pkg")

    if [ "$has_iterate" -eq 0 ]; then
        rm -rf "$pkg_out"
    fi
    mkdir -p "$pkg_out"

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
    if [ ${#run_args[@]} -gt 0 ]; then
        pass1_args+=("${run_args[@]}")
    fi

    local rc=0
    cargo mutants "${pass1_args[@]}" || rc=$?
    # Exit 0 = all caught/unviable; Exit 2 = missed mutants only (proceed to Pass 2);
    # any other exit code (timeout=3, baseline=4, diff=5/6, usage=1) stops this crate.
    if [ "$rc" -ne 2 ]; then
        return "$rc"
    fi

    rc=0
    case "$pkg" in
        holo)
            run_pass2_stage "$pkg" "$pkg_out" "cli, update, system tests" cargo "$pass2_timeout" \
                --test=cli --test=update --test=system || rc=$?
            ;;
        holo-agent)
            run_pass2_stage "$pkg" "$pkg_out" "holo bin, cli, update, templates tests" cargo "$pass2_timeout" \
                --bin=holo --test=cli --test=update --test=templates || rc=$?
            ;;
        holo-backup)
            run_pass2_stage "$pkg" "$pkg_out" "system tests" cargo "$pass2_timeout" \
                --test=system || rc=$?
            if [ "$rc" -eq 2 ]; then
                rc=0
                run_pass2_stage "$pkg" "$pkg_out" "backup tests (nextest fail-fast)" nextest "$backup_timeout" \
                    --test=backup || rc=$?
            fi
            ;;
        holo-cloudflare)
            run_pass2_stage "$pkg" "$pkg_out" "dns tests" cargo "$pass2_timeout" \
                --test=dns || rc=$?
            ;;
        holo-config)
            run_pass2_stage "$pkg" "$pkg_out" "cli, system, update tests" cargo "$pass2_timeout" \
                --test=cli --test=system --test=update || rc=$?
            ;;
        holo-docker-core)
            run_pass2_stage "$pkg" "$pkg_out" "cli, images, templates, system tests" cargo "$pass2_timeout" \
                --test=cli --test=images --test=templates --test=system || rc=$?
            ;;
        holo-docker)
            run_pass2_stage "$pkg" "$pkg_out" "cli, images, templates tests" cargo "$pass2_timeout" \
                --test=cli --test=images --test=templates || rc=$?
            if [ "$rc" -eq 2 ]; then
                rc=0
                run_pass2_stage "$pkg" "$pkg_out" "dns tests" cargo "$pass2_timeout" \
                    --test=dns || rc=$?
            fi
            ;;
        holo-http)
            run_pass2_stage "$pkg" "$pkg_out" "update, templates tests" cargo "$pass2_timeout" \
                --test=update --test=templates || rc=$?
            if [ "$rc" -eq 2 ]; then
                rc=0
                run_pass2_stage "$pkg" "$pkg_out" "dns tests" cargo "$pass2_timeout" \
                    --test=dns || rc=$?
            fi
            ;;
        holo-log)
            run_pass2_stage "$pkg" "$pkg_out" "cli tests" cargo "$pass2_timeout" \
                --test=cli || rc=$?
            ;;
        holo-release)
            run_pass2_stage "$pkg" "$pkg_out" "update, templates tests" cargo "$pass2_timeout" \
                --test=update --test=templates || rc=$?
            ;;
        holo-sys)
            run_pass2_stage "$pkg" "$pkg_out" "cli, system, update tests" cargo "$pass2_timeout" \
                --test=cli --test=system --test=update || rc=$?
            ;;
        holo-system)
            run_pass2_stage "$pkg" "$pkg_out" "system, cli tests" cargo "$pass2_timeout" \
                --test=system --test=cli || rc=$?
            ;;
        holo-templates)
            run_pass2_stage "$pkg" "$pkg_out" "templates, update, cli tests" cargo "$pass2_timeout" \
                --test=templates --test=update --test=cli || rc=$?
            ;;
        holo-tui)
            run_pass2_stage "$pkg" "$pkg_out" "holo bin tests" cargo "$pass2_timeout" \
                --bin=holo || rc=$?
            ;;
        holo-update)
            run_pass2_stage "$pkg" "$pkg_out" "update tests" cargo "$pass2_timeout" \
                --test=update || rc=$?
            ;;
        *)
            printf 'note: no Pass 2 integration test mapping for %s\n' "$pkg" >&2
            rc=2
            ;;
    esac

    return "$rc"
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
