#!/usr/bin/env python3
"""Replay Safe MultiSendCallOnly on disposable Neo Express chains."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
from pathlib import Path
import tempfile

from check_pool_callbacks import create_chain

SOURCE = "@safe-global/safe-contracts/contracts/libraries/MultiSendCallOnly.sol"
FIXTURES = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"


def word(n):
    return n.to_bytes(32, "big")


def frame(target, other, action):
    if action in ("other", "otherRevert"):
        target = other
        action = "transfer" if action == "other" else "revert"
    first = bytes(12) + bytes(range(156, 176))
    second = bytes(12) + bytes(range(1, 21))
    transfer = bytes.fromhex("a9059cbb")
    data = transfer + first + word(2)
    if action == "approve":
        data = bytes.fromhex("095ea7b3") + first + word(4)
    elif action == "transferFrom":
        data = bytes.fromhex("23b872dd") + first + second + word(5)
    elif action == "false":
        data = transfer + first + word(3)
    elif action == "revert":
        data = transfer + first + word(7)
    elif action == "unknown":
        data = bytes.fromhex("ffffffff")
    elif action == "short":
        data = data[:-1]
    elif action == "dirty":
        data = transfer + bytes([1]) + data[5:]
    elif action in ("record", "badRecord"):
        tail = 0x42 if action == "record" else 0
        blob = bytes([255]) + bytes(33) + bytes([tail])
        data = bytes.fromhex("a5965b24") + word(6) + word(64) + word(len(blob)) + blob.ljust(64, bytes(1))
    elif action not in ("transfer", "delegate", "invalid", "value"):
        raise ValueError(action)
    op = {"delegate": 1, "invalid": 2}.get(action, 0)
    return bytes([op]) + bytes.fromhex(target[2:]) + word(int(action == "value")) + word(len(data)) + data


def replay(compiler, modules, level, callt, extended):
    with tempfile.TemporaryDirectory(prefix="neo-solc-batch-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)

        def deploy(source, name, label=""):
            prefix = work / (label + name)
            run(compiler, source, "-I", modules, "--contract", name, f"-O{level}",
                *(["--callt"] if callt else []), "--nef-source", label + source.name, "--format", "deploy", "-o", prefix)
            image = prefix.with_suffix(".nef")
            address = xp("contract", "hash", image, "node1")
            xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex"))
            return address

        source = modules / SOURCE
        if extended:
            source = work / "WithInterface.sol"
            source.write_text(f'pragma solidity ^0.8.20; import "{SOURCE}"; '
                              'interface IRecord { function record(uint256 n, bytes calldata data) external; }',
                              encoding="utf-8")
        batch = deploy(source, "MultiSendCallOnly")
        probe = deploy(FIXTURES / "BatchProbe.sol", "BatchProbe")
        other = deploy(FIXTURES / "BatchProbe.sol", "BatchProbe", "other-")
        if other == probe:
            raise ValueError("Expected two independent batch targets")
        manifest = json.loads((work / "MultiSendCallOnly.manifest.json").read_text(encoding="utf-8"))
        methods = ["approve", "transfer", "transferFrom"] + (["record"] if extended else [])
        if manifest["permissions"] != [{"contract": "*", "methods": sorted(methods)}]:
            raise ValueError(manifest["permissions"])
        rows = json.loads((FIXTURES / "batch_flow.json").read_text(encoding="utf-8"))
        calls, expected = [], []
        for row in rows:
            if not extended and any(action in ("record", "badRecord") for action in row["calls"]):
                # An undeclared selector must fail without changing either target.
                row = dict(row, success=0, count=expected[-2], other=expected[-1])
            packed = b"".join(frame(probe, other, action) for action in row["calls"])
            calls.append(dict(contract=probe, operation="attempt",
                              args=["0x" + bytes.fromhex(batch[2:])[::-1].hex(), "0x" + packed.hex()]))
            calls.append(dict(contract=probe, operation="count", args=[]))
            calls.append(dict(contract=other, operation="count", args=[]))
            expected.extend([row["success"], row["count"], row.get("other", 0)])
        invocation = work / "batch.neo-invoke.json"
        invocation.write_text(json.dumps(calls), encoding="utf-8")
        tx = json.loads(xp("contract", "invoke", "-j", invocation, "node1"))
        log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
        if log["vmstate"] != "HALT" or log["stack"] != [{"type": "Integer", "value": str(n)} for n in expected]:
            raise ValueError(f"Batch -O{level} CALLT={callt} interface={extended}: {log}")
        return dict(optimization=level, callt=callt, extraInterface=extended,
                    cases=len(rows), statusAndCounts=expected)


def check_conflicts(compiler, modules):
    # Solidity selectors omit return types. Never pick an arbitrary output
    # layout when a second declaration contradicts the ERC-20 signature.
    with tempfile.TemporaryDirectory(prefix="neo-solc-signatures-") as tmp:
        source = Path(tmp) / "Declarations.sol"
        for output in ("bool", "uint256"):
            source.write_text(f'pragma solidity ^0.8.20; import "{SOURCE}"; '
                              'interface IExternal { function approve(address, uint256) '
                              f'external returns ({output}); }}', encoding="utf-8")
            prefix = Path(tmp) / output
            subprocess.run([compiler, source, "-I", modules, "--contract", "MultiSendCallOnly",
                            "-O2", "-o", prefix], check=True, stdout=subprocess.DEVNULL)
            permissions = json.loads(prefix.with_suffix(".manifest.json").read_text(encoding="utf-8"))["permissions"]
            expected = (["approve"] if output == "bool" else []) + ["transfer", "transferFrom"]
            if permissions != [{"contract": "*", "methods": expected}]:
                raise ValueError(f"Conflicting selector resolution for {output}: {permissions}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("cache", type=Path)
    args = parser.parse_args()
    compiler = args.compiler.resolve()
    modules = args.cache.resolve() / "node_modules"
    check_conflicts(compiler, modules)
    with ThreadPoolExecutor(max_workers=4) as pool:
        results = [pool.submit(replay, compiler, modules, level, callt, extended)
                   for extended in (False, True) for level in (2, 3) for callt in (False, True)]
        print(json.dumps([job.result() for job in results], indent=2))


if __name__ == "__main__":
    main()
