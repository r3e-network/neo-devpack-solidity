#!/usr/bin/env python3
"""Compile unmodified package entry points and execute unsigned scripts on a fresh local chain."""

import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import tempfile

from check_aave_market import check_markets
from check_pool_callbacks import check_callbacks, check_factory, create_chain, probe_helpers
from check_openzeppelin_compat import MAX_TRANSACTION_SCRIPT_BYTES, deployment_script_size, script_size


def text_arg(s):
    return base64.b64encode(s.encode()).decode()


def library_probes(compiler, includes, work, run, xp, config):
    level, callt, mode = config
    fixtures = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
    sources = {"FieldWords": "field_cases.json", "TickWords": "tick_cases.json", "HookWords": "hook_cases.json"}
    invoke = work / "read.neo-invoke.json"
    results = []
    receivers = {"ReceiverEchoString": b"xyz", "ReceiverEchoByteArray": bytes.fromhex("ff0080")}
    contracts = {
        "field": ("FieldWords",),
        "pool": ("TickWords", "HookWords"),
        "transfer": ("CurrencyWords", "SafeWords", "NativeWords", *receivers),
    }[mode]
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
        if name in sources:
            cases = json.loads((fixtures / sources[name]).read_text(encoding="utf-8"))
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
            for amount, safe, error in json.loads((fixtures / "token_cases.json").read_text(encoding="utf-8")):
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
            if name in sources and value is not None and int(value) < 0 <= expected:
                value = str(int(value) + (1 << 256))
            if (reply["state"] != "HALT" or len(stack) != 1 or stack[0]["type"] not in types
                    or value != str(expected)):
                raise ValueError(f"{name}.{method}{args} at {config} expected {expected}, got {reply}")
        results.append(dict(contract=name, optimization=level, callt=callt, checks=len(probes)))
    return results


def check_pool_manager(address, invoke, xp):
    """Verify the upstream contract's event and committed state on a disposable chain."""
    path = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat/pool_init.json"
    pool = json.loads(path.read_text(encoding="utf-8"))
    zero = "0x" + "00" * 20
    key = [zero, "0x" + pool["currency1"], pool["fee"], pool["spacing"], zero]
    one = 1 << 96

    def initialize(price, expected, *, commit=False):
        invoke.write_text(json.dumps(dict(contract=address, operation="initialize", args=[key, price])),
                          encoding="utf-8")
        if commit:
            tx = json.loads(xp("contract", "invoke", "-j", invoke, "node1"))
            log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
            state = log["vmstate"]
        else:
            log = json.loads(xp("contract", "invoke", "-r", "-j", invoke, "node1"))
            state = log["state"]
        if expected is None:
            if state != "FAULT" or "unhandled exception" not in log.get("exception", "").lower():
                raise ValueError(f"Expected a contract revert for {key}, {price}, got {log}")
        elif state != "HALT" or log["stack"] != [{"type": "Integer", "value": str(expected)}]:
            raise ValueError(f"Expected tick {expected} for {key}, {price}, got {log}")
        return log

    for price, tick in pool["prices"]:
        initialize(int(price), tick)
    committed = initialize(one, 0, commit=True)
    events = [e for e in committed["notifications"] if e["contract"] == address and e["eventname"] == "Initialize"]
    if len(events) != 1:
        raise ValueError(f"Expected one Initialize event, got {events}")
    fields = [base64.b64decode(x["value"]).hex() for x in events[0]["state"]["value"]]
    data = "".join(f"{value:064x}" for value in (pool["fee"], pool["spacing"], 0, one, 0))
    if fields != [pool["topic"], pool["id"], "00" * 32, pool["currency1"].zfill(64), data]:
        raise ValueError(f"Unexpected Initialize event {fields}")
    initialize(one, None)
    key[2] = 500
    initialize(one, 0)
    key[2:4] = [pool["fee"], 61]
    initialize(one, 0)
    return dict(prices=len(pool["prices"]), poolId=fields[1], tick=0, duplicateRejected=True, distinctKeys=2)


def check_proxy_constructor(compiler, modules, work, run, xp, fixtures, level, callt):
    """OZ 5.4 permits empty initialization data. Exercise its nested new ProxyAdmin(owner)."""
    deploy, _ = probe_helpers(compiler, work, run, xp, level, callt, fixtures)
    implementation, _ = deploy("Coin", [])
    source = "@openzeppelin/contracts/proxy/transparent/TransparentUpgradeableProxy.sol"
    name = "TransparentUpgradeableProxy"
    owner = bytes(range(1, 21))
    prefix = work / name
    params = [{"hash160": implementation}, {"hash160": "0x" + owner.hex()}, {"bytes": "0x"}]
    run(compiler, modules / source, "--contract", name, "--format", "deploy", "--nef-source", name + ".sol",
        f"-O{level}", *(["--callt"] if callt else []), "--deploy-args", json.dumps(params), "-o", prefix)
    proxy = xp("contract", "hash", prefix.with_suffix(".nef"), "node1")
    tx = json.loads(xp("execute", "-j", "-a", "node1", prefix.with_suffix(".deploy.hex")))
    log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
    hashes = ["0x" + base64.b64decode(e["state"]["value"][0]["value"])[::-1].hex()
              for e in log["notifications"] if e["eventname"] == "Deploy"]
    if log["vmstate"] != "HALT" or len(hashes) != 2 or hashes[-1] != proxy or hashes[0] == proxy:
        raise ValueError(f"Missing nested ProxyAdmin deployment: {log}")
    admin = hashes[0]
    senders = [e["contract"] for e in log["notifications"] if e["eventname"] == "OwnershipTransferred"]
    if senders != [admin]:
        raise ValueError(f"Expected ProxyAdmin ownership event, got {senders}")
    invocation = work / "read.neo-invoke.json"
    for method, expected in (("owner", owner[::-1]), ("UPGRADE_INTERFACE_VERSION", b"5.0.0")):
        invocation.write_text(json.dumps(dict(contract=admin, operation=method, args=[])), encoding="utf-8")
        reply = json.loads(xp("contract", "invoke", "-r", "-j", invocation, "node1"))
        if (reply["state"] != "HALT" or len(reply["stack"]) != 1
                or base64.b64decode(reply["stack"][0]["value"]) != expected):
            raise ValueError(f"ProxyAdmin.{method} returned {reply}")
    return [dict(source=source, callt=callt, optimization=level, child="ProxyAdmin",
                 owner="0x" + owner.hex(), version="5.0.0", ownershipEvent=True)]


