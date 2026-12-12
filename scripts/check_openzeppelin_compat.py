#!/usr/bin/env python3
"""Compile every source in an installed OpenZeppelin pair without rewriting it."""

import argparse
import hashlib
import json
import re
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


# NefFile.Deserialize uses ExecutionEngineLimits.Default.MaxItemSize.
MAX_NEF_BYTES = 2 * 65535
MAX_TRANSACTION_BYTES = 102400
MAX_TRANSACTION_SCRIPT_BYTES = 65535


def push_size(n):
    return n + (2 if n <= 255 else 3 if n <= 65535 else 5)


def deployment_script_size(nef, manifest):
    """ContractManagement.deploy(nef, manifest), before constructor data."""
    text = json.dumps(manifest, ensure_ascii=False, separators=(",", ":")).encode()
    # PUSH2, PACK, PUSH15, PUSHDATA1(deploy), PUSHDATA1(hash), SYSCALL
    return push_size(len(nef)) + push_size(len(text)) + 38


def script_size(data):
    """Read NEF3 framing independently of the compiler and validate structural integrity."""
    position = 0

    def take(size):
        nonlocal position
        if position + size > len(data) - 4:
            raise ValueError("truncated NEF")
        position += size
        return data[position - size:position]

    def length(maximum):
        n = take(1)[0]
        if n >= 253:
            n = int.from_bytes(take({253: 2, 254: 4, 255: 8}[n]), "little")
        if n > maximum:
            raise ValueError(f"NEF length {n} exceeds {maximum}")
        return n

    if take(4) != b"NEF3":
        raise ValueError("bad NEF magic")
    digest = hashlib.sha256(hashlib.sha256(data[:-4]).digest()).digest()
    if digest[:4] != data[-4:]:
        raise ValueError("bad NEF checksum")
    take(64).rstrip(bytes(1)).decode("utf-8")
    take(length(256)).decode("utf-8")
    if take(1) != bytes(1):
        raise ValueError("bad reserved byte before tokens")
    for _ in range(length(128)):
        take(20)
        method = take(length(32)).decode("utf-8")
        take(2)
        if method.startswith("_") or take(1)[0] > 1 or take(1)[0] > 15:
            raise ValueError(f"invalid method token for {method}")
    if take(2) != bytes(2):
        raise ValueError("bad reserved bytes before script")
    size = length(len(data))
    if size == 0 or position + size != len(data) - 4:
        raise ValueError("empty or inconsistent script length")
    return size


def probe(compiler, modules, source, warnings, skipped, *, includes=(), artifacts=None, callt=False):
    with tempfile.TemporaryDirectory(prefix="neo-oz-") as work:
        prefix = Path(work) / "contract"
        try:
            run = subprocess.run(
                [compiler, source, "-I", modules,
                 *(["--callt"] if callt else []),
                 *(arg for path in includes for arg in ("-I", path)), "-O2", "-o", prefix],
                capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
            )
        except subprocess.TimeoutExpired:
            return "compiler timed out"
        if run.returncode:
            lines = run.stderr.splitlines()
            return next((s for s in lines if s.startswith("error")), f"exit {run.returncode}: {run.stderr[:300]}")
        for category, message in (
            ("skippedAssembly", "inline assembly block compiled as no-op"),
            ("runtimeTrap", "emitting runtime trap"),
            ("lowLevelTrap", "emitted a runtime trap"),
            ("unavailableCall", "CALL has no declared ABI selectors"),
        ):
            if message in run.stderr:
                warnings.add(category)
        skipped.update(re.findall(r"inline assembly block compiled as no-op in '([^']+)'", run.stderr))
        files = list(prefix.parent.glob("*.nef"))
        if not files:
            return "missing NEF"
        for nef in files:
            try:
                data = nef.read_bytes()
                size = script_size(data)
                manifest = json.loads(nef.with_suffix(".manifest.json").read_text(encoding="utf-8"))
                if artifacts is not None:
                    # The NEF source header can vary between installations.
                    # Compare executable bytes independently of the header.
                    artifacts[manifest["name"]] = {
                        "nefBytes": len(data),
                        "deploymentScriptBytes": deployment_script_size(data, manifest),
                        "scriptBytes": size,
                        "scriptSha256": hashlib.sha256(data[-4 - size:-4]).hexdigest(),
                    }
                methods = manifest["abi"]["methods"]
                if not isinstance(methods, list):
                    return f"invalid ABI for {nef.name}"
                for method in methods:
                    offset = method["offset"]
                    if type(offset) is not int or not 0 <= offset < size:
                        return f"invalid offset {offset} for {method['name']} in {nef.name}"
            except (OSError, ValueError, KeyError, TypeError) as exc:
                return f"invalid artifact for {nef.name}: {exc}"
        return None


