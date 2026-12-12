#!/usr/bin/env python3
"""Replay V2 factory or V4 callback fixtures on a disposable Neo Express chain."""

import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile


def create_chain(work):
    chain = work / "local.neo-express"

    def run(*args):
        cmd = [str(arg) for arg in args]
        result = subprocess.run(cmd, cwd=work, env={**os.environ, "HOME": str(work)},
                                capture_output=True, text=True, encoding="utf-8",
                                errors="replace", timeout=120, stdin=subprocess.DEVNULL)
        if result.returncode:
            raise RuntimeError(f"{cmd[:3]} failed: {(result.stdout + result.stderr)[-700:]}")
        return result.stdout.strip()

    def xp(*args):
        return run("neoxp", *args, "-i", chain)

    run("neoxp", "create", "-o", chain)
    xp("transfer", "50000", "GAS", "genesis", "node1")
    return run, xp


def probe_helpers(compiler, work, run, xp, level, callt, fixtures):
    invoke = work / "callback.neo-invoke.json"

    def deploy(name, args, source="CallbackProbe.sol", *, flags=None, sender=None):
        prefix = work / name
        options = []
        if flags is not None:
            options = ["--deployer", sender, "--hook-flags", hex(flags)]
        run(compiler, fixtures / source, *options, "--contract", name, "--nef-source", source,
            f"-O{level}", *(["--callt"] if callt else []), "--format", "deploy",
            "--deploy-args", json.dumps([{"hash160": arg} for arg in args]), "-o", prefix)
        address = xp("contract", "hash", prefix.with_suffix(".nef"), "node1")
        if flags is not None and int(address, 16) & 0x3fff != flags:
            raise ValueError(f"Neo Express computed unexpected hook address {address}")
        tx = json.loads(xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex")))
        return address, tx

    def check(address, method, args, expected, *, commit=False):
        invoke.write_text(json.dumps(dict(contract=address, operation=method, args=args)), encoding="utf-8")
        if commit:
            tx = json.loads(xp("contract", "invoke", "-j", invoke, "node1"))
            log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
            state = log["vmstate"]
        else:
            log = json.loads(xp("contract", "invoke", "-r", "-j", invoke, "node1"))
            state = log["state"]
        if state != "HALT" or log["stack"] != [{"type": "Integer", "value": str(expected)}]:
            raise ValueError(f"{method}{args} expected {expected}, got {log}")
        return log

    return deploy, check


def check_factory(compiler, work, run, xp, factory, level, callt, fixtures):
    """Replay the original V2 factory and both created pairs on one chain."""
    deploy, check = probe_helpers(compiler, work, run, xp, level, callt, fixtures)
    coins = sorted(deploy(name, [])[0] for name in ("Coin", "OtherCoin"))
    probe, _ = deploy("PairProbe", [factory, *coins], "PairProbe.sol")
    rows = json.loads((fixtures / "pair_flow.json").read_text(encoding="utf-8"))
    events = {
        0: ["Deploy", "PairCreated"], 8: ["Deploy", "PairCreated"],
        1: ["Transfer", "Transfer", "Sync", "Mint"], 6: ["Sync"],
        7: ["Transfer", "Transfer", "Sync", "Burn"],
        **{m: ["Sync", "Swap"] for m in (2, 3, 4)},
    }
    for row in rows:
        mode = row["mode"]
        if "error" in row:
            expected = int.from_bytes(bytes.fromhex(row["error"]), "big", signed=True)
            log = check(probe, "caught", [mode], expected, commit=True)
        else:
            x, y = row["result"]
            log = check(probe, "run", [mode], (x << 128) | y, commit=True)
        observed = [e["eventname"] for e in log["notifications"]]
        if observed != events.get(mode, []):
            raise ValueError(f"Unexpected V2 events at {mode}: {observed}")
        state = sum(n << i for n, i in zip(row["snapshot"], (96, 64, 32, 0), strict=True))
        check(probe, "snapshot", [], state)
    # One deployment per transaction keeps each simulation under the
    # Neo Express GAS limit. The repeated salt spans two transactions.
    words, _ = deploy("FactoryWords", [], "FactoryWords.sol")
    for method, count in (("modified", 4), ("check", 1), ("high", 2), ("repeat", 3)):
        log = check(words, method, [], count, commit=True)
        if [e["eventname"] for e in log["notifications"]] != ([] if count >= 3 else ["Deploy"]):
            raise ValueError(f"Unexpected deployment count for {method}")
    # Neo Express can propagate a native deployment fault through TRY.
    # Pin that difference separately from the fourteen EVM comparisons.
    request = work / "failed.neo-invoke.json"
    request.write_text(json.dumps(dict(contract=words, operation="failed", args=[])), encoding="utf-8")
    failure = json.loads(xp("contract", "invoke", "-r", "-j", request, "node1"))
    if failure["state"] != "FAULT" or "constructor failed" not in failure["exception"]:
        raise ValueError(f"Unexpected constructor failure behavior: {failure}")
    host, _ = deploy("NativeFactory", [], "NativeFactory.sol")
    sequence = json.loads((fixtures / "native_factory.json").read_text(encoding="utf-8"))
    children = set()
    for method, args, expected in sequence:
        log = check(host, method, args, expected, commit=True)
        events = log["notifications"]
        if method == "create":
            if len(events) != 1 or events[0]["eventname"] != "Deploy":
                raise ValueError(f"Expected a single deployment: {events}")
            child = base64.b64decode(events[0]["state"]["value"][0]["value"])
            if len(child) != 20 or not any(child) or child in children:
                raise ValueError("Expected a fresh nonzero child hash")
            children.add(child)
        elif events:
            raise ValueError(f"Unexpected notification after {method}: {events}")
    return dict(nativeSteps=len(sequence), children=len(children), constructorFault=True, steps=len(rows), rollbacks=sum("error" in row for row in rows),
                finalState=rows[-1]["snapshot"], saltChecks=3, modifiedImageRejected=True)


def check_callbacks(compiler, work, run, xp, manager, level, callt, fixtures):
    """Run the same unmodified PoolManager callback cases as the EVM oracle."""
    deploy, check = probe_helpers(compiler, work, run, xp, level, callt, fixtures)

    def check_cleanup(address):
        storage = json.loads(xp("contract", "storage", "get", "-j", address))
        for entry in storage[0]["storages"]:
            if len(bytes.fromhex(entry["key"].removeprefix("0x"))) != 32:
                raise ValueError(f"Unexpected temporary record after callback: {entry['key']}")

    # Exercise both typed transient fields and assembly slots on the same
    # contract, including read-only reentry and a caught reverting child.
    transient, deployment = deploy("TransientCalls", [], "TransientCalls.sol")
    check(transient, "roundtrip", [], 409, commit=True)
    check_cleanup(transient)
    check(transient, "roundtrip", [], 409)

    coins = sorted(deploy(name, [])[0] for name in ("Coin", "OtherCoin"))
    # Read the public sender from an earlier deployment by the same account.
    detail = json.loads(xp("show", "transaction", deployment))
    sender = detail["transaction"]["signers"][0]["account"]
    hook, _ = deploy("SwapHook", [manager], flags=0x3fff, sender=sender)
    fee_hook, _ = deploy("FeeHook", [manager], flags=0x1080, sender=sender)
    probe, _ = deploy("CallbackProbe", [manager, *coins, hook, fee_hook])
    rows = json.loads((fixtures / "pool_flow.json").read_text(encoding="utf-8"))
    for mode, first, *rest in rows:
        if first is None:
            check(probe, "caught", [mode], int(rest[0], 16))
        else:
            delta = (first << 128) | (rest[0] % (1 << 128)) if rest else first
            check(probe, "run", [mode], delta)

    # Commit an initialized pool, add liquidity and swap 100 for 98.
    log = check(probe, "run", [5], (-100 << 128) | 98, commit=True)
    events = [e["eventname"] for e in log["notifications"] if e["contract"] == manager]
    if events != ["Initialize", "ModifyLiquidity", "Swap"]:
        raise ValueError(f"Unexpected manager events {events}")
    check(probe, "balances", [], (3096 << 96) | (2898 << 64) | 98)
    check_cleanup(manager)
    check(probe, "run", [1], 1)
    # A second transaction must find the existing position and pay out its
    # changed amounts. Only rounding dust and the swap fee should remain.
    close = check(probe, "run", [14], (3094 << 128) | 2896, commit=True)
    if [e["eventname"] for e in close["notifications"] if e["contract"] == manager] != ["ModifyLiquidity"]:
        raise ValueError("Expected a single liquidity removal event")
    check(probe, "balances", [], (2 << 96) | (2 << 64) | (3094 << 32) | 2994)
    check_cleanup(manager)

    def packed(values):
        result = 0
        for value in values:
            result = (result << 32) | value
        return result

    # The outer call catches the error and commits. Its failed child must
    # roll back the attempted pool initialization, token transfer and phase.
    errors = ["1e048e1d", "90bfb865"]
    for mode, selector in enumerate(errors, 18):
        failed = check(probe, "caught", [mode], int(selector, 16), commit=True)
        if failed["notifications"]:
            raise ValueError(f"Reverted hook {mode} retained notifications")
        check(hook, "phase", [], 0)
        check(probe, "hookBalances", [], 0)
        check(probe, "balances", [], packed([2, 2, 3094, 2994]))
        check_cleanup(manager)

    hooked = json.loads((fixtures / "pool_hooks.json").read_text(encoding="utf-8"))
    for row in hooked:
        first, second = row["delta"]
        log = check(probe, "run", [row["mode"]], (first << 128) | (second % (1 << 128)), commit=True)
        actual = [e["eventname"] for e in log["notifications"] if e["contract"] == manager]
        if actual != row["events"]:
            raise ValueError(f"Unexpected events with hooks: {actual}")
        check(hook, "phase", [], row["phase"])
        check(probe, "balances", [], packed(row["balances"]))
        check(probe, "hookBalances", [], packed(row["hook"]))
        check_cleanup(manager)
    fees = json.loads((fixtures / "pool_fees.json").read_text(encoding="utf-8"))
    for row in fees:
        if "error" in row:
            log = check(probe, "caught", [row["mode"]], int(row["error"], 16), commit=True)
            if log["notifications"]:
                raise ValueError("Invalid fee override retained notifications")
        else:
            log = check(probe, "run", [row["mode"]], (-100 << 128) | row["out"], commit=True)
            swaps = [e for e in log["notifications"] if e["contract"] == manager and e["eventname"] == "Swap"]
            if len(swaps) != 1:
                raise ValueError(f"Expected one swap with dynamic fee, got {swaps}")
            data = base64.b64decode(swaps[0]["state"]["value"][-1]["value"])
            if len(data) != 192 or int.from_bytes(data[160:], "big") != row["fee"]:
                raise ValueError(f"Unexpected Swap event for {row}: {data.hex()}")
        check(probe, "balances", [], packed(row["balances"]))
        check_cleanup(manager)
    return dict(cases=len(rows), events=events, balances=[3096, 2898, 0, 98],
                dynamicHookFlags=0x1080, dynamicFees=fees,
                hookFlags=0x3fff, hookTransactions=hooked, hookErrors=errors,
                afterRemoval=[2, 2, 3094, 2994], cleanup=True, transient=409)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("artifacts", type=Path, nargs="?", default=Path.cwd(),
                        help="folder containing the NEF and deployment script")
    parser.add_argument("--factory", action="store_true", help="replay a precompiled V2 factory")
    parser.add_argument("--fixtures", type=Path, help="folder containing the callback fixtures")
    args = parser.parse_args()
    folder = args.artifacts.resolve(strict=True)
    fixtures = args.fixtures or folder
    vectors = "pair_flow.json" if args.factory else "pool_flow.json"
    if not args.fixtures and not (fixtures / vectors).is_file():
        fixtures = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
    with tempfile.TemporaryDirectory(prefix="neo-solc-callback-") as temp:
        work = Path(temp)
        run, xp = create_chain(work)
        name = "UniswapV2Factory" if args.factory else "PoolManager"
        target = xp("contract", "hash", folder / (name + ".nef"), "node1")
        xp("execute", "-j", "-a", "node1", folder / (name + ".deploy.hex"))
        replay = check_factory if args.factory else check_callbacks
        results = replay(args.compiler.resolve(strict=True), work, run, xp, target, 3, True,
                         fixtures.resolve(strict=True))
        print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
