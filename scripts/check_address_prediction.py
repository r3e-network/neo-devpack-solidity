#!/usr/bin/env python3
"""Verify `Neo.predictChildAddress` against real deployments on Neo Express.

Covers the README "Future work" item:

    Cover more creation-code layouts, constructor arguments in Yul CREATE2
    and address prediction.

Neo N3 derives a contract hash from `(transaction sender, NEF checksum,
manifest name)`, so a factory can compute the address a child will receive
before deploying it. The probe deploys the same child twice — once through the
linked Yul CREATE2 pattern and once through `new C{salt: s}(args)` — and
asserts that:

* the predicted hash is the hash `ContractManagement.Deploy` assigned,
* the child really lives at that address with its constructor state,
* an independently recomputed hash (this script rebuilds the identity, the
  salted manifest name and the `GetContractHash` script from the linked image)
  agrees with both,
* a different sender, salt or constructor payload predicts a different address.

The sender is the account that signs the deployment transaction, not the
deploying contract: `ContractManagement.Deploy` hashes the transaction sender
while the deploying contract only enters the salted manifest name.
"""

import argparse
import base64
import hashlib
import json
import re
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from check_pool_callbacks import create_chain  # noqa: E402
from check_self_delegate import keccak256  # noqa: E402

FIXTURES = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"


def hash256_arg(value: int) -> dict:
    return {"type": "Hash256", "value": "0x" + value.to_bytes(32, "big").hex()}


def hash160_arg(address: str) -> dict:
    return {"type": "Hash160", "value": address}


def integer_arg(value: int) -> dict:
    return {"type": "Integer", "value": str(value)}


def address_bytes(item) -> bytes:
    """Decode an `address` stack item regardless of how Neo Express spells it."""
    value = item["value"]
    if item["type"] in ("ByteArray", "ByteString", "Buffer"):
        return base64.b64decode(value)
    try:
        return bytes.fromhex(value.removeprefix("0x"))
    except ValueError:
        return base64.b64decode(value)


def display_address(raw: bytes) -> str:
    """Neo prints UInt160 values in the reverse of their VM byte order."""
    return "0x" + raw[::-1].hex()


def push_u32(value: int) -> bytes:
    """`ScriptBuilder.EmitPush(uint)` — the minimal PUSHINT encoding."""
    if value == 0:
        return bytes([0x10])
    if value <= 16:
        return bytes([0x10 + value])
    if value <= 0x7F:
        return bytes([0x00, value])
    if value <= 0x7FFF:
        return bytes([0x01]) + value.to_bytes(2, "little")
    if value <= 0x7FFFFFFF:
        return bytes([0x02]) + value.to_bytes(4, "little")
    return bytes([0x03]) + value.to_bytes(8, "little")


def push_data(payload: bytes) -> bytes:
    length = len(payload)
    if length <= 0xFF:
        return bytes([0x0C, length]) + payload
    if length <= 0xFFFF:
        return bytes([0x0D]) + length.to_bytes(2, "little") + payload
    return bytes([0x0E]) + length.to_bytes(4, "little") + payload


def contract_hash(sender_vm: bytes, checksum: int, name: str) -> str:
    """`Neo.SmartContract.Helper.GetContractHash`, in display order."""
    script = (
        bytes([0x38])  # ABORT
        + push_data(sender_vm)
        + push_u32(checksum)
        + push_data(name.encode())
    )
    digest = hashlib.new("ripemd160", hashlib.sha256(script).digest()).digest()
    return display_address(digest)


class Harness:
    def __init__(self, work, run, xp):
        self.work = work
        self.run = run
        self.xp = xp
        self.request = work / "address-prediction.neo-invoke.json"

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
        """Simulate (`-r`) and return the stack."""
        self._write(contract, operation, list(args))
        log = json.loads(self.xp("contract", "invoke", "-r", "-j", self.request, "node1"))
        if log["state"] != "HALT":
            raise ValueError(f"{operation}{args} faulted: {log}")
        return log["stack"]

    def commit(self, contract, operation, args=()):
        """Send a real transaction; returns `(vmstate, stack, exception)`."""
        self._write(contract, operation, list(args))
        tx = json.loads(self.xp("contract", "invoke", "-j", self.request, "node1"))
        log = json.loads(self.xp("show", "transaction", tx))["application-log"]["executions"][0]
        return log["vmstate"], log.get("stack", []), log.get("exception", "")

    def address(self, contract, operation, args=()):
        stack = self.read(contract, operation, list(args))
        if len(stack) != 1:
            raise ValueError(f"{operation}{args} returned {stack}")
        return address_bytes(stack[0])

    def integer(self, contract, operation, args=()):
        stack = self.read(contract, operation, list(args))
        if len(stack) != 1 or stack[0]["type"] != "Integer":
            raise ValueError(f"{operation}{args} returned {stack}")
        return int(stack[0]["value"])

    def account_script_hash(self, wallet):
        """Read an account's script hash from `neoxp wallet list`."""
        current = None
        for line in self.xp("wallet", "list").splitlines():
            if not line.startswith(" "):
                current = line.strip()
                continue
            match = re.search(r"script hash:\s*(0x[0-9a-fA-F]{40})", line)
            if match and current == wallet:
                return match.group(1)
        raise ValueError(f"wallet '{wallet}' has no account")


