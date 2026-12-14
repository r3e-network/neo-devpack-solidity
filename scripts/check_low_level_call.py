#!/usr/bin/env python3
"""Compare `address.call` / `address.staticcall` against solc 0.8.30.

Two things are measured for each target shape:

  * the `(bool, bytes)` wrapping — does a reverting callee yield ok=false and
    a successful one ok=true?
  * the returndata bytes — are they the callee's ABI-encoded return value
    (and, on revert, its Error(string) payload)?

The second is where a silent divergence would hide: a payload that decodes
without complaint but carries the wrong value, or Neo serialization where ABI
words belong. The baseline comes from scripts/abi_ref/call.js, which deploys
both contracts into a real EVM state manager and lets the inner CALL route
itself — `runCode` alone cannot express a cross-contract call.
"""

import argparse
import base64
import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_pool_callbacks import create_chain  # noqa: E402

FIXTURES = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
SOURCE = FIXTURES / "LowLevelCallProbe.sol"

SOLC_PATH = Path(__file__).resolve().parent / "abi_ref/call.json"
if not SOLC_PATH.exists():
    raise SystemExit(f"missing solc baseline {SOLC_PATH}; run: node scripts/abi_ref/call.js")
SOLC = json.loads(SOLC_PATH.read_text(encoding="utf-8"))

# operation -> extra arguments beyond the target address
CASES = {
    "cFlat": [{"type": "Integer", "value": "5"}],
    "cBool": [],
    "cAddr": [],
    "cBytes": [],
    "cString": [],
    "cArr": [],
    "cStruct": [],
    "cTwo": [],
    "cNothing": [],
    "cRevert": [],
    "cRevertEmpty": [],
    "cStaticFlat": [{"type": "Integer", "value": "5"}],
    "cStaticStruct": [],
    "cStaticRevert": [],
}


def hash160_arg(hex_address: str) -> dict:
    return {"type": "Hash160", "value": hex_address}


def raw_bytes(item) -> bytes:
    value = item["value"]
    if item["type"] in ("ByteString", "ByteArray"):
        return base64.b64decode(value)
    return bytes.fromhex(value.removeprefix("0x"))


def decode_bool_bytes(stack):
    """The probe returns a `(bool, bytes)` tuple as a two-element Neo Array."""
    if len(stack) != 1:
        raise ValueError(f"expected one tuple item, got {stack}")
    item = stack[0]
    if item["type"] != "Array":
        # Some lowerings hand back the ABI-encoded tuple directly.
        raw = raw_bytes(item)
        if len(raw) < 64:
            raise ValueError(f"unexpected tuple shape: {item}")
        ok = int.from_bytes(raw[:32], "big") != 0
        off = int.from_bytes(raw[32:64], "big")
        length = int.from_bytes(raw[off:off + 32], "big")
        return ok, raw[off + 32:off + 32 + length]
    values = item["value"]
    if len(values) != 2:
        raise ValueError(f"expected a 2-element tuple, got {values}")
    ok = values[0]["value"] in (True, "true", 1, "1")
    return ok, raw_bytes(values[1])


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "low-level-call.neo-invoke.json"

    def deploy(self, compiler, name):
        prefix = self.work / name
        self.run(compiler, SOURCE, "--contract", name, "--nef-source", f"{name}.sol",
                 "--format", "deploy", "-o", prefix)
        address = self.xp("contract", "hash", prefix.with_suffix(".nef"), "node1")
        self.xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex"))
        return address

    def read(self, contract, operation, args):
        self.request.write_text(
            json.dumps(dict(contract=contract, operation=operation, args=args)),
            encoding="utf-8",
        )
        log = json.loads(self.xp("contract", "invoke", "-r", "-j", self.request, "node1"))
        if log["state"] != "HALT":
            return None, log
        return log["stack"], log


def check(compiler, work, run, xp):
    chain = Harness(work, run, xp)
    target = chain.deploy(compiler, "LowLevelCallTarget")
    probe = chain.deploy(compiler, "LowLevelCallProbe")

    rows = {}
    mismatches = []
    for operation, extra in CASES.items():
        expected = SOLC[operation]
        stack, log = chain.read(probe, operation, [hash160_arg(target), *extra])
        if stack is None:
            rows[operation] = dict(faulted=True, state=log.get("state"),
                                   exception=str(log.get("exception", ""))[:200])
            mismatches.append(operation)
            continue
        try:
            ok, data = decode_bool_bytes(stack)
        except ValueError as exc:
            rows[operation] = dict(faulted=True, state="DECODE", exception=str(exc)[:200])
            mismatches.append(operation)
            continue
        produced = data.hex()
        want = expected.get("data", "")
        match = (ok == expected.get("ok")) and (produced == want)
        rows[operation] = dict(
            faulted=False, ok=ok, produced=produced, solcOk=expected.get("ok"),
            solc=want, match=match, producedLen=len(data), solcLen=len(want) // 2,
        )
        if not match:
            mismatches.append(operation)

    return dict(target="LowLevelCallTarget", probe="LowLevelCallProbe",
                rows=rows, mismatches=mismatches)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    with tempfile.TemporaryDirectory(prefix="neo-solc-low-level-call-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        result = check(compiler, work, run, xp)

    for operation, row in result["rows"].items():
        if row.get("faulted"):
            print(f"FAULT {operation:16} {row['state']} {row['exception'][:90]}")
            continue
        status = "OK  " if row["match"] else "DIFF"
        print(f"{status} {operation:16} ok={str(row['ok']):5} solcOk={str(row['solcOk']):5} "
              f"ours={row['producedLen']:4} solc={row['solcLen']:4}")
        if not row["match"]:
            print(f"       ours: {row['produced'][:120]}")
            print(f"       solc: {row['solc'][:120]}")
    print()
    if result["mismatches"]:
        print(f"MISMATCHES: {result['mismatches']}")
        return 1
    print(f"all {len(result['rows'])} probes match solc 0.8.30")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