def skipped_delta(before, after, common):
    """Compare named skips only where both compilers emitted valid artifacts."""
    changes = {}
    for entry in sorted(common & after.keys()):
        added = sorted(set(after[entry]) - set(before.get(entry, [])))
        if added:
            changes[entry] = added
    return changes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("node_modules", type=Path)
    parser.add_argument("--baseline", type=Path, help="also compile with this binary and fail on regressions")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--fail-on-runtime-trap", action="store_true",
                        help="fail if any overload is compiled to a runtime trap")
    parser.add_argument("--fail-on-skipped-assembly", action="store_true",
                        help="fail if any assembly block is skipped, including in dependencies")
    parser.add_argument("--fail-on-new-skipped-assembly", action="store_true",
                        help="with --baseline, reject newly skipped entries or functions on shared successful inputs")
    args = parser.parse_args()
    if args.fail_on_new_skipped_assembly and not args.baseline:
        parser.error("--fail-on-new-skipped-assembly requires --baseline")
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    modules = args.node_modules.resolve()
    sources = []
    versions = {}
    for package in ("contracts", "contracts-upgradeable"):
        root = modules / "@openzeppelin" / package
        versions[package] = json.loads((root / "package.json").read_text(encoding="utf-8"))["version"]
        files = sorted(root.rglob("*.sol"))
        if not files:
            parser.error(f"no Solidity sources in {root}")
        sources.extend(files)

    def sweep(binary):
        compiler = binary.resolve(strict=True)
        warnings = {src: set() for src in sources}
        skipped = {src: set() for src in sources}
        with ThreadPoolExecutor(max_workers=args.jobs) as pool:
            results = pool.map(lambda src: probe(compiler, modules, src, warnings[src], skipped[src]), sources)
            failed = {s.relative_to(modules).as_posix(): err for s, err in zip(sources, results) if err}
        flagged = {
            category: [s.relative_to(modules).as_posix() for s in sources if category in warnings[s]]
            for category in ("skippedAssembly", "runtimeTrap", "lowLevelTrap", "unavailableCall")
        }
        functions = {s.relative_to(modules).as_posix(): sorted(skipped[s]) for s in sources if skipped[s]}
        return failed, flagged, functions

    failed, warnings, functions = sweep(args.compiler)
    report = dict(versions=versions, total=len(sources), passed=len(sources) - len(failed),
                  failed=failed, warnings=warnings, skippedAssemblyFunctions=functions)
    if args.baseline:
        old, old_warnings, old_functions = sweep(args.baseline)
        common = {s.relative_to(modules).as_posix() for s in sources} - old.keys() - failed.keys()
        before = set(old_warnings["skippedAssembly"]) & common
        after = set(warnings["skippedAssembly"]) & common
        report.update(baselinePassed=len(sources) - len(old), gained=sorted(old.keys() - failed.keys()),
                      regressed=sorted(failed.keys() - old.keys()),
                      resolvedSkippedAssembly=sorted(before - after),
                      newSkippedAssembly=sorted(after - before),
                      resolvedSkippedAssemblyFunctions=skipped_delta(functions, old_functions, common),
                      newSkippedAssemblyFunctions=skipped_delta(old_functions, functions, common))
    print(json.dumps(report, indent=2))
    return int(bool(report.get("regressed", failed))
               or (args.fail_on_new_skipped_assembly and
                   bool(report["newSkippedAssembly"] or report["newSkippedAssemblyFunctions"]))
               or (args.fail_on_runtime_trap and bool(warnings["runtimeTrap"]))
               or (args.fail_on_skipped_assembly and bool(warnings["skippedAssembly"])))


if __name__ == "__main__":
    raise SystemExit(main())
