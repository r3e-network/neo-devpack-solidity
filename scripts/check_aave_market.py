"""Replay the pinned Aave V3 Pool and L2Pool on a disposable Neo Express chain."""

import base64
import json
from pathlib import Path

from check_pool_callbacks import create_chain
from check_openzeppelin_compat import MAX_TRANSACTION_SCRIPT_BYTES, deployment_script_size, script_size


def check_markets(compiler, modules, work, run, xp, fixtures, level, callt):
    source = fixtures / "MarketProbe.sol"
    protocol = modules / "@aave/core-v3/contracts/protocol"
    rows = json.loads((fixtures / "market_flow.json").read_text(encoding="utf-8"))
    invocation = work / "market.neo-invoke.json"
    results = []

    def deploy(path, name, args, folder):
        prefix = folder / name
        run(compiler, path, "-I", modules, "--contract", name, "--nef-source", path.name, f"-O{level}",
            *(["--callt"] if callt else []), "--format", "deploy", "--deploy-args", json.dumps(args), "-o", prefix)
        image = prefix.with_suffix(".nef")
        nef = image.read_bytes()
        manifest = json.loads(prefix.with_suffix(".manifest.json").read_text(encoding="utf-8"))
        payload = prefix.with_suffix(".deploy.hex")
        size = len(bytes.fromhex(payload.read_text(encoding="ascii")))
        if not 0 < size <= MAX_TRANSACTION_SCRIPT_BYTES or manifest["name"] != name:
            raise ValueError(f"Invalid deployment of {name}")
        address = xp("contract", "hash", image, "node1")
        xp("execute", "-j", "-a", "node1", payload)
        return address, dict(nefBytes=len(nef), scriptBytes=script_size(nef), transactionScriptBytes=size,
                             uncompressedWithoutArgs=deployment_script_size(nef, manifest))

    def check(address, method, args, expected=None, *, commit=False, error=None, events=None):
        # Neo Express interprets raw hex arguments in memory order.
        encoded = ["0x" + bytes.fromhex(v[2:])[::-1].hex() if isinstance(v, str) else v for v in args]
        invocation.write_text(json.dumps(dict(contract=address, operation=method, args=encoded)), encoding="utf-8")
        if commit:
            tx = json.loads(xp("contract", "invoke", "-j", invocation, "node1"))
            log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
            state = log["vmstate"]
        else:
            log = json.loads(xp("contract", "invoke", "-r", "-j", invocation, "node1"))
            state = log["state"]
        if error:
            reason = (log.get("exception") or "").rstrip("\0")
            if state != "FAULT" or not reason.endswith(chr(len(error)) + error):
                raise ValueError(f"{method} expected revert {error}, got {log}")
            return
        if isinstance(expected, bytes):
            item = {"type": "ByteString", "value": base64.b64encode(expected).decode()}
        elif expected is None:
            item = {"type": "Any"}
        else:
            item = {"type": "Integer", "value": str(expected)}
        if state != "HALT" or log["stack"] != [item]:
            raise ValueError(f"{method} expected {item}, got {log}")
        if events is not None and [e["eventname"] for e in log["notifications"]] != events:
            raise ValueError(f"{method} expected events {events}, got {log['notifications']}")

    def reserves(market, *assets):
        words = [32, len(assets), *(int(v, 16) for v in assets)]
        check(market, "getReservesList", [], b"".join(word.to_bytes(32, "big") for word in words))

    def hash_arg(address):
        return {"hash160": address}

    for name in ["Pool", "L2Pool"]:
        folder = work / name
        folder.mkdir()
        if name == "L2Pool":
            run, xp = create_chain(folder)
        probe, _ = deploy(source, "MarketProbe", [], folder)
        provider_path = protocol / "configuration/PoolAddressesProvider.sol"
        provider, _ = deploy(provider_path, "PoolAddressesProvider", ["Test", hash_arg(probe)], folder)
        check(provider, "owner", [], bytes.fromhex(probe[2:])[::-1])
        check(probe, "configure", [provider], 1, commit=True)
        check(provider, "getPoolConfigurator", [], bytes.fromhex(probe[2:])[::-1])
        path = protocol / "pool" / (name + ".sol")
        market, sizes = deploy(path, name, [hash_arg(provider)], folder)
        # PUSHDATA1 with 20 bytes plus PUSH1 and PACK for the single Hash160 argument.
        if sizes["transactionScriptBytes"] != sizes["uncompressedWithoutArgs"] + 24:
            raise ValueError(f"{name} no longer fits direct deployment: {sizes}")
        asset, _ = deploy(source, "MarketAsset", [hash_arg(market), hash_arg(probe)], folder)
        receipt, _ = deploy(source, "MarketReceipt", [hash_arg(market), hash_arg(asset)], folder)
        check(market, "ADDRESSES_PROVIDER", [], bytes.fromhex(provider[2:])[::-1])
        check(market, "initialize", [probe], error="12")
        check(market, "initialize", [provider], commit=True)
        check(market, "initialize", [provider], error="Contract instance has already been initialized")
        check(market, "MAX_STABLE_RATE_BORROW_SIZE_PERCENT", [], 2500)
        check(probe, "fees", [market], 1, commit=True)
        for getter, value in [("BRIDGE_PROTOCOL_FEE", 37), ("FLASHLOAN_PREMIUM_TOTAL", 9),
                              ("FLASHLOAN_PREMIUM_TO_PROTOCOL", 3000)]:
            check(market, getter, [], value)
        check(probe, "reserve", [market, provider, probe, 0], 1, commit=True)
        check(probe, "reserve", [market, asset, receipt, 1], 1, commit=True)
        reserves(market, provider, asset)
        check(probe, "remove", [market, provider], 1, commit=True)
        reserves(market, asset)
        check(market, "getReserveNormalizedIncome", [asset], 10**27)
        check(market, "getReserveNormalizedVariableDebt", [asset], 10**27)
        check(probe, "run", [market, asset, 0, 100], error="27")
        check(probe, "activate", [market, asset], 1, commit=True)
        cases = []
        for row in rows:
            method, mode = row["method"], row["mode"]
            if method == "packed" and name != "L2Pool":
                continue
            error = row.get("error")
            withdrawal = mode == (1 if method == "packed" else 2)
            events = ["ReserveDataUpdated", "Withdraw" if withdrawal else "Supply"]
            check(probe, method, [market, asset, mode, int(row["amount"])], row.get("expected"),
                  commit=not error, error=error, events=events)
            user = row["balance"]
            held = 1000 - user
            check(probe, "snapshot", [asset, receipt], user * 10**12 + held * 100010001)
            cases.append([user, held, held, held])
        check(probe, "remove", [market, asset], 1, commit=True)
        reserves(market)
        results.append(dict(source=path.relative_to(modules).as_posix(), optimization=level, callt=callt,
                            balances=cases, reserveCounts=[2, 1, 0], **sizes))
    return results
