#!/usr/bin/env python3
"""Compile unmodified package entry points and execute unsigned scripts on a fresh local chain."""

import argparse
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile

from check_openzeppelin_compat import MAX_TRANSACTION_SCRIPT_BYTES, deployment_script_size, script_size


def text_arg(s):
    return base64.b64encode(s.encode()).decode()


def verify(compiler, modules, work):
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
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="neo-solc-deploy-") as work:
        results = verify(args.compiler.resolve(strict=True),
                         (args.cache / "node_modules").resolve(strict=True), Path(work))
        print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
