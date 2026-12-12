#!/usr/bin/env python3
"""Compile unmodified package entry points and execute unsigned scripts on a fresh local chain."""

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import tempfile

from check_openzeppelin_compat import MAX_TRANSACTION_SCRIPT_BYTES, deployment_script_size, script_size


def text_arg(s):
    return base64.b64encode(s.encode()).decode()


def library_probes(compiler, includes, work, run, xp, config):
    level, callt, fields = config
    fixtures = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
    source = "field_cases.json" if fields else "token_cases.json"
    cases = json.loads((fixtures / source).read_text(encoding="utf-8"))
    invoke = work / "read.neo-invoke.json"
    results = []
    receivers = {"ReceiverEchoString": b"xyz", "ReceiverEchoByteArray": bytes.fromhex("ff0080")}
    contracts = ("FieldWords",) if fields else ("CurrencyWords", "SafeWords", "NativeWords", *receivers)
    for name in contracts:
        prefix = work / name
        run(compiler, fixtures / f"{name}.sol", *(v for inc in includes for v in ("-I", inc)),
            *(["--callt"] if callt else []), "--contract", name, f"-O{level}", "--format", "deploy", "-o", prefix)
        image = prefix.with_suffix(".nef")
        address = xp("contract", "hash", image, "node1")
        if name == "ReceiverEchoByteArray":
            # Neo Express 3.10.1 prechecks tokenId as String in contract deploy.
            # Use the normal deployment script to test arbitrary binary IDs.
            xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex"))
        else:
            xp("contract", "deploy", image, "node1")
        if fields:
            probes = [(method, args, int(value)) for method, args, value in cases]
        elif name in receivers:
            manifest = json.loads(prefix.with_suffix(".manifest.json").read_text(encoding="utf-8"))
            callback = next(m for m in manifest["abi"]["methods"] if m["name"] == "onNEP11Payment")
            types = [p["type"] for p in callback["parameters"]]
            expected = ["Hash160", "Integer", name.removeprefix("ReceiverEcho"), "Any"]
            if types != expected or "NEP-26" not in manifest["supportedstandards"]:
                raise ValueError(f"{name} expected NEP-26 with {expected}, got {manifest}")
            probes = [("probe", [], base64.b64encode(receivers[name]).decode())]
        elif name == "NativeWords":
            probes = [("two", [], 12345), ("three", [], 5), ("four", [], 5)]
        else:
            probes = []
            for amount, safe, error in cases:
                if name == "SafeWords":
                    probes.append(("run", [amount], safe))
                elif error:
                    raw = bytes.fromhex(error.replace("{address}", address.removeprefix("0x")))
                    probes.append(("wrapped", [amount], base64.b64encode(raw).decode()))
                else:
                    probes.append(("run", [amount], amount))

        for method, args, expected in probes:
            request = dict(contract=address, operation=method, args=args)
            invoke.write_text(json.dumps(request), encoding="utf-8")
            reply = json.loads(xp("contract", "invoke", "-r", "-j", invoke, "node1"))
            types = {"Integer"} if isinstance(expected, int) else {"ByteString", "Buffer"}
            stack = reply.get("stack", [])
            value = stack[0].get("value") if len(stack) == 1 else None
            if fields and value is not None and int(value) < 0:
                value = str(int(value) + (1 << 256))
            if (reply["state"] != "HALT" or len(stack) != 1 or stack[0]["type"] not in types
                    or value != str(expected)):
                raise ValueError(f"{name}.{method}{args} at {config} expected {expected}, got {reply}")
        results.append(dict(contract=name, optimization=level, callt=callt, checks=len(probes)))
    return results


