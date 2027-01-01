#!/usr/bin/env python3
"""Unit tests for `scripts/proptest-diff.py` and `.githooks/pre-push`."""

from __future__ import annotations

import importlib.util
import os
import pathlib
import subprocess
import tempfile
import unittest

REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent
SCRIPT_PATH = REPO_ROOT / "scripts" / "proptest-diff.py"
PRE_PUSH_HOOK = REPO_ROOT / ".githooks" / "pre-push"


def _load_gate_module():
    spec = importlib.util.spec_from_file_location("proptest_diff", SCRIPT_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    import sys

    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


gate = _load_gate_module()


class TestRustLexerAndCfg(unittest.TestCase):
    """Verify Rust tokenization and 3-valued `#[cfg(...)]` evaluation."""

    def test_ignores_annotations_inside_strings_raw_strings_and_nested_comments(self) -> None:
        source = '''
pub fn sample<'a>(input: &'a str) -> &'a str {
    let a = "//noprop";
    let b = r#"//nomutant #[ignore]"#;
    let c = br##"proptest! { fn bad() {} }"##;
    let d = '"';
    let e = '\\'';
    /* outer /* nested //noprop */ still comment */
    input
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.property_violations, ())
        self.assertEqual(analysis.noprop_violations, ())
        self.assertEqual(analysis.mutant_violations, ())

    def test_cfg_test_only_distinguishes_test_hooks_and_not_test(self) -> None:
        source = '''
#[cfg(not(test))]
pub fn prod_only() -> u32 {
    1
}

#[cfg(test)]
mod tests {
    fn helper() -> u32 {
        2
    }
}

#[cfg(any(test, feature = "test-hooks"))]
pub fn hook() -> u32 {
    3
}

#[cfg(all(debug_assertions, any(test, feature = "test-hooks")))]
fn debug_hook() -> u32 {
    4
}

#[cfg(not(debug_assertions))]
fn release_only() -> u32 {
    5
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        # prod_only is production code, not test-only and not compiled out.
        self.assertNotIn(3, analysis.test_only_lines)
        self.assertNotIn(4, analysis.test_only_lines)
        self.assertNotIn(4, analysis.compiled_out_lines)
        # mod tests, hook, and debug_hook are test-only.
        self.assertIn(8, analysis.test_only_lines)
        self.assertIn(10, analysis.test_only_lines)
        self.assertIn(15, analysis.test_only_lines)
        self.assertIn(16, analysis.test_only_lines)
        self.assertIn(20, analysis.test_only_lines)
        self.assertIn(21, analysis.test_only_lines)
        # release_only is compiled out in debug builds, not test-only.
        self.assertNotIn(25, analysis.test_only_lines)
        self.assertIn(25, analysis.compiled_out_lines)
        self.assertIn(26, analysis.compiled_out_lines)

    def test_inner_cfg_test_excludes_whole_file(self) -> None:
        source = '''#![cfg(test)]

pub fn only_for_tests() -> u32 {
    7
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/fake.rs", source)
        self.assertIn(3, analysis.test_only_lines)
        self.assertIn(4, analysis.test_only_lines)

    def test_find_test_only_module_files_resolves_external_modules(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            src = root / "crates" / "demo" / "src"
            (src / "sub").mkdir(parents=True)
            (src / "lib.rs").write_text(
                'mod real;\n#[cfg(test)]\nmod fake;\n#[cfg(any(test, feature = "test-hooks"))]\nmod hooks;\n',
                encoding="utf-8",
            )
            (src / "real.rs").write_text(
                '#[cfg(test)]\nmod nested;\n',
                encoding="utf-8",
            )
            (src / "fake.rs").write_text("pub fn f() {}\n", encoding="utf-8")
            (src / "hooks.rs").write_text("pub fn h() {}\n", encoding="utf-8")
            (src / "real").mkdir()
            (src / "real" / "nested.rs").write_text("pub fn n() {}\n", encoding="utf-8")

            found = gate.find_test_only_module_files(root)
            self.assertEqual(
                found,
                {
                    "crates/demo/src/fake.rs",
                    "crates/demo/src/hooks.rs",
                    "crates/demo/src/real/nested.rs",
                },
            )


class TestEscapeHatchAnnotations(unittest.TestCase):
    """Verify auditable `//noprop`, `//nomutant`, and `.cargo/mutants.toml` rules."""

    def test_noprop_inline_and_item_attachment(self) -> None:
        source = '''pub fn demo(flag: bool) -> u32 {
    let x = 1; //noprop: OS-specific probe wiring
    //noprop: only reachable on ENOSPC from kernel write
    if flag {
        return 2;
    } else {
        return 3;
    }
}

//noprop: CLI entrypoint dispatch to external process
/// Runs wiring.
#[allow(dead_code)]
pub fn wiring() -> u32 {
    let a = 1;
    a + 1
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.noprop_violations, ())
        # Inline exempts line 2 only.
        self.assertIn(2, analysis.noprop_exempt_lines)
        self.assertNotIn(1, analysis.noprop_exempt_lines)
        # Standalone above `if ... else ...` exempts lines 3..8.
        for ln in range(3, 9):
            self.assertIn(ln, analysis.noprop_exempt_lines)
        # Standalone above `///` + `#[...]` + `pub fn wiring` exempts lines 11..17.
        for ln in range(11, 18):
            self.assertIn(ln, analysis.noprop_exempt_lines)

    def test_noprop_match_arm_attachment(self) -> None:
        source = '''pub fn pick(x: u8) -> u8 {
    match x {
        0 => 10,
        //noprop: kernel ioctl fallback arm
        1 => 20,
        _ => 30,
    }
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertEqual(analysis.noprop_violations, ())
        self.assertNotIn(3, analysis.noprop_exempt_lines)
        self.assertIn(5, analysis.noprop_exempt_lines)
        self.assertNotIn(6, analysis.noprop_exempt_lines)

    def test_rejects_bare_empty_dangling_and_block_noprop(self) -> None:
        cases = [
            "pub fn a() {\n    let x = 1; //noprop\n}\n",
            "pub fn a() {\n    let x = 1; //noprop:\n}\n",
            "pub fn a() {\n    let x = 1; //noprop:   \n}\n",
            "pub fn a() {\n    let x = 1; //noprop: ---\n}\n",
            "pub fn a() {\n    let x = 1; //noprop missing colon\n}\n",
            "//noprop: detached from item\n\npub fn a() {}\n",
            "pub fn a() {}\n//noprop: at eof\n",
            "pub fn a() { /* noprop: block comment */ }\n",
        ]
        for idx, source in enumerate(cases):
            with self.subTest(case=idx):
                analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    analysis.noprop_violations,
                    f"expected noprop violation for case {idx}:\n{source}",
                )

    def test_nomutant_and_mutants_skip_rules(self) -> None:
        valid = '''//nomutant: untestable kernel EIO branch
#[mutants::skip]
pub fn ok1() {}

#[mutants::skip] //nomutant:replace equivalent on x86_64-linux
pub fn ok2() {}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", valid)
        self.assertEqual(analysis.mutant_violations, ())

        invalid_cases = [
            "pub fn a() {} //nomutant\n",
            "pub fn a() {} //nomutant:\n",
            "pub fn a() {} //nomutant:replace\n",
            "#[mutants::skip]\npub fn a() {}\n",
            "//nomutant: detached by blank line\n\n#[mutants::skip]\npub fn a() {}\n",
            "#[cfg_attr(test, mutants::skip)]\npub fn a() {}\n",
        ]
        for idx, source in enumerate(invalid_cases):
            with self.subTest(case=idx):
                res = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    res.mutant_violations,
                    f"expected mutant violation for case {idx}:\n{source}",
                )

    def test_mutants_toml_reason_enforcement(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            toml_path = pathlib.Path(tmp) / "mutants.toml"

            toml_path.write_text(
                '''
exclude_globs = [
    # Debug-only test seam.
    "crates/holo-sys/src/btrfs_fake.rs",
]
exclude_re = [
    "foo", # inline reason explaining equivalence
]
''',
                encoding="utf-8",
            )
            ok = gate.parse_mutants_toml(toml_path, display_path=".cargo/mutants.toml")
            self.assertEqual(ok.violations, ())
            self.assertEqual(ok.exclude_globs, ("crates/holo-sys/src/btrfs_fake.rs",))
            self.assertEqual(ok.exclude_re, ("foo",))

            toml_path.write_text(
                '''
exclude_globs = [
    "crates/a/src/unreasoned.rs",
]
exclude_re = [
    # Reason separated by blank line does not attach.

    "^crates/b/src/lib.rs:1:1: foo$",
    #
    "^crates/c/src/lib.rs:1:1: bar$",
]
''',
                encoding="utf-8",
            )
            bad = gate.parse_mutants_toml(toml_path, display_path=".cargo/mutants.toml")
            self.assertEqual(len(bad.violations), 3)
            self.assertTrue(all(v.startswith(".cargo/mutants.toml:") for v in bad.violations))


class TestPropertyInventoryAudit(unittest.TestCase):
    """Verify detection of unregistered, skipped, zero-case, and fake property tests."""

    def test_accepts_valid_proptest_blocks(self) -> None:
        source = '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        fn proptest_valid_one(x in 0u32..100) {
            assert!(x < 100);
        }
    }

    proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(64))]
        #[test]
        fn proptest_valid_two(flag in proptest::bool::ANY) {
            assert!(flag || !flag);
        }
    }
}
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        self.assertTrue(analysis.has_proptest)
        self.assertEqual(analysis.property_violations, ())

    def test_rejects_unregistered_ignored_empty_zero_cases_and_fake_proptests(self) -> None:
        cases = {
            "unprefixed": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        fn missing_prefix(x in 0u32..10) {
            assert!(x < 10);
        }
    }
}
''',
            "ignored_inside": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        #[ignore = "slow"]
        fn proptest_skipped(x in 0u32..10) {
            assert!(x < 10);
        }
    }
}
''',
            "cfg_attr_ignore": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        #[cfg_attr(unix, ignore)]
        fn proptest_skipped_cfg(x in 0u32..10) {
            assert!(x < 10);
        }
    }
}
''',
            "empty_params": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #[test]
        fn proptest_no_inputs() {
            assert!(true);
        }
    }
}
''',
            "zero_cases": '''#[cfg(test)]
mod tests {
    proptest::proptest! {
        #![proptest_config(ProptestConfig::with_cases(0))]
        #[test]
        fn proptest_zero(x in 0u32..10) {
            assert!(x < 10);
        }
    }
}
''',
            "fake_unit_test_with_prefix": '''#[cfg(test)]
mod tests {
    #[test]
    fn proptest_fake() {
        assert_eq!(1 + 1, 2);
    }
}
''',
            "compiled_out_proptest": '''#[cfg(test)]
mod tests {
    #[cfg(any())]
    proptest::proptest! {
        #[test]
        fn proptest_disabled(x in 0u32..10) {
            assert!(x < 10);
        }
    }
}
''',
        }
        for name, source in cases.items():
            with self.subTest(case=name):
                analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
                self.assertTrue(
                    analysis.property_violations,
                    f"expected property violation for `{name}`",
                )


