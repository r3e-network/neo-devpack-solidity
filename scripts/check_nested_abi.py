#!/usr/bin/env python3
"""Measure which ABI layouts an opaque Yul CALL can actually decode.

Covers the README "Future work" item:

    Expand runtime selector resolution, arbitrary calldata handling,
    nested ABI layouts and batch payments.

`forwarded::supported` rejects a declared method whose inputs it cannot
type, and the run-time dispatch then fails closed for that selector. The
probe therefore does not ask whether a contract compiles — it asks which
layouts reach the callee. Each target method records what it received, so
"failed closed" and "dispatched with wrong data" are distinguishable.
"""

import argparse
import base64
import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_pool_callbacks import create_chain  # noqa: E402
from check_self_delegate import (  # noqa: E402
    call,
    dynamic_array_tail,
    hash160_bytes,
    static_array_tail,
    word,
    word_address,
)

FIXTURES = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
SOURCE = FIXTURES / "NestedAbiProbe.sol"


def byte_array_arg(payload: bytes) -> dict:
    return {"type": "ByteArray", "value": base64.b64encode(payload).decode()}


def integer_arg(value: int) -> dict:
    return {"type": "Integer", "value": str(value)}


def hash160_arg(hex_address: str) -> dict:
    return {"type": "Hash160", "value": hex_address}


def array_arg(values) -> dict:
    return {"type": "Array", "value": [integer_arg(v) for v in values]}


def bytes_array_arg(payloads) -> dict:
    return {"type": "Array", "value": [byte_array_arg(p) for p in payloads]}


def struct_array_arg(pairs, display: bytes) -> dict:
    return {
        "type": "Array",
        "value": [
            {"type": "Array", "value": [integer_arg(a), hash160_arg("0x" + display.hex())]}
            for a in pairs
        ],
    }


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "nested-abi.neo-invoke.json"

    def deploy(self, compiler, name):
        prefix = self.work / name
        self.run(compiler, SOURCE, "--contract", name, "--nef-source", f"{name}.sol",
                 "--format", "deploy", "-o", prefix)
        address = self.xp("contract", "hash", prefix.with_suffix(".nef"), "node1")
        self.xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex"))
        return address

    def _write(self, contract, operation, args):
        self.request.write_text(
            json.dumps(dict(contract=contract, operation=operation, args=args)),
            encoding="utf-8",
        )

    def read(self, contract, operation, args=()):
        self._write(contract, operation, list(args))
        log = json.loads(self.xp("contract", "invoke", "-r", "-j", self.request, "node1"))
        if log["state"] != "HALT":
            raise ValueError(f"{operation}{args} faulted: {log}")
        return log["stack"]

    def integer(self, contract, operation, args=()):
        stack = self.read(contract, operation, args)
        if len(stack) != 1 or stack[0]["type"] != "Integer":
            raise ValueError(f"{operation}{args} returned {stack}")
        return int(stack[0]["value"])

    def commit(self, contract, operation, args=()):
        self._write(contract, operation, list(args))
        tx = json.loads(self.xp("contract", "invoke", "-j", self.request, "node1"))
        log = json.loads(self.xp("show", "transaction", tx))["application-log"]["executions"][0]
        if log["vmstate"] != "HALT":
            raise ValueError(f"{operation}{args} faulted: {log.get('exception', '')}")
        return log.get("stack", [])


def pair(item):
    """Decode a `(bool success, uint256 size)` ABI tuple from one stack item."""
    value = item["value"]
    if item["type"] in ("ByteString", "ByteArray"):
        raw = base64.b64decode(value)
    else:
        raw = bytes.fromhex(value.removeprefix("0x"))
    if len(raw) != 64:
        raise ValueError(f"expected a two-word tuple, got {item}")
    return int.from_bytes(raw[:32], "big") != 0, int.from_bytes(raw[32:], "big")


def outcome(stack):
    if len(stack) != 1:
        raise ValueError(f"expected one ABI-encoded tuple, got {stack}")
    return pair(stack[0])


