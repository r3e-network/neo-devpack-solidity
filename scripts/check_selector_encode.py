#!/usr/bin/env python3
"""Compare abi.encodeWithSelector / encodeWithSignature output against solc.

The compiler warns that these builtins are "approximated". This harness
measures what that approximation actually produces: each probe method returns
the encoded calldata, and the bytes are compared with solc 0.8.30's output for
the same call (captured by target/abi-ref/sel.js running in @ethereumjs/evm).

A shape that compiles but returns different bytes is a silent ABI divergence —
the worst kind, because the payload looks plausible.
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
SOURCE = FIXTURES / "SelectorEncodeProbe.sol"


def integer_arg(value: int) -> dict:
    return {"type": "Integer", "value": str(value)}


def byte_array_arg(payload: bytes) -> dict:
    return {"type": "ByteArray", "value": base64.b64encode(payload).decode()}


def array_arg(values) -> dict:
    return {"type": "Array", "value": [integer_arg(v) for v in values]}


def bytes_array_arg(payloads) -> dict:
    return {"type": "Array", "value": [byte_array_arg(p) for p in payloads]}


def inner_arg(a: int, b: bool) -> dict:
    return {"type": "Array", "value": [integer_arg(a), {"type": "Boolean", "value": b}]}


def outer_arg(a: int, b: bool, c: int) -> dict:
    return {"type": "Array", "value": [inner_arg(a, b), integer_arg(c)]}


def dyn_arg(a: int, data: bytes) -> dict:
    return {"type": "Array", "value": [integer_arg(a), byte_array_arg(data)]}


def mixed_arg(a: int, s: bytes, b: int) -> dict:
    return {"type": "Array", "value": [integer_arg(a), byte_array_arg(s), integer_arg(b)]}


def struct_array_arg(pairs) -> dict:
    return {"type": "Array", "value": [inner_arg(a, b) for a, b in pairs]}


# solc 0.8.30 reference bytes, written by `node scripts/abi_ref/sel.js`
# (which compiles scripts/abi_ref/Sel.sol in solc and runs it in
# @ethereumjs/evm). Read from disk — never hand-transcribe these: an earlier
# version of this script copied them by hand and eight layouts were one byte
# off, which looked like eight compiler bugs.
SOLC_PATH = Path(__file__).resolve().parent / "abi_ref/sel.json"
if not SOLC_PATH.exists():
    raise SystemExit(f"missing solc baseline {SOLC_PATH}; run: node scripts/abi_ref/sel.js")
SOLC = json.loads(SOLC_PATH.read_text(encoding="utf-8"))

# operation -> arguments. Values mirror target/abi-ref/sel.js exactly.
CASES = {
    "selFlat": [integer_arg(5)],
    "selStaticStruct": [inner_arg(1, True)],
    "selNestedStruct": [outer_arg(1, True, 7)],
    "selDynStruct": [dyn_arg(1, b"abc")],
    "selMixed": [mixed_arg(1, b"hi", 9)],
    "selArr": [array_arg([1, 2, 3])],
    "selStructArr": [struct_array_arg([(1, True), (1, True)])],
    "selBytesArr": [bytes_array_arg([b"ab", b"cde"])],
    "selBytes": [byte_array_arg(b"hello")],
    "selMulti": [integer_arg(5), byte_array_arg(b"hi"), inner_arg(1, True)],
    "sigNestedStruct": [outer_arg(1, True, 7)],
    "sigDynStruct": [dyn_arg(1, b"abc")],
    "sigStructArr": [struct_array_arg([(1, True), (1, True)])],
    "sigBytesArr": [bytes_array_arg([b"ab", b"cde"])],
    "sigMulti": [integer_arg(5), byte_array_arg(b"hi"), inner_arg(1, True)],
}


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "selector-encode.neo-invoke.json"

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
            raise ValueError(f"{operation} faulted: {log}")
        return log["stack"]


def raw_bytes(item) -> bytes:
    value = item["value"]
    if item["type"] in ("ByteString", "ByteArray"):
        return base64.b64decode(value)
    return bytes.fromhex(value.removeprefix("0x"))


def check(compiler, work, run, xp):
    chain = Harness(work, run, xp)
    probe = chain.deploy(compiler, "SelectorEncodeProbe")

    rows = {}
    mismatches = []
    for operation, args in CASES.items():
        stack = chain.read(probe, operation, args)
        if len(stack) != 1:
            raise ValueError(f"{operation} returned {len(stack)} items: {stack}")
        produced = raw_bytes(stack[0]).hex()
        expected = SOLC[operation]
        match = produced == expected
        rows[operation] = dict(
            produced=produced,
            solc=expected,
            match=match,
            producedLen=len(produced) // 2,
            solcLen=len(expected) // 2,
        )
        if not match:
            mismatches.append(operation)

    return dict(probe="SelectorEncodeProbe", rows=rows, mismatches=mismatches)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    with tempfile.TemporaryDirectory(prefix="neo-solc-selector-encode-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        result = check(compiler, work, run, xp)

    for operation, row in result["rows"].items():
        status = "OK  " if row["match"] else "DIFF"
        print(f"{status} {operation:18} ours={row['producedLen']:4} solc={row['solcLen']:4}")
        if not row["match"]:
            print(f"       ours: {row['produced']}")
            print(f"       solc: {row['solc']}")
    print()
    if result["mismatches"]:
        print(f"MISMATCHES: {result['mismatches']}")
        return 1
    print(f"all {len(result['rows'])} layouts match solc 0.8.30")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