class TestDiffCoverageAndGraph(unittest.TestCase):
    """Verify diff parsing, LLVM segment reconstruction, generic detection, and fallback graph."""

    def test_parse_unified_diff_added_lines(self) -> None:
        diff = '''diff --git a/crates/holo-http/src/lib.rs b/crates/holo-http/src/lib.rs
index 111..222 100644
--- a/crates/holo-http/src/lib.rs
+++ b/crates/holo-http/src/lib.rs
@@ -10,0 +11,3 @@ pub fn foo() {
+    let a = 1;
+    let b = 2;
+    a + b
@@ -20,2 +23,0 @@ pub fn bar() {
-    old1();
-    old2();
@@ -30 +31 @@ pub fn baz() {
-    1
+    2
diff --git a/crates/holo-http/src/deleted.rs b/crates/holo-http/src/deleted.rs
deleted file mode 100644
--- a/crates/holo-http/src/deleted.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-fn gone() {}
'''
        parsed = gate.parse_unified_diff_added_lines(diff)
        self.assertEqual(parsed, {"crates/holo-http/src/lib.rs": {11, 12, 13, 31}})

    def test_compute_line_coverage_from_segments(self) -> None:
        segments = [
            # Line 10 covered with 256, line 11 gap (unmapped), line 12 uncovered (0).
            [10, 5, 256, True, True, False],
            [10, 40, 0, True, True, False],  # e.g. `?` branch on same line
            [10, 41, 0, False, False, False],
            [11, 1, 0, True, False, True],  # gap region -> unmapped
            [12, 5, 0, True, True, False],
            [12, 30, 0, False, False, False],
            # Multi-line active region across lines 20..22 with count 5.
            [20, 1, 5, True, True, False],
            [22, 2, 0, False, False, False],
        ]
        counts = gate.compute_line_coverage_from_segments(segments)
        self.assertEqual(counts[10], 256)
        self.assertNotIn(11, counts)
        self.assertEqual(counts[12], 0)
        self.assertEqual(counts[20], 5)
        self.assertEqual(counts[21], 5)
        self.assertEqual(counts[22], 5)

    def test_find_uncovered_lines_catches_zero_and_uninstantiated_generic_fn(self) -> None:
        source = '''pub struct Data {
    pub value: u32,
}

pub fn concrete(x: u32) -> u32 {
    if x == 0 {
        return 1;
    }
    x + 1
}

pub fn uncalled_generic<T>(x: T) -> T {
    x
}

pub fn single_line_generic<T>(x: T) -> T { x }
'''
        analysis = gate.analyze_rust_file("crates/demo/src/lib.rs", source)
        # Concrete function: line 6 hit (10), line 7 missed (0), line 9 hit (10).
        # Generic functions: zero LLVM segments because never instantiated.
        line_counts = {5: 10, 6: 10, 7: 0, 9: 10}
        uncovered = gate.find_uncovered_lines(
            candidate_lines=[1, 2, 6, 7, 9, 13, 16],
            analysis=analysis,
            line_counts=line_counts,
        )
        uncovered_lines = [ln for ln, _ in uncovered]
        # Struct fields (1, 2) and hit lines (6, 9) are not flagged.
        # Uncovered line 7 and uninstantiated generic bodies 13 and 16 ARE flagged.
        self.assertEqual(uncovered_lines, [7, 13, 16])

    def test_reverse_dependencies_finds_transitive_consumers(self) -> None:
        deps = {
            "holo-sys": set(),
            "holo-docker-core": {"holo-sys"},
            "holo-docker": {"holo-docker-core"},
            "holo-http": set(),
            "holo": {"holo-docker", "holo-http"},
        }
        self.assertEqual(
            gate.compute_reverse_dependencies(deps, ["holo-sys"]),
            ["holo", "holo-docker", "holo-docker-core"],
        )
        self.assertEqual(
            gate.compute_reverse_dependencies(deps, ["holo-http"]),
            ["holo"],
        )


