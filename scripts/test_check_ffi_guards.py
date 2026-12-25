#!/usr/bin/env python3
"""Unit tests for scripts/check_ffi_guards.py."""

from __future__ import annotations

import os
import sys
import unittest

SCRIPTS_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, SCRIPTS_DIR)

import check_ffi_guards as audit  # noqa: E402


class CheckFfiGuardsTests(unittest.TestCase):
    def test_discovers_all_nine_workspace_crates(self) -> None:
        crates = audit.discover_workspace_crates()
        expected = {
            "sunrise-abi",
            "sunrise-app",
            "sunrise-core",
            "sunrise-css",
            "sunrise-data",
            "sunrise-gpui",
            "sunrise-hooks",
            "sunrise-launcher",
            "sunrise-runtime",
        }
        self.assertTrue(expected.issubset(set(crates)), f"missing crates: {expected - set(crates)}")

    def test_matches_all_extern_abi_forms(self) -> None:
        src = """
        pub unsafe extern "C" fn abi_c() -> i32 {
            sunrise_abi::ffi_guard!("abi_c", 1, fallback => 0)
        }
        pub unsafe extern "system" fn abi_system() -> i32 {
            sunrise_abi::ffi_guard!("abi_system", 1, fallback => 0)
        }
        pub unsafe extern "win64" fn abi_win64() -> i32 { 1 }
        pub unsafe extern "stdcall" fn abi_stdcall() -> i32 { 1 }
        pub unsafe extern "fastcall" fn abi_fastcall() -> i32 { 1 }
        pub unsafe extern "C-unwind" fn abi_c_unwind() -> i32 { 1 }
        pub unsafe extern "system-unwind" fn abi_system_unwind() -> i32 { 1 }
        pub unsafe extern fn abi_bare() -> i32 { 1 }
        """
        findings = audit.audit_source("test-crate", "crates/test-crate/src/lib.rs", src)
        by_name = {f.name: f for f in findings}
        self.assertEqual(
            set(by_name.keys()),
            {
                "abi_c",
                "abi_system",
                "abi_win64",
                "abi_stdcall",
                "abi_fastcall",
                "abi_c_unwind",
                "abi_system_unwind",
                "abi_bare",
            },
        )
        self.assertTrue(by_name["abi_c"].guarded)
        self.assertTrue(by_name["abi_system"].guarded)
        for name in (
            "abi_win64",
            "abi_stdcall",
            "abi_fastcall",
            "abi_c_unwind",
            "abi_system_unwind",
            "abi_bare",
        ):
            self.assertFalse(by_name[name].guarded, f"{name} should be flagged as unguarded")

    def test_rejects_statements_before_after_or_beside_ffi_guard(self) -> None:
        src = """
        unsafe extern "C" fn stmt_before() -> i32 {
            let x = may_panic();
            sunrise_abi::ffi_guard!("stmt_before", x, fallback => 0)
        }

        unsafe extern "C" fn stmt_after() -> i32 {
            let res = sunrise_abi::ffi_guard!("stmt_after", 1, fallback => 0);
            res
        }

        unsafe extern "C" fn trailing_stmt_after_guard() -> i32 {
            sunrise_abi::ffi_guard!("trailing", (), fallback => ());
            post_call()
        }

        unsafe extern "C" fn beside_in_if(flag: bool) -> i32 {
            if flag {
                sunrise_abi::ffi_guard!("beside_in_if", 1, fallback => 0)
            } else {
                0
            }
        }

        unsafe extern "C" fn beside_binary_expr() -> i32 {
            sunrise_abi::ffi_guard!("beside_binary_expr", 1, fallback => 0) + 1
        }

        unsafe extern "C" fn two_guards_in_sequence() {
            sunrise_abi::ffi_guard!("first", (), fallback => ());
            sunrise_abi::ffi_guard!("second", (), fallback => ());
        }

        unsafe extern "C" fn guard_only_in_comment() -> i32 {
            // sunrise_abi::ffi_guard!("fake", 1, fallback => 0)
            1
        }

        unsafe extern "C" fn guard_only_in_string() -> &'static str {
            "sunrise_abi::ffi_guard!(\\"fake\\", 1, fallback => 0)"
        }
        """
        findings = audit.audit_source("test-crate", "crates/test-crate/src/lib.rs", src)
        self.assertEqual(len(findings), 8)
        for f in findings:
            self.assertFalse(f.guarded, f"{f.name} must not pass whole-body guard verification")

    def test_accepts_fully_guarded_forms_and_ignores_comments(self) -> None:
        src = """
        pub unsafe extern "C" fn with_done_slot<const N: usize>(x: i32) -> i32 {
            // leading comment
            sunrise_abi::ffi_guard!(
                "with_done_slot",
                |done| {
                    done.set(Some(x));
                    x
                },
                fallback => done.get().unwrap_or(0)
            )
            /* trailing comment */
        }

        pub unsafe extern "system" fn unit_with_semicolon() {
            ffi_guard!("unit_with_semicolon", {}, fallback => ());
        }

        pub unsafe extern "C" fn leading_colon_path() -> i32 {
            ::sunrise_abi::ffi_guard!("leading_colon_path", 42, fallback => 0)
        }
        """
        findings = audit.audit_source("test-crate", "crates/test-crate/src/lib.rs", src)
        self.assertEqual(len(findings), 3)
        for f in findings:
            self.assertTrue(f.guarded, f"{f.name} should be accepted: {f.reason}")

    def test_excludes_cfg_test_and_non_body_declarations(self) -> None:
        src = """
        type FnPtr = unsafe extern "system" fn(usize) -> i32;

        unsafe extern "C" {
            fn foreign_decl(x: i32) -> i32;
        }

        #[cfg(test)]
        mod tests {
            unsafe extern "C" fn test_stub() -> i32 { 42 }
        }
        """
        findings = audit.audit_source("test-crate", "crates/test-crate/src/lib.rs", src)
        self.assertEqual(findings, [])


if __name__ == "__main__":
    unittest.main()