def verify(compiler, modules, work, config=None):
    run, xp = create_chain(work)
    invoke = work / "read.neo-invoke.json"
    includes = [modules, modules / "@uniswap/v4-core/lib", modules / "@uniswap/v4-periphery/lib"]
    results = []

    level, callt, mode = config or (2, True, None)

    def deploy(source, args, method, expected, *, fixture=False):
        path = Path(source)
        name = path.stem
        prefix = work / str(len(results)) / name
        prefix.parent.mkdir()
        run(compiler, modules / path, *(v for inc in includes for v in ("-I", inc)),
            *(["--callt"] if callt else []), "--contract", name, "--nef-source", path.name, f"-O{level}",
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

    fixtures = Path(__file__).resolve().parents[1] / "tests/fixtures/solidity_compat"
    if mode == "market":
        return check_markets(compiler, modules, work, run, xp, fixtures, level, callt)
    if mode == "proxy":
        return check_proxy_constructor(compiler, modules, work, run, xp, fixtures, level, callt)
    if mode == "factory":
        setter = {"hash160": "0x" + bytes(range(1, 21)).hex()}
        factory = deploy("@uniswap/v2-core/contracts/UniswapV2Factory.sol", [setter], "allPairsLength", "0")
        flow = check_factory(compiler, work, run, xp, factory["hash160"], level, callt, fixtures)
        results[-1].update(optimization=level, callt=callt, pairs=flow)
        return results
    if mode and mode != "manager":
        return library_probes(compiler, includes, work, run, xp, config)
    aave = "@aave/core-v3/contracts/protocol/pool/"
    chainlink = "@chainlink/contracts/src/v0.8/"
    address = {"hash160": "0x" + bytes(range(1, 21)).hex()}
    owner = base64.b64encode(bytes(range(20, 0, -1))).decode()
    if mode != "manager":
        deploy(aave + "Pool.sol", [address], "POOL_REVISION", "1")
        deploy(aave + "L2Pool.sol", [address], "POOL_REVISION", "1")
    manager = deploy("@uniswap/v4-core/src/PoolManager.sol", [address], "owner", owner)
    results[-1]["initialization"] = check_pool_manager(manager["hash160"], invoke, xp)
    if mode == "manager":
        results[-1]["callbacks"] = check_callbacks(compiler, work, run, xp, manager["hash160"], level, callt, fixtures)
        results[-1].update(optimization=level, callt=callt)
        return results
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
    modes.add_argument("--market-matrix", dest="mode", action="store_const", const="market",
                       help="exercise original Aave V3 markets, deposit, supply, withdrawal and reserve removal")
    modes.add_argument("--proxy-matrix", dest="mode", action="store_const", const="proxy",
                       help="exercise nested ProxyAdmin construction using the OpenZeppelin 5.4.0 package cache")
    modes.add_argument("--factory-matrix", dest="mode", action="store_const", const="factory",
                       help="deploy the original V2 factory and exercise creation, swaps and LP redemption")
    modes.add_argument("--manager-matrix", dest="mode", action="store_const", const="manager",
                       help="initialize, settle and swap on the original V4 PoolManager at -O2 and -O3 with CALLT off and on")
    modes.add_argument("--pool-matrix", dest="mode", action="store_const", const="pool",
                       help="check Uniswap V4 ticks and hooks across optimization and CALLT modes")
    modes.add_argument("--field-matrix", dest="mode", action="store_const", const="field",
                       help="check Chainlink field operations across optimization and CALLT modes")
    modes.add_argument("--transfer-matrix", dest="mode", action="store_const", const="transfer",
                        help="check Safe, Uniswap V4, NFT callback and StdLib probes across optimization and CALLT modes")
    args = parser.parse_args()
    compiler = args.compiler.resolve(strict=True)
    modules = (args.cache / "node_modules").resolve(strict=True)

    def check(config):
        with tempfile.TemporaryDirectory(prefix="neo-solc-deploy-") as work:
            return verify(compiler, modules, Path(work), config)

    if args.mode:
        levels = (2, 3) if args.mode in ("manager", "market") else range(4)
        configs = [(level, callt, args.mode) for callt in (False, True) for level in levels]
        with ThreadPoolExecutor(max_workers=4) as pool:
            results = [row for group in pool.map(check, configs) for row in group]
    else:
        results = check(None)
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