class TestRepositoryAndPrePushHook(unittest.TestCase):
    """Integration checks on the real repository policy and `.githooks/pre-push`."""

    def test_repository_audit_passes_cleanly(self) -> None:
        _, _, violations = gate.audit_all_policies(REPO_ROOT)
        self.assertEqual(violations, [])
        self.assertEqual(gate.audit_mutant_policies(REPO_ROOT), [])

    def test_pre_push_hook_skips_delete_only_pushes(self) -> None:
        self.assertTrue(PRE_PUSH_HOOK.is_file())
        self.assertTrue(os.access(PRE_PUSH_HOOK, os.X_OK))
        zero = "0" * 40
        res = subprocess.run(
            [str(PRE_PUSH_HOOK), "origin", "https://example.com/repo.git"],
            cwd=REPO_ROOT,
            input=f"(delete) {zero} refs/heads/old-branch {'a' * 40}\n",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stderr)

    def test_pre_push_hook_runs_gate_on_non_delete_push(self) -> None:
        env = os.environ.copy()
        env["PROPTEST_DIFF_BASE"] = "refs/heads/definitely-missing-base-ref"
        res = subprocess.run(
            [str(PRE_PUSH_HOOK), "origin", "https://example.com/repo.git"],
            cwd=REPO_ROOT,
            env=env,
            input=f"refs/heads/topic {'1' * 40} refs/heads/topic {'0' * 40}\n",
            text=True,
            capture_output=True,
            check=False,
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("definitely-missing-base-ref", res.stderr)

    def test_collect_diff_lines_rejects_untracked_rs_and_tracks_changes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            repo = pathlib.Path(tmp)
            git_env = {
                **os.environ,
                "GIT_CONFIG_GLOBAL": os.devnull,
                "GIT_CONFIG_NOSYSTEM": "1",
                "GIT_AUTHOR_NAME": "Test",
                "GIT_AUTHOR_EMAIL": "test@example.com",
                "GIT_COMMITTER_NAME": "Test",
                "GIT_COMMITTER_EMAIL": "test@example.com",
            }
            subprocess.run(["git", "init", "-b", "main"], cwd=repo, env=git_env, check=True, capture_output=True)
            src = repo / "crates" / "demo" / "src"
            src.mkdir(parents=True)
            lib_rs = src / "lib.rs"
            lib_rs.write_text("pub fn a() -> u32 {\n    1\n}\n", encoding="utf-8")
            subprocess.run(["git", "add", "."], cwd=repo, env=git_env, check=True, capture_output=True)
            subprocess.run(
                ["git", "-c", "commit.gpgsign=false", "commit", "-m", "init"],
                cwd=repo,
                env=git_env,
                check=True,
                capture_output=True,
            )
            subprocess.run(["git", "checkout", "-b", "feat"], cwd=repo, env=git_env, check=True, capture_output=True)

            # Untracked `.rs` file must fail loudly instead of being silently skipped.
            untracked = src / "extra.rs"
            untracked.write_text("pub fn b() -> u32 { 2 }\n", encoding="utf-8")
            with self.assertRaisesRegex(RuntimeError, "untracked Rust source files"):
                gate.collect_diff_lines(repo, "main")
            untracked.unlink()

            # Tracked edit reports exact modified line number.
            lib_rs.write_text("pub fn a() -> u32 {\n    42\n}\n", encoding="utf-8")
            diff = gate.collect_diff_lines(repo, "main")
            self.assertEqual(diff, {"crates/demo/src/lib.rs": {2}})

    def test_format_uncovered_report_includes_file_line_and_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            target = root / "crates" / "demo" / "src" / "lib.rs"
            target.parent.mkdir(parents=True)
            target.write_text("pub fn f() -> u32 {\n    99\n}\n", encoding="utf-8")
            report = gate.format_uncovered_report(
                root,
                {"crates/demo/src/lib.rs": [(2, "not executed by any property test")]},
                ["demo"],
                ["holo"],
            )
            self.assertIn("crates/demo/src/lib.rs:2:", report)
            self.assertIn("99", report)
            self.assertIn("Pass 1 (owning crate proptests): demo", report)
            self.assertIn("Pass 2 (consuming crate fallback): holo", report)
            self.assertIn("//noprop: <reason>", report)


if __name__ == "__main__":
    unittest.main()
