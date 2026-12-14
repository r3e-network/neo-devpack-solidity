#!/usr/bin/env python3
"""Verify the self-delegating `delegatecall` lowering on disposable Neo Express chains.

Covers the README "Future work" item:

    Support self-delegating batches such as OpenZeppelin `Multicall` and
    Uniswap `Multicall_v4` with caller identity, storage and failure
    semantics verified on Neo N3.

Two probes are replayed:

* `SelfDelegateProbe.sol` — a self-contained harness with an explicit
  `address(this).delegatecall(data[i])` loop plus an opaque-target helper.
* `OzMulticallProbe.sol` — upstream OpenZeppelin `Multicall`, unchanged
  (skipped when `--oz-root` is not supplied).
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


# ---------------------------------------------------------------------------
# Keccak-256 (pure Python — no third-party dependency is available here)
# ---------------------------------------------------------------------------

_RC = [
    0x0000000000000001, 0x0000000000008082, 0x800000000000808A, 0x8000000080008000,
    0x000000000000808B, 0x0000000080000001, 0x8000000080008081, 0x8000000000008009,
    0x000000000000008A, 0x0000000000000088, 0x0000000080008009, 0x000000008000000A,
    0x000000008000808B, 0x800000000000008B, 0x8000000000008089, 0x8000000000008003,
    0x8000000000008002, 0x8000000000000080, 0x000000000000800A, 0x800000008000000A,
    0x8000000080008081, 0x8000000000008080, 0x0000000080000001, 0x8000000080008008,
]
_ROT = [
    [0, 36, 3, 41, 18],
    [1, 44, 10, 45, 2],
    [62, 6, 43, 15, 61],
    [28, 55, 25, 21, 56],
    [27, 20, 39, 8, 14],
]
_MASK = (1 << 64) - 1


def _rol(value, shift):
    return ((value << shift) | (value >> (64 - shift))) & _MASK


def _keccak_f(state):
    for rnd in range(24):
        c = [state[x][0] ^ state[x][1] ^ state[x][2] ^ state[x][3] ^ state[x][4] for x in range(5)]
        d = [c[(x - 1) % 5] ^ _rol(c[(x + 1) % 5], 1) for x in range(5)]
        for x in range(5):
            for y in range(5):
                state[x][y] ^= d[x]
        b = [[0] * 5 for _ in range(5)]
        for x in range(5):
            for y in range(5):
                b[y][(2 * x + 3 * y) % 5] = _rol(state[x][y], _ROT[x][y])
        for x in range(5):
            for y in range(5):
                state[x][y] = b[x][y] ^ ((~b[(x + 1) % 5][y]) & _MASK & b[(x + 2) % 5][y])
        state[0][0] ^= _RC[rnd]
    return state


def keccak256(data: bytes) -> bytes:
    rate = 136  # 1088 bits, Keccak-256
    state = [[0] * 5 for _ in range(5)]
    padded = bytearray(data)
    padded.append(0x01)
    while len(padded) % rate != 0:
        padded.append(0x00)
    padded[-1] |= 0x80
    for offset in range(0, len(padded), rate):
        block = padded[offset:offset + rate]
        for i in range(rate // 8):
            lane = int.from_bytes(block[i * 8:(i + 1) * 8], "little")
            state[i % 5][i // 5] ^= lane
        state = _keccak_f(state)
    out = bytearray()
    while len(out) < 32:
        for i in range(rate // 8):
            out.extend(state[i % 5][i // 5].to_bytes(8, "little"))
            if len(out) >= 32:
                break
        if len(out) < 32:
            state = _keccak_f(state)
    return bytes(out[:32])


def selector(signature: str) -> bytes:
    return keccak256(signature.encode())[:4]


# ---------------------------------------------------------------------------
# ABI helpers
# ---------------------------------------------------------------------------

def word(n: int) -> bytes:
    return n.to_bytes(32, "big")


def call(signature: str, *words: bytes) -> bytes:
    return selector(signature) + b"".join(words)


def word_address(hex_address: str) -> bytes:
    return bytes(12) + bytes.fromhex(hex_address.removeprefix("0x"))


def static_array_tail(values) -> bytes:
    """ABI tail of a `T[]` with static elements: a length word, then one word each."""
    return word(len(values)) + b"".join(word(v) for v in values)


def dynamic_array_tail(payloads) -> bytes:
    """ABI tail of a `bytes[]` / `string[]`: length, element offsets, element data.

    An array is a length word followed by a tuple of its elements, so an
    element offset is measured from the ELEMENT HEAD AREA — one word past the
    length word. Measured against solc 0.8.30: `bytes[]` of two payloads
    encodes `length || 64 || 128 || ...`, with the first payload at
    `base + 64`, i.e. offsets start at `32 * count`, not `32 + 32 * count`.
    """
    count = len(payloads)
    offsets, data = [], b""
    for payload in payloads:
        offsets.append(32 * count + len(data))
        padded = (len(payload) + 31) // 32 * 32
        data += word(len(payload)) + payload + b"\x00" * (padded - len(payload))
    return word(count) + b"".join(word(o) for o in offsets) + data


def byte_array_arg(payload: bytes) -> dict:
    return {"type": "ByteArray", "value": base64.b64encode(payload).decode()}


def bytes_array_arg(payloads) -> dict:
    return {"type": "Array", "value": [byte_array_arg(p) for p in payloads]}


# ---------------------------------------------------------------------------
# Chain harness
# ---------------------------------------------------------------------------

class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "self-delegate.neo-invoke.json"

    def deploy(self, compiler, source, name, extra=()):
        prefix = self.work / name
        self.run(compiler, source, *extra, "--contract", name, "--format", "deploy", "-o", prefix)
        address = self.xp("contract", "hash", prefix.with_suffix(".nef"), "node1")
        self.xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex"))
        return address

    def _write(self, contract, operation, args):
        self.request.write_text(
            json.dumps(dict(contract=contract, operation=operation, args=args)),
            encoding="utf-8",
        )

    def read(self, contract, operation, args=()):
        """Simulate (`-r`) and return the single Integer / ByteArray result."""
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
        """Send a real transaction; returns `(vmstate, stack, exception)`."""
        self._write(contract, operation, list(args))
        tx = json.loads(self.xp("contract", "invoke", "-j", self.request, "node1"))
        log = json.loads(self.xp("show", "transaction", tx))["application-log"]["executions"][0]
        return log["vmstate"], log.get("stack", []), log.get("exception", "")

    def simulate(self, contract, operation, args=()):
        """Invoke for results only.

        Neo N3 refuses to relay a faulting script, so `commit` can never observe
        a FAULT. Abort semantics are asserted here instead, and the storage
        rollback that follows an aborted batch is asserted through the committed
        `tryBatch` transaction below.
        """
        self._write(contract, operation, list(args))
        log = json.loads(self.xp("contract", "invoke", "-r", "-j", self.request, "node1"))
        return log["state"], log.get("stack", []), log.get("exception", "")


def hash160_bytes(item) -> bytes:
    """Decode an `address` stack item regardless of how Neo Express spells it."""
    value = item["value"]
    if item["type"] == "ByteArray":
        return base64.b64decode(value)
    try:
        return bytes.fromhex(value.removeprefix("0x"))
    except ValueError:
        return base64.b64decode(value)


# ---------------------------------------------------------------------------
# Probe A — self-contained harness
# ---------------------------------------------------------------------------

def check_self_contained(compiler, work, run, xp):
    chain = Harness(work, run, xp)
    source = FIXTURES / "SelfDelegateProbe.sol"
    deployed = []

    def fresh(label):
        """Deploy an isolated instance so each scenario asserts absolute values."""
        address = chain.deploy(compiler, source, "SelfDelegateProbe", ("--nef-source", f"{label}.sol"))
        deployed.append(address)
        if len(set(deployed)) != len(deployed):
            raise ValueError(f"deployment {label} collided with an earlier one")
        return address

    bump = call("bump(uint256)", word(1))
    tag = call("tag(uint256)", word(2))
    boom = call("boom()")
    unknown = bytes.fromhex("ffffffff")

    # 0. Baseline: a direct top-level call records the transaction sender.
    base = fresh("baseline")
    state, _, exc = chain.commit(base, "bump", [{"type": "Integer", "value": "1"}])
    if state != "HALT":
        raise ValueError(f"direct bump() did not halt: {exc}")
    direct_sender = chain.read(base, "last")[0]["value"]

    # 1. Order, storage context and caller identity inside one batch.
    probe = fresh("batch")
    state, _, exc = chain.commit(
        probe, "batch", [bytes_array_arg([bump, tag, call("bump(uint256)", word(3))])]
    )
    if state != "HALT":
        raise ValueError(f"batch faulted: {exc}")
    if chain.integer(probe, "count") != 13:
        raise ValueError(f"sub-call storage writes did not land: count={chain.integer(probe, 'count')}")
    # bump -> 1, tag -> 2, bump -> 1
    if chain.integer(probe, "order") != 121:
        raise ValueError(f"sub-calls ran out of order: order={chain.integer(probe, 'order')}")
    batched_sender = chain.read(probe, "last")[0]["value"]
    if batched_sender != direct_sender:
        raise ValueError(
            "msg.sender changed inside the delegated sub-call: "
            f"direct={direct_sender} batched={batched_sender}"
        )

    # 2. Returndata of each sub-call is the ABI-encoded declared return value.
    # bump(1) -> 1, tag(2) -> 2, bump(3) -> 13  =>  ((1 * 1000) + 2) * 1000 + 13
    probe = fresh("returndata")
    state, stack, exc = chain.commit(
        probe, "batchSum", [bytes_array_arg([bump, tag, call("bump(uint256)", word(3))])]
    )
    if state != "HALT":
        raise ValueError(f"batchSum faulted: {exc}")
    if int(stack[0]["value"]) != 1002013:
        raise ValueError(f"sub-call returndata mis-encoded: {stack}")

    # 3. A reverting sub-call aborts the whole batch and leaves no storage leak.
    probe = fresh("revert")
    state, _, exc = chain.commit(probe, "bump", [{"type": "Integer", "value": "7"}])
    if state != "HALT":
        raise ValueError(f"seed bump() did not halt: {exc}")
    before = (chain.integer(probe, "count"), chain.integer(probe, "order"))

    state, _, exc = chain.simulate(probe, "batch", [bytes_array_arg([call("bump(uint256)", word(9)), boom])])
    if state != "FAULT" or "batch failed" not in exc:
        raise ValueError(f"reverting sub-call did not abort the batch: {state} {exc}")

    # The same batch, committed through an external self-call that catches it:
    # the child context must roll back the writes bump(9) already made.
    state, stack, exc = chain.commit(
        probe, "tryBatch", [bytes_array_arg([call("bump(uint256)", word(9)), boom])]
    )
    if state != "HALT":
        raise ValueError(f"tryBatch did not catch the aborted batch: {state} {exc}")
    if str(stack[0]["value"]).lower() not in ("false", "0"):
        raise ValueError(f"tryBatch reported success for an aborted batch: {stack}")
    after = (chain.integer(probe, "count"), chain.integer(probe, "order"))
    if before != after:
        raise ValueError(f"failed batch leaked storage: {before} -> {after}")

    # 4. An unknown selector fails closed instead of trapping the frame.
    probe = fresh("unknown")
    state, _, exc = chain.simulate(probe, "batch", [bytes_array_arg([unknown])])
    if state != "FAULT":
        raise ValueError(f"unknown selector did not fail: {state} {exc}")

    # 5. A non-self target still takes the runtime trap.
    probe = fresh("target")
    other = fresh("other")
    state, _, exc = chain.simulate(
        probe,
        "batchTo",
        [{"type": "Hash160", "value": other}, byte_array_arg(bump)],
    )
    if state != "FAULT" or "not supported on Neo N3" not in exc:
        raise ValueError(f"non-self delegatecall did not trap: {state} {exc}")

    # 6. The same opaque-target helper dispatches when the target IS this contract.
    state, _, exc = chain.commit(
        probe,
        "batchTo",
        [{"type": "Hash160", "value": probe}, byte_array_arg(call("bump(uint256)", word(4)))],
    )
    if state != "HALT":
        raise ValueError(f"self target through batchTo faulted: {state} {exc}")
    if chain.integer(probe, "count") != 4:
        raise ValueError(f"batchTo self dispatch did not write storage: {chain.integer(probe, 'count')}")

    # 7. Documented deviation: a caught sub-call keeps its storage writes.
    probe = fresh("soft")
    state, stack, exc = chain.commit(
        probe, "softBatch", [bytes_array_arg([call("bump(uint256)", word(5)), boom])]
    )
    if state != "HALT":
        raise ValueError(f"softBatch faulted: {exc}")
    if chain.integer(probe, "count") != 5:
        raise ValueError("caught sub-call rolled back its storage writes (deviation no longer holds)")
    if chain.integer(probe, "order") != 13:
        raise ValueError(f"caught sub-call order: {chain.integer(probe, 'order')}")

    # 8. Array parameters decode through the head offset, the length word and
    # every element tail, which is what the batch entry points themselves take.
    probe = fresh("arrays")
    state, stack, exc = chain.commit(
        probe,
        "batchSum",
        [
            bytes_array_arg(
                [
                    # sumAll([1, 2, 3]) -> 123; order-sensitive
                    call("sumAll(uint256[])", word(32) + static_array_tail([1, 2, 3])),
                    # totalSize([ab, cde]) -> 5
                    call("totalSize(bytes[])", word(32) + dynamic_array_tail([b"ab", b"cde"])),
                    # textLen([ab, cde]) -> 5
                    call("textLen(string[])", word(32) + dynamic_array_tail([b"ab", b"cde"])),
                    # edges([ab, x, cde]) -> 2003; a reversed pack gives 3002
                    call("edges(bytes[])", word(32) + dynamic_array_tail([b"ab", b"x", b"cde"])),
                    # weighted(2, this, [1, 2, 3]) -> 12; scalars stay ahead of the tail
                    call(
                        "weighted(uint256,address,uint256[])",
                        word(2),
                        word_address(probe),
                        word(96) + static_array_tail([1, 2, 3]),
                    ),
                    # An empty array is a zero-length loop, not a decode failure.
                    call("sumAll(uint256[])", word(32) + static_array_tail([])),
                ]
            )
        ],
    )
    if state != "HALT":
        raise ValueError(f"array batch faulted: {exc}")
    expected = 123
    for value in (5, 5, 2003, 12, 0):
        expected = expected * 1000 + value
    if int(stack[0]["value"]) != expected:
        raise ValueError(f"array sub-calls mis-decoded: got {stack[0]['value']}, want {expected}")
    if chain.integer(probe, "order") != 456874:
        raise ValueError(f"array sub-calls ran out of order: {chain.integer(probe, 'order')}")
    if hash160_bytes(chain.read(probe, "last")[0]) != bytes.fromhex(probe.removeprefix("0x")):
        raise ValueError("weighted() did not record the address argument")

    # 9. A malformed array tail fails closed instead of dispatching garbage.
    probe = fresh("arrays-malformed")
    malformed = [
        # Head offset that does not address the next tail position.
        call("sumAll(uint256[])", word(64) + static_array_tail([1, 2, 3])),
        # A length word larger than the bytes that follow.
        call("sumAll(uint256[])", word(32) + word(4) + word(1) + word(2)),
        # Non-zero padding after an element payload.
        call(
            "totalSize(bytes[])",
            word(32) + (word(1) + word(32) + word(2) + b"ab" + bytes(29) + b"\x01"),
        ),
        # An element offset pointing outside the element data region.
        call("totalSize(bytes[])", word(32) + (word(1) + word(1024) + word(2) + b"ab" + bytes(30))),
        # A truncated tail.
        call("edges(bytes[])", word(32) + word(2) + word(96)),
    ]
    for payload in malformed:
        state, _, exc = chain.simulate(probe, "batch", [bytes_array_arg([payload])])
        if state != "FAULT":
            raise ValueError(f"malformed array payload was accepted: {payload.hex()}")

    # 10. The batch entry point itself takes `bytes[]`, so a batch can delegate
    #     to another batch — the nested Multicall shape.
    probe = fresh("nested")
    inner = call("batch(bytes[])", word(32) + dynamic_array_tail([bump, tag]))
    state, _, exc = chain.commit(
        probe, "batch", [bytes_array_arg([inner, call("bump(uint256)", word(3))])]
    )
    if state != "HALT":
        raise ValueError(f"nested batch faulted: {exc}")
    if chain.integer(probe, "count") != 13:
        raise ValueError(f"nested batch storage: count={chain.integer(probe, 'count')}")
    if chain.integer(probe, "order") != 121:
        raise ValueError(f"nested batch order: {chain.integer(probe, 'order')}")

    # 11. Solidity builds the frame itself with `abi.encodeCall` and
    #     self-delegates it, so the encoder and the frame decoder have to agree
    #     with each other AND with solc. The hand-built frames above only
    #     exercise the decoder, which is how a wrong offset anchor could hide.
    probe = fresh("encode-and-delegate")
    state, stack, exc = chain.commit(
        probe, "encodeAndDelegate", [bytes_array_arg([b"ab", b"cde"])]
    )
    if state != "HALT":
        raise ValueError(f"encodeAndDelegate faulted: {exc}")
    if int(stack[0]["value"]) != 5:
        raise ValueError(f"encodeAndDelegate total: got {stack[0]['value']}, want 5")

    state, stack, exc = chain.commit(
        probe, "encodeAndDelegateEdges", [bytes_array_arg([b"ab", b"x", b"cde"])]
    )
    if state != "HALT":
        raise ValueError(f"encodeAndDelegateEdges faulted: {exc}")
    if int(stack[0]["value"]) != 2003:
        raise ValueError(f"encodeAndDelegateEdges: got {stack[0]['value']}, want 2003")

    return dict(
        probe="SelfDelegateProbe",
        deployments=len(deployed),
        senderPreserved=True,
        returndataEncoded=True,
        batchReverts=True,
        unknownSelectorFails=True,
        nonSelfTraps=True,
        noPerCallRollback=True,
        arrayArgumentsDecoded=True,
        malformedArrayRejected=True,
        encodeAndDelegateAgrees=True,
    )


# ---------------------------------------------------------------------------
# Probe B — upstream OpenZeppelin Multicall
# ---------------------------------------------------------------------------

def check_openzeppelin(compiler, work, run, xp, oz_root):
    chain = Harness(work, run, xp)
    probe = chain.deploy(
        compiler,
        FIXTURES / "OzMulticallProbe.sol",
        "OzMulticallProbe",
        ("--remap", f"@openzeppelin/={oz_root.as_posix()}/@openzeppelin/"),
    )

    bump = call("bump(uint256)", word(1))
    tag = call("tag(uint256)", word(2))

    state, _, exc = chain.commit(
        probe, "multicall", [bytes_array_arg([bump, tag, call("bump(uint256)", word(3))])]
    )
    if state != "HALT":
        raise ValueError(f"OZ multicall faulted: {exc}")
    if chain.integer(probe, "count") != 13:
        raise ValueError(f"OZ multicall storage: count={chain.integer(probe, 'count')}")
    if chain.integer(probe, "order") != 121:
        raise ValueError(f"OZ multicall order: order={chain.integer(probe, 'order')}")
    sender = chain.read(probe, "last")[0]
    if hash160_bytes(sender) == bytes.fromhex(probe.removeprefix("0x")):
        raise ValueError("OZ multicall lost msg.sender (became the contract itself)")

    before = (chain.integer(probe, "count"), chain.integer(probe, "order"))
    failing = [call("bump(uint256)", word(9)), call("boom()")]
    state, _, exc = chain.simulate(probe, "multicall", [bytes_array_arg(failing)])
    if state != "FAULT":
        raise ValueError(f"OZ multicall did not abort on a reverting entry: {state} {exc}")

    state, stack, exc = chain.commit(probe, "tryMulticall", [bytes_array_arg(failing)])
    if state != "HALT":
        raise ValueError(f"OZ tryMulticall did not catch the aborted batch: {state} {exc}")
    if str(stack[0]["value"]).lower() not in ("false", "0"):
        raise ValueError(f"OZ tryMulticall reported success for an aborted batch: {stack}")
    after = (chain.integer(probe, "count"), chain.integer(probe, "order"))
    if before != after:
        raise ValueError(f"OZ multicall leaked storage on failure: {before} -> {after}")

    return dict(
        probe="OzMulticallProbe",
        order=chain.integer(probe, "order"),
        count=chain.integer(probe, "count"),
        senderPreserved=True,
        batchReverts=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--oz-root", type=Path, default=None,
                        help="node_modules directory containing @openzeppelin/contracts "
                             "(skips the OZ half when absent)")
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    results = []
    with tempfile.TemporaryDirectory(prefix="neo-solc-self-delegate-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        results.append(check_self_contained(compiler, work, run, xp))
        if args.oz_root is not None:
            results.append(check_openzeppelin(compiler, work, run, xp, args.oz_root.resolve()))
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
