#!/usr/bin/env python3
"""Cargo metadata & import-boundary gate for Desmo's zero-solver checker boundary.

Verifies two invariants:
1. `src/quotient.rs` (the pure finite-lowering / quotient checker) imports only
   pure Rust std collections and pure crate modules (no `smt`, `store`, `rusqlite`,
   `std::fs`, `std::process`, or `std::net`).
2. `cargo metadata` non-dev dependency closure of `invariant-kernel` contains zero
   external SMT solvers, async runtimes, HTTP clients, or property/test frameworks
   (`z3`, `cvc5`, `tokio`, `reqwest`, `proptest`, `hegeltest`, `tempfile`).
"""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
PURE_VERIFIER_FILES = [
    ROOT / "src" / "quotient.rs",
    ROOT / "src" / "trace_conformance.rs",
    ROOT / "src" / "crash_minplus.rs",
]

FORBIDDEN_QUOTIENT_PATTERNS = (
    r"\bcrate::smt\b",
    r"\bcrate::store\b",
    r"\brusqlite\b",
    r"\bstd::fs\b",
    r"\bstd::process\b",
    r"\bstd::net\b",
    r"\bstd::env\b",
)

FORBIDDEN_RUNTIME_CRATES = {
    "z3",
    "z3-sys",
    "cvc5",
    "tokio",
    "reqwest",
    "hyper",
    "proptest",
    "hegeltest",
    "tempfile",
    "trybuild",
}


def check_quotient_imports() -> list[str]:
    violations = []
    for path in PURE_VERIFIER_FILES:
        text = path.read_text(encoding="utf-8")
        rel = path.relative_to(ROOT)
        for pat in FORBIDDEN_QUOTIENT_PATTERNS:
            if re.search(pat, text):
                violations.append(f"{rel} matched forbidden boundary pattern: {pat}")
    return violations


def _load_cargo_metadata() -> tuple[dict | None, str | None]:
    proc = subprocess.run(
        ["cargo", "metadata", "--format-version=1", "--locked"],
        cwd=ROOT,
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return None, f"cargo metadata failed: {proc.stderr.strip()}"
    return json.loads(proc.stdout), None


def _is_runtime_dep(dep: dict) -> bool:
    kinds = {dk.get("kind") for dk in dep.get("dep_kinds", [])}
    return None in kinds or "build" in kinds or not kinds


def _walk_closure(nodes: dict, root_id: str) -> set[str]:
    visited: set[str] = set()
    stack = [root_id]
    while stack:
        cur = stack.pop()
        if cur in visited:
            continue
        visited.add(cur)
        for dep in nodes.get(cur, {}).get("deps", []):
            if _is_runtime_dep(dep):
                stack.append(dep["pkg"])
    return visited


def _forbidden_runtime_deps(packages: dict, visited: set[str]) -> list[str]:
    out = []
    for pkg_id in sorted(visited):
        name = packages[pkg_id]["name"]
        if name in FORBIDDEN_RUNTIME_CRATES:
            out.append(f"forbidden crate `{name}` in non-dev dependency closure")
    return out


def check_cargo_metadata() -> list[str]:
    meta, err = _load_cargo_metadata()
    if err or meta is None:
        return [err or "cargo metadata unavailable"]

    packages = {pkg["id"]: pkg for pkg in meta["packages"]}
    nodes = {node["id"]: node for node in meta.get("resolve", {}).get("nodes", [])}
    root_id = next(
        (pkg["id"] for pkg in meta["packages"] if pkg["name"] == "invariant-kernel"),
        None,
    )
    if not root_id:
        return ["invariant-kernel package not found in cargo metadata"]

    return _forbidden_runtime_deps(packages, _walk_closure(nodes, root_id))


def main() -> int:
    errors = []
    errors.extend(check_quotient_imports())
    errors.extend(check_cargo_metadata())
    if errors:
        for err in errors:
            print(f"FAIL: {err}", file=sys.stderr)
        return 1
    print("OK: zero-solver verifier boundary and dependency closure verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
