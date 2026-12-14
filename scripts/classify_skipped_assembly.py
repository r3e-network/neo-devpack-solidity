#!/usr/bin/env python3
"""Report which Yul construct blocks each skipped assembly block.

`check_famous_dependencies.py` pins how many entry/function pairs degrade to a
no-op. This script answers the follow-up question — *why* — by recompiling each
affected entry and reading the construct the compiler names in its no-op
warning. The classification is therefore generated from compiler output rather
than written by hand.
"""

import argparse
import json
import re
import subprocess
import sys
import tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NOOP = re.compile(
    r"inline assembly block compiled as no-op in '([^']+)'.*?"
    r"The first unsupported construct is `([^`]+)`"
)
ALSO = re.compile(r"The block also uses ((?:`[a-z0-9]+`(?:, )?)+)")

# Constructs that cannot be lowered on Neo N3 regardless of compiler effort.
# The reason is a property of the target chain, not a gap in the lowering.
PRINCIPLED = {
    "delegatecall": "Neo N3 has no caller-storage execution model; a foreign "
                    "implementation cannot run against this contract's storage.",
    "callcode": "Neo N3 has no caller-storage execution model.",
    "create": "Neo N3 deploys a NEF plus manifest, not EVM init code.",
    "create2": "Neo N3 deploys a NEF plus manifest, not EVM init code, so an "
               "init-code hash has no on-chain meaning.",
}

# A call-like builtin whose payload this contract never encodes with
# abi.encodeCall fails closed: the forwarding plan is empty, so no selector
# can be dispatched. This is a deliberate security property, not a gap.
OPAQUE = {"call", "staticcall"}


def classify(head: str, watched: list[str]) -> str:
    names = {head.split()[-1].split(".")[-1]} | set(watched)
    if names & set(PRINCIPLED):
        return "principled"
    if names & OPAQUE:
        return "no-referenced-frame"
    return "lowering-gap"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("cache", type=Path, help="Directory containing node_modules")
    parser.add_argument("--scan", type=Path, required=True,
                        help="JSON from check_famous_dependencies.py")
    parser.add_argument("--jobs", type=int, default=4)
    opts = parser.parse_args()

    scan = json.loads(opts.scan.read_text(encoding="utf-8"))
    entries = sorted(scan["skippedAssemblyFunctions"])
    modules = opts.cache.resolve() / "node_modules"
    roots = [modules, modules / "@uniswap/v4-core/lib", modules / "@uniswap/v4-periphery/lib"]

    def check(name: str):
        # Each entry needs its own output prefix: the pool runs several
        # compilations at once and they would otherwise write the same files.
        with tempfile.TemporaryDirectory(prefix="neo-classify-") as work:
            cmd = [str(opts.compiler.resolve()), str(modules / name), "-I", str(modules),
                   *(arg for path in roots[1:] for arg in ("-I", str(path))),
                   "-O2", "-o", str(Path(work) / "contract")]
            try:
                run = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8",
                                     errors="replace", timeout=180)
            except subprocess.TimeoutExpired:
                return name, [("<timeout>", "", [])]
        found = []
        for line in run.stderr.splitlines():
            match = NOOP.search(line)
            if not match:
                continue
            also = re.findall(r"`([a-z0-9]+)`", ALSO.search(line).group(1)) if ALSO.search(line) else []
            row = (match.group(1), match.group(2), also)
            if row not in found:
                found.append(row)
        return name, sorted(found)

    with ThreadPoolExecutor(max_workers=opts.jobs) as pool:
        results = dict(pool.map(check, entries))

    rows, kinds = [], Counter()
    for name in entries:
        for function, construct, also in results.get(name, []):
            kind = classify(construct, also)
            kinds[kind] += 1
            rows.append({"entry": name, "function": function, "construct": construct,
                         "alsoUses": also, "kind": kind})

    print(json.dumps({
        "entries": len(entries),
        "blocks": len(rows),
        "byKind": dict(kinds),
        "principledConstructs": PRINCIPLED,
        "blocks_detail": rows,
    }, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
