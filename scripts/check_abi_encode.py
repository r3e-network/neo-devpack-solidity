#!/usr/bin/env python3
"""Compare `abi.encode` output against solc 0.8.30, layout by layout.

The support matrix used to say dynamic payloads "need Neo-Express validation".
This harness IS that validation: each probe method returns the encoded bytes,
and they are compared byte-for-byte with solc's own output for the same call
(captured by scripts/abi_ref/enc.js running in @ethereumjs/evm).

A shape that compiles but returns different bytes is a silent ABI divergence —
the payload looks plausible, so nothing downstream rejects it early.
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
SOURCE = FIXTURES / "AbiEncodeProbe.sol"

# solc 0.8.30 reference bytes, written by `node scripts/abi_ref/enc.js`.
# Read from disk — never hand-transcribe: an earlier version of
# check_selector_encode.py copied its baseline by hand and eight layouts were
# one byte off, which looked like eight compiler bugs.
SOLC_PATH = Path(__file__).resolve().parent / "abi_ref/enc.json"
if not SOLC_PATH.exists():
    raise SystemExit(f"missing solc baseline {SOLC_PATH}; run: node scripts/abi_ref/enc.js")
SOLC = json.loads(SOLC_PATH.read_text(encoding="utf-8"))


def integer_arg(value: int) -> dict:
    return {"type": "Integer", "value": str(value)}


def boolean_arg(value: bool) -> dict:
    return {"type": "Boolean", "value": value}


def hash160_arg(hex_address: str) -> dict:
    return {"type": "Hash160", "value": hex_address}


def byte_array_arg(payload: bytes) -> dict:
    return {"type": "ByteArray", "value": base64.b64encode(payload).decode()}


def array_arg(values) -> dict:
    return {"type": "Array", "value": [integer_arg(v) for v in values]}


def bytes_array_arg(payloads) -> dict:
    return {"type": "Array", "value": [byte_array_arg(p) for p in payloads]}


def nested_array_arg(rows) -> dict:
    return {"type": "Array", "value": [array_arg(r) for r in rows]}


def inner_arg(a: int, b: bool) -> dict:
    return {"type": "Array", "value": [integer_arg(a), boolean_arg(b)]}


def outer_arg(a: int, b: bool, c: int) -> dict:
    return {"type": "Array", "value": [inner_arg(a, b), integer_arg(c)]}


def dyn_arg(a: int, data: bytes) -> dict:
    return {"type": "Array", "value": [integer_arg(a), byte_array_arg(data)]}


def mixed_arg(a: int, s: bytes, b: int) -> dict:
    return {"type": "Array", "value": [integer_arg(a), byte_array_arg(s), integer_arg(b)]}


def struct_array_arg(structs) -> dict:
    return {"type": "Array", "value": list(structs)}


# Addresses are compared against whatever the chain reports, so the argument
# here only has to be a valid Hash160; the payload bytes are what we check.
ADDRESS = "0x" + "11" * 20

# operation -> arguments. Values mirror scripts/abi_ref/enc.js exactly.
CASES = {
    "encEmpty": [],
    "encFlat": [integer_arg(5)],
    "encScalars": [integer_arg(5), hash160_arg(ADDRESS), boolean_arg(True)],
    "encStaticStruct": [inner_arg(1, True)],
    "encNestedStruct": [outer_arg(1, True, 7)],
    "encDynStruct": [dyn_arg(1, b"abc")],
    "encMixed": [mixed_arg(1, b"hi", 9)],
    "encBytes": [byte_array_arg(b"hello")],
    "encString": [byte_array_arg(b"hi")],
    "encArr": [array_arg([1, 2, 3])],
    "encStructArr": [struct_array_arg([inner_arg(1, True), inner_arg(1, True)])],
    "encBytesArr": [bytes_array_arg([b"ab", b"cde"])],
    "encNestedArr": [nested_array_arg([[1, 2], [3]])],
    "encStringArr": [bytes_array_arg([b"ab", b"cde"])],
    "encMulti": [integer_arg(5), byte_array_arg(b"hi"), inner_arg(1, True)],
    "encTwoDynamic": [byte_array_arg(b"ab"), byte_array_arg(b"cde")],
    "encDynAndStatic": [byte_array_arg(b"ab"), integer_arg(9)],
    "encStructArrDyn": [struct_array_arg([dyn_arg(1, b"abc"), dyn_arg(1, b"abc")])],
    # Fixed-size arrays are STATIC ABI types: inline words, no offset, no
    # length prefix. `encArr` is the dynamic contrast for the same values.
    "encFixed2": [array_arg([1, 2])],
    "encFixedNested": [{"type": "Array", "value": [array_arg([1, 2]), array_arg([3, 4]), array_arg([5, 6])]}],
    "encFixedAndDynamic": [array_arg([1, 2]), byte_array_arg(b"hi")],
    "encFixedAndStatic": [array_arg([1, 2]), integer_arg(9)],
    "encFixedLocal": [],
    "encStructFixed": [],
    "encStructFixedNested": [],
    "encStructFixedMixed": [],
    "encStructFixedArr": [],
    "encStructFixedParam": [{"type": "Array", "value": [integer_arg(1), array_arg([2, 3])]}],
    "decStructFixed": [],
    "decStructFixedMixed": [],
    "encStructFixedList": [],
}


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "abi-encode.neo-invoke.json"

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
    probe = chain.deploy(compiler, "AbiEncodeProbe")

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

    return dict(probe="AbiEncodeProbe", rows=rows, mismatches=mismatches)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    with tempfile.TemporaryDirectory(prefix="neo-solc-abi-encode-") as tmp:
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