def check(compiler, work, run, xp, level=2, callt=False):
    chain = Harness(work, run, xp)
    source = FIXTURES / "AddressPredictionProbe.sol"
    extra = [f"-O{level}", "--nef-source", f"AddressPredictionProbe{level}{int(callt)}.sol"]
    if callt:
        extra.append("--callt")
    factory = chain.deploy(compiler, source, "AddressPredictionProbe", extra)
    sender_display = chain.account_script_hash("node1")
    sender_vm = bytes.fromhex(sender_display[2:])[::-1]
    factory_vm = bytes.fromhex(factory[2:])[::-1]

    image = base64.b64decode(chain.read(factory, "creationImage")[0]["value"])
    checksum = int.from_bytes(image[-4:], "little")

    # 1. Yul CREATE2 with a zero-argument child.
    salt_value = 0xA11CE
    salt = hash256_arg(salt_value)
    salt_vm = bytes.fromhex(salt["value"][2:])[::-1]
    predicted = chain.address(factory, "predictCreate2", [salt])
    state, stack, exc = chain.commit(factory, "deployCreate2", [salt])
    if state != "HALT":
        raise ValueError(f"deployCreate2 faulted: {exc}")
    deployed = address_bytes(stack[0])
    if deployed != predicted:
        raise ValueError(
            "CREATE2 prediction mismatch: "
            f"predicted {display_address(predicted)}, deployed {display_address(deployed)}"
        )
    child = display_address(deployed)
    if chain.integer(child, "marker") != 1:
        raise ValueError("predicted CREATE2 address does not host the deployed child")

    # 2. The same address recomputed independently from the linked image.
    identity = keccak256(factory_vm + keccak256(image) + salt_vm)
    name = "EmptyChild-" + base64.b64encode(identity).decode()
    expected = contract_hash(sender_vm, checksum, name)
    if expected != child:
        raise ValueError(f"independent recomputation disagrees: {expected} != {child}")

    # 3. `new C{salt: s}(args)` — constructor arguments join the identity.
    owner = factory
    args = [hash256_arg(0xB0B), hash160_arg(owner), integer_arg(7)]
    predicted_args = chain.address(factory, "predictWithArgs", args)
    state, stack, exc = chain.commit(factory, "deployWithArgs", args)
    if state != "HALT":
        raise ValueError(f"deployWithArgs faulted: {exc}")
    deployed_args = address_bytes(stack[0])
    if deployed_args != predicted_args:
        raise ValueError(
            "new{salt} prediction mismatch: "
            f"predicted {display_address(predicted_args)}, deployed {display_address(deployed_args)}"
        )
    args_child = display_address(deployed_args)
    # Address values cross the call boundary in Neo's VM byte order, so compare
    # the stored owner through the same display conversion used for hashes.
    if display_address(address_bytes(chain.read(args_child, "owner")[0])) != factory:
        raise ValueError("deployed child did not record the constructor owner")
    if chain.integer(args_child, "value") != 7:
        raise ValueError("deployed child did not record the constructor value")

    # 4. A different sender, salt or payload predicts a different address.
    other_sender = "0x" + "11" * 20
    if chain.address(factory, "predictCreate2For", [salt, hash160_arg(other_sender)]) == predicted:
        raise ValueError("a different transaction sender predicted the same address")
    if chain.address(factory, "predictCreate2", [hash256_arg(0xA11CF)]) == predicted:
        raise ValueError("a different salt predicted the same address")
    other_args = [hash256_arg(0xB0B), hash160_arg(owner), integer_arg(8)]
    if chain.address(factory, "predictWithArgs", other_args) == predicted_args:
        raise ValueError("different constructor arguments predicted the same address")

    # 5. A second CREATE2 identity deploys to its own predicted address.
    second = hash256_arg(0xC0FFEE)
    predicted_second = chain.address(factory, "predictCreate2", [second])
    if predicted_second == predicted:
        raise ValueError("two salts predicted the same address")
    state, stack, exc = chain.commit(factory, "deployCreate2", [second])
    if state != "HALT":
        raise ValueError(f"second deployCreate2 faulted: {exc}")
    if address_bytes(stack[0]) != predicted_second:
        raise ValueError("second CREATE2 prediction mismatch")

    # 6. Redeploying a known identity stays refused and stays predictable.
    state, stack, exc = chain.commit(factory, "deployCreate2", [salt])
    if state != "HALT":
        raise ValueError(f"duplicate deployCreate2 faulted: {exc}")
    if any(address_bytes(stack[0])):
        raise ValueError("a duplicate CREATE2 identity deployed a second child")

    return dict(
        probe="AddressPredictionProbe",
        optimizer=level,
        callt=callt,
        factory=factory,
        sender=sender_display,
        create2=dict(predicted=display_address(predicted), deployed=child, recomputed=expected),
        newWithArgs=dict(predicted=display_address(predicted_args), deployed=args_child),
        distinctSender=True,
        distinctSalt=True,
        distinctArgs=True,
        duplicateRefused=True,
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--level", type=int, default=None,
                        help="run a single optimization level instead of 0, 2 and 3 with CALLT")
    parser.add_argument("--callt", action="store_true", help="compile with method tokens")
    args = parser.parse_args()
    compiler = args.compiler.resolve()

    configurations = (
        [(args.level, args.callt)]
        if args.level is not None
        else [(0, False), (2, False), (3, True)]
    )
    results = []
    for level, callt in configurations:
        with tempfile.TemporaryDirectory(prefix="neo-solc-address-prediction-") as tmp:
            work = Path(tmp).resolve()
            run, xp = create_chain(work)
            results.append(check(compiler, work, run, xp, level, callt))
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