def verify(compiler, modules, work, config=None):
    chain = work / "local.neo-express"
    invoke = work / "read.neo-invoke.json"
    includes = [modules, modules / "@uniswap/v4-core/lib", modules / "@uniswap/v4-periphery/lib"]
    results = []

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

    def deploy(source, args, method, expected, *, fixture=False):
        path = Path(source)
        name = path.stem
        prefix = work / str(len(results)) / name
        prefix.parent.mkdir()
        run(compiler, modules / path, *(v for inc in includes for v in ("-I", inc)),
            "--callt", "--contract", name, "--nef-source", path.name, "-O2",
            "--format", "deploy", "--deploy-args", json.dumps(args), "-o", prefix)
        image = prefix.with_suffix(".nef")
        nef = image.read_bytes()
        script_size(nef)
        manifest = json.loads(prefix.with_suffix(".manifest.json").read_text(encoding="utf-8"))
        if manifest["name"] != name:
            raise ValueError(f"Expected {name}, got {manifest['name']}")
        payload = prefix.with_suffix(".deploy.hex")
        script = bytes.fromhex(payload.read_text(encoding="ascii"))
        if not 0 < len(script) <= MAX_TRANSACTION_SCRIPT_BYTES:
            raise ValueError(f"Invalid transaction script size for {name}")
        address = xp("contract", "hash", image, "node1")
        xp("execute", "-j", "-a", "node1", payload)
        invoke.write_text(json.dumps(dict(contract=address, operation=method, args=[])), encoding="utf-8")
        reply = json.loads(xp("contract", "invoke", "-r", "-j", invoke, "node1"))
        types = {"Integer"} if expected.isdecimal() else {"ByteString", "Buffer"}
        if (reply["state"] != "HALT" or len(reply["stack"]) != 1
                or reply["stack"][0]["type"] not in types or reply["stack"][0]["value"] != expected):
            raise ValueError(f"{name}.{method} expected {expected}, got {str(reply)[:450]}")
        results.append(dict(source=path.name if fixture else source, fixture=fixture, method=method,
                            value=expected, stackType=reply["stack"][0]["type"], nefBytes=len(nef),
                            transactionScriptBytes=len(script),
                            uncompressedWithoutArgs=deployment_script_size(nef, manifest)))
        return {"hash160": address}

    run("neoxp", "create", "-o", chain)
    xp("transfer", "50000", "GAS", "genesis", "node1")
    if config is not None:
        return library_probes(compiler, includes, work, run, xp, config)
    aave = "@aave/core-v3/contracts/protocol/pool/"
    chainlink = "@chainlink/contracts/src/v0.8/"
    address = {"hash160": "0x" + bytes(range(1, 21)).hex()}
    owner = base64.b64encode(bytes(range(20, 0, -1))).decode()
    deploy(aave + "Pool.sol", [address], "POOL_REVISION", "1")
    deploy(aave + "L2Pool.sol", [address], "POOL_REVISION", "1")
    deploy("@uniswap/v4-core/src/PoolManager.sol", [address], "owner", owner)
    deploy(chainlink + "vrf/dev/VRFCoordinatorV2_5.sol", [address], "MAX_NUM_WORDS", "500")
    for version in ("1.0.0", "1.3.0"):
        folder = "v" + version.replace(".", "_")
        constructor = ([address, [1] * 8, address] if version == "1.0.0"
                       else [address, [1] * 12, address, address])
        deploy(chainlink + f"functions/{folder}/FunctionsCoordinator.sol",
               constructor, "typeAndVersion",
               text_arg("Functions Coordinator v" + version))
    deploy(chainlink + "functions/v1_3_0_zksync/ZKSyncFunctionsRouter.sol",
           [address, [10, 7, {"bytes": "0x01020304"}, 1, [100000, 200000], 1, 1]],
           "getAdminFee", "7")
    # LogicC supplies the eight configuration getters directly. The normal
    # LogicA -> LogicB -> LogicC delegatecall chain is not exercised on N3.
    automation = chainlink + "automation/v2_3/"
    feed_source = work / "TestFeed.sol"
    feed_source.write_text(
        "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.19;\n"
        "contract TestFeed { function decimals() external pure returns(uint8) { return 8; } }\n",
        encoding="utf-8",
    )
    feed = deploy(feed_source, [], "decimals", "8", fixture=True)
    logic = deploy(automation + "AutomationRegistryLogicC2_3.sol",
                   [address, feed, feed, feed, address, address, 0, address], "getLinkAddress", owner)
    deploy(automation + "AutomationRegistry2_3.sol", [logic], "typeAndVersion",
           text_arg("AutomationRegistry 2.3.0"))
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("cache", type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--field-matrix", action="store_true",
                       help="check Chainlink field operations across optimization and CALLT modes")
    modes.add_argument("--transfer-matrix", action="store_true",
                        help="check Safe, Uniswap V4, NFT callback and StdLib probes across optimization and CALLT modes")
    args = parser.parse_args()
    compiler = args.compiler.resolve(strict=True)
    modules = (args.cache / "node_modules").resolve(strict=True)

    def check(config):
        with tempfile.TemporaryDirectory(prefix="neo-solc-deploy-") as work:
            return verify(compiler, modules, Path(work), config)

    if args.transfer_matrix or args.field_matrix:
        configs = [(level, callt, args.field_matrix) for callt in (False, True) for level in range(4)]
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = [row for group in pool.map(check, configs) for row in group]
    else:
        results = check(None)
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
