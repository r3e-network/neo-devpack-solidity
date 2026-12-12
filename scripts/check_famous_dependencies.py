#!/usr/bin/env python3
"""Verify and compile the vendored entry points with their npm import trees."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import posixpath
import re
import shutil
import subprocess
import tarfile
import tempfile

from check_openzeppelin_compat import (
    MAX_NEF_BYTES, MAX_TRANSACTION_BYTES, MAX_TRANSACTION_SCRIPT_BYTES, probe, skipped_delta,
)

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT / "third_party/famous-contracts/sources"
PACKAGES = json.loads(Path(__file__).with_name("famous-sources.lock.json").read_text(encoding="utf-8"))
IMPORT = re.compile(r"""^\s*import\s+[^;]*?['"]([^'"]+\.sol)['"]""", re.MULTILINE)


def prepare(cache):
    """Fetch versioned tarballs without lifecycle scripts. Extract Solidity sources only."""
    npm = shutil.which("npm.cmd") or shutil.which("npm")
    if not npm:
        raise SystemExit("npm is required for --prepare")
    cache.mkdir(exist_ok=True, parents=True)
    modules = cache / "node_modules"
    if modules.exists():
        raise SystemExit(f"Choose a fresh cache for --prepare. {modules} already exists")
    with tempfile.TemporaryDirectory(dir=cache) as stage:
        for alias, lock in PACKAGES.items():
            archive = cache / lock["archive"]
            if not archive.exists():
                subprocess.run([npm, "pack", "--ignore-scripts", "--silent", lock["package"]],
                               cwd=cache, check=True, stdout=subprocess.DEVNULL)
            if hashlib.sha256(archive.read_bytes()).hexdigest() != lock["sha256"]:
                raise SystemExit(f"Package checksum mismatch for {archive}")
            dest = Path(stage) / alias
            with tarfile.open(archive, "r:gz") as tar:
                for entry in tar:
                    if not entry.isfile() or not entry.name.endswith(".sol"):
                        continue
                    if not entry.name.startswith("package/"):
                        raise SystemExit(f"Unexpected source path {entry.name}")
                    output = dest / entry.name[len("package/"):]
                    if not output.resolve().is_relative_to(dest.resolve()):
                        raise SystemExit(f"Invalid source path {entry.name}")
                    output.parent.mkdir(parents=True, exist_ok=True)
                    with tar.extractfile(entry) as src, output.open("xb") as dst:
                        shutil.copyfileobj(src, dst)
        # Move only our own staging tree into an unused directory in this cache.
        modules.mkdir()
        for item in Path(stage).iterdir():
            item.rename(modules / item.name)


def validate(roots, entries):
    """Match entry content across Git line endings and check transitive import paths."""
    for name in entries:
        file = roots[0] / name
        if not file.is_file() or file.read_text(encoding="utf-8") != (VENDOR / name).read_text(encoding="utf-8"):
            raise SystemExit(f"Missing or changed upstream source {name}")
    todo = entries.copy()
    seen = set()
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        file = next((base / name for base in roots if (base / name).is_file()), None)
        if not file:
            raise SystemExit(f"Unresolved import {name}")
        for dep in IMPORT.findall(file.read_text(encoding="utf-8")):
            if dep.startswith("."):
                dep = posixpath.normpath(posixpath.join(posixpath.dirname(name), dep))
            todo.append(dep)
    return len(seen)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("cache", type=Path, help="Directory containing node_modules and pinned tarballs")
    parser.add_argument("--prepare", action="store_true", help="Populate a fresh cache from npm")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--callt", action="store_true", help="Compile using Neo method tokens")
    parser.add_argument("--min-passed", type=int, default=0)
    parser.add_argument("--fail-on-runtime-trap", action="store_true",
                        help="Reject entries with an unresolved overload trap")
    parser.add_argument("--min-nef-fit", type=int, default=0,
                        help="Minimum named artifacts within the Neo VM item size limit")
    parser.add_argument("--min-tx-fit", type=int, default=0,
                        help="Minimum NEFs smaller than the transaction limit, before deployment overhead")
    parser.add_argument("--min-script-fit", type=int, default=0,
                        help="Minimum direct deployment scripts within 65535 bytes before constructor data")
    parser.add_argument("--baseline", type=Path, help="Fail if any passing baseline entry stops compiling")
    parser.add_argument("--max-skipped-assembly", type=int,
                        help="Maximum entries with one or more assembly blocks compiled as a no-op")
    parser.add_argument("--max-skipped-functions", type=int,
                        help="Maximum distinct (entry, function name) pairs with skipped assembly")
    parser.add_argument("--fail-on-new-skipped-assembly", action="store_true",
                        help="Fail if a common entry starts skipping a previously supported function")
    opts = parser.parse_args()
    if opts.fail_on_new_skipped_assembly and not opts.baseline:
        parser.error("--fail-on-new-skipped-assembly requires --baseline")
    if opts.prepare:
        prepare(opts.cache)
    modules = opts.cache.resolve() / "node_modules"
    roots = [modules, modules / "@uniswap/v4-core/lib", modules / "@uniswap/v4-periphery/lib"]
    entries = sorted(path.relative_to(VENDOR).as_posix() for path in VENDOR.rglob("*.sol"))
    if not entries:
        raise SystemExit("No vendored entries found")
    source_count = validate(roots, entries)

    def check(compiler, name):
        warnings, skipped, artifacts = set(), set(), {}
        error = probe(compiler.resolve(), modules, modules / name, warnings, skipped,
                      includes=roots[1:], artifacts=artifacts, callt=opts.callt)
        # Each pinned entry declares a contract with the file stem as its
        # name. Compiling only an imported base cannot satisfy this check.
        target = Path(name).stem
        if not error and target not in artifacts:
            error = f"missing NEF and manifest for {target}"
        return name, error, sorted(warnings), sorted(skipped), artifacts.get(target)

    def scan(compiler):
        failures, diagnostics, skipped_functions, artifacts = {}, {}, {}, {}
        with ThreadPoolExecutor(max_workers=opts.jobs) as pool:
            for name, error, warnings, skipped, artifact in pool.map(lambda item: check(compiler, item), entries):
                if error:
                    failures[name] = error
                else:
                    artifacts[name] = artifact
                if warnings:
                    diagnostics[name] = warnings
                if skipped:
                    skipped_functions[name] = skipped
        return {"total": len(entries), "passed": len(entries) - len(failures), "sources": source_count,
                "callt": opts.callt,
                "withinNefLimit": sum(a["nefBytes"] <= MAX_NEF_BYTES for a in artifacts.values()),
                "belowTransactionLimit": sum(a["nefBytes"] < MAX_TRANSACTION_BYTES for a in artifacts.values()),
                "withinDeploymentScriptLimit": sum(
                    a["deploymentScriptBytes"] <= MAX_TRANSACTION_SCRIPT_BYTES for a in artifacts.values()
                ),
                "skippedAssemblyEntries": sum("skippedAssembly" in ws for ws in diagnostics.values()),
                "lowLevelTrapEntries": sum("lowLevelTrap" in ws for ws in diagnostics.values()),
                "artifacts": artifacts, "failed": failures, "warnings": diagnostics,
                "skippedAssemblyFunctionCount": sum(map(len, skipped_functions.values())),
                "skippedAssemblyFunctions": skipped_functions}

    result = scan(opts.compiler)
    if opts.baseline:
        baseline = scan(opts.baseline)
        before = set(baseline["failed"])
        after = set(result["failed"])
        common = baseline["artifacts"].keys() & result["artifacts"].keys()
        old = baseline["skippedAssemblyFunctions"]
        new = result["skippedAssemblyFunctions"]
        result.update(baselinePassed=baseline["passed"], gained=sorted(before - after),
                      newSkippedAssemblyFunctions=skipped_delta(old, new, common),
                      resolvedSkippedAssemblyFunctions=skipped_delta(new, old, common),
                      regressed=sorted(after - before))
    print(json.dumps(result, indent=2))
    trap = any("runtimeTrap" in warnings for warnings in result["warnings"].values())
    return int(result["passed"] < opts.min_passed or bool(result.get("regressed"))
               or result["withinNefLimit"] < opts.min_nef_fit
               or result["withinDeploymentScriptLimit"] < opts.min_script_fit
               or result["belowTransactionLimit"] < opts.min_tx_fit
               or (opts.max_skipped_assembly is not None
                   and result["skippedAssemblyEntries"] > opts.max_skipped_assembly)
               or (opts.max_skipped_functions is not None
                   and result["skippedAssemblyFunctionCount"] > opts.max_skipped_functions)
               or (opts.fail_on_new_skipped_assembly and bool(result["newSkippedAssemblyFunctions"]))
               or (opts.fail_on_runtime_trap and trap))


if __name__ == "__main__":
    raise SystemExit(main())
