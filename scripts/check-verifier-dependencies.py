#!/usr/bin/env python3
"""Zero-solver, minimal-TCB dependency-closure gate for `desmo-contract` and `desmo-verify`."""

from __future__ import annotations

import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent

PURE_CRATE_DIRS = [
    ROOT / "crates" / "desmo-contract" / "src",
    ROOT / "crates" / "desmo-verify" / "src",
]

FORBIDDEN_SOURCE_PATTERNS = [
    r"\bstd::fs\b",
    r"\bstd::process\b",
    r"\bstd::net\b",
    r"\brusqlite\b",
    r"\buuid\b",
    r"\bz3\b",
    r"\bcvc5\b",
    r"\bsmt\b",
]

ALLOWED_TCB_CRATES = {
    "desmo-contract",
    "desmo-verify",
    "serde",
    "serde_core",
    "serde_derive",
    "serde_json",
    "sha2",
    "digest",
    "block-buffer",
    "crypto-common",
    "generic-array",
    "typenum",
    "cpufeatures",
    "cfg-if",
    "itoa",
    "ryu",
    "zmij",
    "memchr",
    "proc-macro2",
    "quote",
    "syn",
    "unicode-ident",
    "version_check",
    "libc",
}

FORBIDDEN_RUNTIME_CRATES = {
    "z3",
    "z3-sys",
    "cvc5",
    "reqwest",
    "tokio",
    "hyper",
    "proptest",
    "hegeltest",
}


def check_pure_sources() -> list[str]:
    violations = []
    for src_dir in PURE_CRATE_DIRS:
        for path in sorted(src_dir.glob("*.rs")):
            text = path.read_text(encoding="utf-8")
            rel = path.relative_to(ROOT)
            for pat in FORBIDDEN_SOURCE_PATTERNS:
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


def _check_tcb_allowlist(packages: dict, nodes: dict, crate_name: str, root_id: str) -> list[str]:
    violations = []
    for pkg_id in sorted(_walk_closure(nodes, root_id)):
        name = packages[pkg_id]["name"]
        if name not in ALLOWED_TCB_CRATES:
            violations.append(f"`{crate_name}` closure includes non-allowlisted crate `{name}`")
    return violations


def _check_forbidden_runtime(packages: dict, nodes: dict, root_id: str) -> list[str]:
    return [
        f"forbidden crate `{packages[pkg_id]['name']}` in invariant-kernel non-dev closure"
        for pkg_id in sorted(_walk_closure(nodes, root_id))
        if packages[pkg_id]["name"] in FORBIDDEN_RUNTIME_CRATES
    ]


def check_cargo_metadata() -> list[str]:
    meta, err = _load_cargo_metadata()
    if err or meta is None:
        return [err or "cargo metadata unavailable"]

    packages = {pkg["id"]: pkg for pkg in meta["packages"]}
    nodes = {node["id"]: node for node in meta.get("resolve", {}).get("nodes", [])}
    by_name = {pkg["name"]: pkg["id"] for pkg in meta["packages"]}

    violations = []
    for tcb_crate in ("desmo-contract", "desmo-verify"):
        pkg_id = by_name.get(tcb_crate)
        if not pkg_id:
            violations.append(f"`{tcb_crate}` not found in cargo metadata")
        else:
            violations.extend(_check_tcb_allowlist(packages, nodes, tcb_crate, pkg_id))

    ik_id = by_name.get("invariant-kernel")
    if not ik_id:
        violations.append("`invariant-kernel` not found in cargo metadata")
    else:
        violations.extend(_check_forbidden_runtime(packages, nodes, ik_id))
    return violations


def main() -> int:
    errors = check_pure_sources() + check_cargo_metadata()
    if errors:
        for err in errors:
            print(f"FAIL: {err}", file=sys.stderr)
        return 1
    print("OK: desmo-contract & desmo-verify TCB allowlist and zero-solver boundary verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
