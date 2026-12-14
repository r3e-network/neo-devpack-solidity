#!/usr/bin/env python3
"""Verify the opaque Yul CALL lowering on a disposable Neo Express chain.

Covers the README "Future work" item:

    Expand runtime selector resolution, arbitrary calldata handling, ...

`payload_call` accepts `call(gas, to, value, add(data, 0x20), mload(data), 0, 0)`
where the receiver and the payload are Solidity parameters or locals, resolves
the selector at run time against the declared method table and returns false
with empty returndata for anything else. This replays the three accepted
shapes plus the failure paths that must stay closed.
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
    hash160_bytes,
    keccak256,
    word,
    word_address,
)

FIXTURES = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
SOURCE = FIXTURES / "YulPayloadCallProbe.sol"


def byte_array_arg(payload: bytes) -> dict:
    return {"type": "ByteArray", "value": base64.b64encode(payload).decode()}


def integer_arg(value: int) -> dict:
    return {"type": "Integer", "value": str(value)}


def hash160_arg(hex_address: str) -> dict:
    return {"type": "Hash160", "value": hex_address}


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "payload-call.neo-invoke.json"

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

    def simulate(self, contract, operation, args=()):
        self._write(contract, operation, list(args))
        log = json.loads(self.xp("contract", "invoke", "-r", "-j", self.request, "node1"))
        return log["state"], log.get("stack", []), log.get("exception", "")


def truthy(item) -> bool:
    return str(item["value"]).lower() in ("true", "1")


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
    target = chain.deploy(compiler, "PayloadTarget")
    probe = chain.deploy(compiler, "YulPayloadCallProbe")

    display = bytes.fromhex(target.removeprefix("0x"))
    transfer = call("transfer(address,uint256)", word_address(target), word(7))
    balance = call("balanceOf(address)", word_address(target))
    unknown = bytes.fromhex("ffffffff")

    # Baseline: how a *direct* top-level call stores an address argument. The
    # Yul path must agree with it rather than with the display order, so the
    # invariant is measured, not assumed.
    chain.commit(target, "transfer",
                 [hash160_arg(target), integer_arg(1)])
    baseline = hash160_bytes(chain.read(target, "lastTo")[0])
    chain.commit(target, "note", [integer_arg(0)])
    if chain.integer(target, "total") != 1:
        raise ValueError("the baseline direct call did not land")

    # 1. The explicit-gas shape dispatches and the callee writes storage.
    ok, size = outcome(chain.commit(probe, "callWithExactGas",
                                    [integer_arg(50000), hash160_arg(target), byte_array_arg(transfer)]))
    if not ok:
        raise ValueError("callWithExactGas did not dispatch a declared selector")
    if chain.integer(target, "total") != 8:
        raise ValueError(f"callee storage did not change: total={chain.integer(target, 'total')}")
    # A bool return encodes as one 32-byte ABI word.
    if size != 32:
        raise ValueError(f"returndata of a dispatched call was {size} bytes")
    stored = hash160_bytes(chain.read(target, "lastTo")[0])
    if stored != baseline:
        raise ValueError(
            f"the address argument disagrees with a direct call: "
            f"stored={stored.hex()} direct={baseline.hex()}"
        )

    # 2. The local-operand shape behaves identically at zero value.
    ok, size = outcome(chain.commit(probe, "execute",
                                    [hash160_arg(target), integer_arg(0), byte_array_arg(transfer)]))
    if not ok or size != 32:
        raise ValueError(f"execute did not dispatch: ok={ok} size={size}")
    if chain.integer(target, "total") != 15:
        raise ValueError(f"second dispatch lost its write: total={chain.integer(target, 'total')}")

    # 3. A nonzero value cannot be forwarded, so the call fails closed.
    before = chain.integer(target, "total")
    ok, size = outcome(chain.commit(probe, "execute",
                                    [hash160_arg(target), integer_arg(1), byte_array_arg(transfer)]))
    if ok:
        raise ValueError("a nonzero value was forwarded")
    if size != 0:
        raise ValueError(f"a rejected call left {size} bytes of returndata")
    if chain.integer(target, "total") != before:
        raise ValueError("a rejected call still reached the callee")

    # 4. The read-only shape dispatches without mutating anything.
    ok, size = outcome(chain.read(probe, "query", [hash160_arg(target), byte_array_arg(balance)]))
    if not ok or size != 32:
        raise ValueError(f"query did not dispatch: ok={ok} size={size}")
    if chain.integer(target, "total") != before:
        raise ValueError("a staticcall mutated the callee")

    # 5. An undeclared selector fails closed with empty returndata.
    for operation, args in (
        ("callWithExactGas", [integer_arg(50000), hash160_arg(target), byte_array_arg(unknown)]),
        ("execute", [hash160_arg(target), integer_arg(0), byte_array_arg(unknown)]),
        ("query", [hash160_arg(target), byte_array_arg(unknown)]),
    ):
        ok, size = outcome(chain.read(probe, operation, args))
        if ok or size != 0:
            raise ValueError(f"{operation} accepted an undeclared selector: ok={ok} size={size}")

    # 5b. A selector that is declared in the unit but never referenced by an
    #     `abi.encodeCall` frame must stay unreachable. Declaring an interface
    #     may not widen what a raw payload can call.
    unreferenced = call("note(uint256)", word(1))
    for operation, args in (
        ("callWithExactGas", [integer_arg(50000), hash160_arg(target), byte_array_arg(unreferenced)]),
        ("execute", [hash160_arg(target), integer_arg(0), byte_array_arg(unreferenced)]),
    ):
        ok, size = outcome(chain.read(probe, operation, args))
        if ok or size != 0:
            raise ValueError(f"{operation} reached an unreferenced selector: ok={ok} size={size}")
    if chain.integer(target, "total") != before:
        raise ValueError("an unreferenced selector still reached the callee")

    # 6. A payload shorter than a selector fails closed rather than faulting.
    for payload in (b"", bytes.fromhex("a9059c")):
        ok, size = outcome(chain.read(probe, "execute",
                                      [hash160_arg(target), integer_arg(0), byte_array_arg(payload)]))
        if ok or size != 0:
            raise ValueError(f"a truncated payload was dispatched: {payload.hex()}")

    # 7. A frame that is missing an argument word fails closed.
    truncated = call("transfer(address,uint256)", word_address(target))
    ok, size = outcome(chain.read(probe, "execute",
                                  [hash160_arg(target), integer_arg(0), byte_array_arg(truncated)]))
    if ok or size != 0:
        raise ValueError(f"a truncated argument frame was dispatched: ok={ok} size={size}")

    # 8. An address with non-zero padding is rejected, not silently truncated.
    padded = call("transfer(address,uint256)", bytes.fromhex("ff" * 12) + display, word(1))
    ok, size = outcome(chain.read(probe, "execute",
                                  [hash160_arg(target), integer_arg(0), byte_array_arg(padded)]))
    if ok or size != 0:
        raise ValueError(f"an over-wide address was accepted: ok={ok} size={size}")

    return dict(
        probe="YulPayloadCallProbe",
        target="PayloadTarget",
        parameterShapeDispatched=True,
        localShapeDispatched=True,
        staticShapeDispatched=True,
        nonzeroValueRejected=True,
        unknownSelectorRejected=True,
        unreferencedSelectorRejected=True,
        truncatedFrameRejected=True,
        paddedAddressRejected=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    with tempfile.TemporaryDirectory(prefix="neo-solc-payload-call-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        result = check(compiler, work, run, xp)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    raise SystemExit(main())