def check(compiler, work, run, xp):
    chain = Harness(work, run, xp)
    target = chain.deploy(compiler, "NestedAbiTarget")
    probe = chain.deploy(compiler, "NestedAbiProbe")
    display = bytes.fromhex(target.removeprefix("0x"))

    def bytes_value(contract, operation):
        stack = chain.read(contract, operation)
        item = stack[0]
        raw = item["value"]
        if item["type"] in ("ByteString", "ByteArray"):
            return base64.b64decode(raw)
        return bytes.fromhex(raw.removeprefix("0x"))

    def hash_value(contract, operation):
        stack = chain.read(contract, operation)
        item = stack[0]
        raw = item["value"]
        if item["type"] in ("ByteString", "ByteArray"):
            return base64.b64decode(raw).hex()
        return raw.lower().removeprefix("0x")

    rows = {}

    # Baseline: what the callee records when it is called DIRECTLY, with no
    # forwarding in between. Comparing against this avoids asserting a byte
    # order of our own — the forwarded path must simply agree with a plain
    # invocation of the same method.
    chain.commit(target, "flat", [integer_arg(7), hash160_arg(target)])
    direct_last_to = hash_value(target, "lastTo")
    # A struct parameter travels as a single Neo Array, so the direct call
    # passes one array argument, not two scalars.
    chain.commit(
        target,
        "dynStruct",
        [{"type": "Array", "value": [integer_arg(13), byte_array_arg(b"abcd")]}],
    )
    direct_blob = bytes_value(target, "lastBlob").hex()

    def record(layout, operation, args, expect_dispatch):
        """Run one layout and report what actually happened."""
        before = chain.integer(target, "total")
        ok, size = outcome(chain.commit(probe, operation, args))
        after = chain.integer(target, "total")
        rows[layout] = dict(
            dispatched=ok,
            returndata=size,
            calleeReached=after != before,
            expectedDispatch=expect_dispatch,
            totalBefore=before,
            totalAfter=after,
            lastTo=hash_value(target, "lastTo"),
            lastCount=chain.integer(target, "lastCount"),
            lastBlob=bytes_value(target, "lastBlob").hex(),
        )
        return ok, size, after

    def expect(layout, *, total, last_to=None, count=None, blob=None):
        """A dispatch that reached the callee can still carry wrong data."""
        row = rows[layout]
        if row["totalAfter"] != total:
            raise ValueError(f"{layout}: total is {row['totalAfter']}, expected {total}")
        if last_to is not None and row["lastTo"] != last_to:
            raise ValueError(f"{layout}: lastTo is {row['lastTo']}, expected {last_to}")
        if count is not None and row["lastCount"] != count:
            raise ValueError(f"{layout}: lastCount is {row['lastCount']}, expected {count}")
        if blob is not None and row["lastBlob"] != blob:
            raise ValueError(f"{layout}: lastBlob is {row['lastBlob']}, expected {blob}")

    # 1. The flat baseline must dispatch: it is the shape already pinned by
    #    scripts/check_yul_payload_call.py.
    ok, size, after = record(
        "flat", "fFlat",
        [hash160_arg(target), integer_arg(7), hash160_arg(target)],
        expect_dispatch=True,
    )
    if not ok or size != 32 or after != 7:
        raise ValueError(f"the flat baseline did not dispatch: {rows['flat']}")
    expect("flat", total=7, last_to=direct_last_to)

    # 2. A single static struct. `forwarded_type` builds a flat Struct for a
    #    static tuple, so this is the shape that should already work.
    ok, size, after = record(
        "staticStruct", "fStaticStruct",
        [hash160_arg(target), integer_arg(11), hash160_arg(target)],
        expect_dispatch=True,
    )
    expect("staticStruct", total=11, last_to=direct_last_to)

    # 3. A struct nested inside a struct: the head is a flat run of words, so
    #    decoding it needs recursion the current type mapper refuses.
    ok, size, after = record(
        "nestedStruct", "fNestedStruct",
        [hash160_arg(target), integer_arg(3), hash160_arg(target), integer_arg(5)],
        expect_dispatch=True,
    )
    expect("nestedStruct", total=8, last_to=direct_last_to)

    # 4. A struct with a dynamic member: head holds an offset, tail holds bytes.
    ok, size, after = record(
        "dynStruct", "fDynStruct",
        [hash160_arg(target), integer_arg(13), byte_array_arg(b"abcd")],
        expect_dispatch=True,
    )
    expect("dynStruct", total=13, blob=direct_blob)

    # 5. `uint256[]`: a length word followed by element words.
    ok, size, after = record(
        "array", "fArr",
        [hash160_arg(target), array_arg([1, 2, 3])],
        expect_dispatch=True,
    )
    # `arr` accumulates onto whatever `total` held before the call.
    expect("array", total=rows["array"]["totalBefore"] + 6, count=3)

    # 6. An array of static structs.
    ok, size, after = record(
        "structArray", "fStructArr",
        [hash160_arg(target), struct_array_arg([4, 5], display)],
        expect_dispatch=True,
    )
    expect("structArray", total=rows["structArray"]["totalBefore"] + 9, count=2)

    # 7. `bytes[]`: a length word, element offsets and element data.
    ok, size, after = record(
        "bytesArray", "fBytesArr",
        [hash160_arg(target), bytes_array_arg([b"ab", b"cde"])],
        expect_dispatch=True,
    )
    expect("bytesArray", total=rows["bytesArray"]["totalBefore"] + 5, count=2)

    return dict(
        probe="NestedAbiProbe",
        target="NestedAbiTarget",
        layouts=rows,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    with tempfile.TemporaryDirectory(prefix="neo-solc-nested-abi-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        result = check(compiler, work, run, xp)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    raise SystemExit(main())
