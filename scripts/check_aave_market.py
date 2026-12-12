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

    def deploy(path, name, args, folder, label=""):
        prefix = folder / name
        run(compiler, path, "-I", modules, "--contract", name, "--nef-source", label + path.name, f"-O{level}",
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

    def raw_hash(value):
        # Neo Express interprets raw hex arguments in memory order.
        return "0x" + bytes.fromhex(value[2:])[::-1].hex()

    def operation(address, method, args):
        encoded = [raw_hash(v) if isinstance(v, str) else v for v in args]
        return dict(contract=address, operation=method, args=encoded)

    def execute(operations, commit=False):
        invocation.write_text(json.dumps(operations), encoding="utf-8")
        if commit:
            tx = json.loads(xp("contract", "invoke", "-j", invocation, "node1"))
            log = json.loads(xp("show", "transaction", tx))["application-log"]["executions"][0]
            return log, log["vmstate"]
        log = json.loads(xp("contract", "invoke", "-r", "-j", invocation, "node1"))
        return log, log["state"]

    def check(address, method, args, expected=None, *, commit=False, error=None, events=None):
        log, state = execute(operation(address, method, args), commit)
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

    def check_account(reads, balances, value, borrowed, step):
        # Aave rounds half up in percentMul and wadDiv, then returns
        # uint256.max when there is no outstanding debt.
        risk = (value * 8000 + 5000) // 10000
        health = (risk * 10**18 + borrowed // 2) // borrowed if borrowed else 2**256 - 1
        account = [value, borrowed, max(0, (value + 1) // 2 - borrowed),
                   8000 if value else 0, 5000 if value else 0, health]
        log, state = execute(reads)
        encoded = b"".join(word.to_bytes(32, "big") for word in account)
        expected = [dict(type="Integer", value=str(v)) for v in balances]
        expected.append(dict(type="ByteString", value=base64.b64encode(encoded).decode()))
        if state != "HALT" or log["stack"] != expected:
            raise ValueError(f"Credit state mismatch after {step}: {log}")
        return dict(balances=balances, account=[str(v) for v in account])

    def reserve_tokens(market, folder, label=""):
        return [
            deploy(protocol / "tokenization" / (token + ".sol"), token, [hash_arg(market)], folder, label)[0]
            for token in ("AToken", "StableDebtToken", "VariableDebtToken")
        ]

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
        receipt, stable, debt = reserve_tokens(market, folder)
        oracle, _ = deploy(protocol.parent / "misc/AaveOracle.sol", "AaveOracle",
                           [hash_arg(provider), [hash_arg(asset)], [hash_arg(probe)], hash_arg(probe),
                            hash_arg(provider), 100], folder)
        check(oracle, "getAssetPrice", [asset], 3)
        check(oracle, "getAssetPrice", [provider], 100)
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
        check(probe, "list", [market, asset, receipt, stable, debt, provider, oracle, 1], 1, commit=True)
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
            events = ["ReserveDataUpdated", "Transfer", "Burn" if withdrawal else "Mint",
                      "Withdraw" if withdrawal else "Supply"]
            check(probe, method, [market, asset, mode, int(row["amount"])], row.get("expected"),
                  commit=not error, error=error, events=events)
            user = row["balance"]
            held = 1000 - user
            check(probe, "snapshot", [asset, receipt], user * 10**12 + held * 100010001)
            cases.append([user, held, held, held])
        check(probe, "enableCredit", [market, asset], 1, commit=True)
        credit = []
        reads = [operation(asset, "balanceOf", [account]) for account in (probe, receipt)]
        for token in (receipt, debt, stable):
            reads.extend([operation(token, "balanceOf", [probe]), operation(token, "totalSupply", [])])
        reads.append(operation(market, "getUserAccountData", [probe]))
        for row in json.loads((fixtures / "credit_flow.json").read_text(encoding="utf-8")):
            mode = row["mode"]
            if row["method"] == "credit" and mode >= 3 and name != "L2Pool":
                continue
            if row["method"] == "rejected":
                events = []
            elif row["method"] == "run":
                events = ["ReserveDataUpdated", "Transfer", "Mint", "ReserveUsedAsCollateralEnabled", "Supply"]
            elif mode in (0, 3):
                events = ["Transfer", "Mint", "ReserveDataUpdated", "Borrow"]
            else:
                events = ["Transfer", "Burn", "ReserveDataUpdated"]
                if mode in (2, 5):
                    events.extend(["Transfer", "Burn"])
                events.append("Repay")
            error = row.get("error")
            check(probe, row["method"], [market, asset, mode, int(row["amount"])], row.get("expected"),
                  commit=not error, error=error, events=events)
            collateral, owed = row["collateral"], row["debt"]
            balances = [1000 - collateral + owed, collateral - owed, collateral, collateral, owed, owed, 0, 0]
            credit.append(check_account(reads, balances, collateral * 3, owed * 3, row))
        remaining = credit[-1]["balances"][2]
        check(probe, "run", [market, asset, 2, remaining], remaining, commit=True,
              events=["ReserveDataUpdated", "ReserveUsedAsCollateralDisabled", "Transfer", "Burn", "Withdraw"])
        # Reuse the empty reserve 0 with a second asset. A different NEF
        # source label gives each instance its own deployment hash on Neo.
        quote_dir = folder / "quote"
        quote_dir.mkdir()
        maker, _ = deploy(source, "MarketMaker", [], folder)
        quote, _ = deploy(source, "MarketAsset", [hash_arg(market), hash_arg(maker)], quote_dir, "quote/")
        claim, fixed, floating = reserve_tokens(market, quote_dir, "quote/")
        check(probe, "list", [market, quote, claim, fixed, floating, provider, oracle, 0], 1, commit=True)
        reserves(market, quote, asset)
        check(probe, "enableCredit", [market, quote], 1, commit=True)
        check(oracle, "getAssetPrice", [quote], 3)
        check(maker, "supply", [market, quote], 200, commit=True)
        check(probe, "run", [market, asset, 0, 400], 600, commit=True)
        check(probe, "credit", [market, quote, 0, 120], 120, commit=True)
        # Track both users, both receipt contracts, and the debt outstanding
        # before and after the price change and the liquidation.
        reads = [operation(token, "balanceOf", [holder]) for token, holder in (
            (asset, probe), (asset, maker), (asset, receipt), (receipt, probe), (floating, probe),
            (quote, maker), (quote, claim), (quote, probe), (claim, maker))]
        reads.append(operation(market, "getUserAccountData", [probe]))
        before = [600, 0, 400, 400, 120, 200, 680, 120, 800]
        liquidation = [check_account(reads, before, 1200, 360, "second asset borrow")]
        settle = [market, asset, quote, probe, int(name == "L2Pool")]
        check(maker, "settle", settle, error="45")
        check(probe, "markdown", [], 1, commit=True)
        check(oracle, "getAssetPrice", [asset], 1)
        check(oracle, "getAssetPrice", [quote], 3)
        liquidation.append(check_account(reads, before, 400, 360, "collateral repricing"))
        check(maker, "settle", settle, 378, commit=True, events=[
            "Transfer", "Burn", "ReserveDataUpdated", "ReserveDataUpdated", "Transfer", "Burn", "LiquidationCall"])
        after = [600, 378, 22, 22, 0, 80, 800, 120, 800]
        liquidation.append(check_account(reads, after, 22, 0, "liquidation"))
        check(probe, "run", [market, asset, 2, 22], 22, commit=True)
        check(maker, "redeem", [market, quote], 800, commit=True)
        flow = json.loads((fixtures / "interest_flow.json").read_text(encoding="utf-8"))
        strategy_name = "DefaultReserveInterestRateStrategy"
        params = [{"integer": str(v * 10**25)} for v in flow["ratePercentages"]]
        strategy, _ = deploy(protocol / "pool" / (strategy_name + ".sol"), strategy_name,
                             [hash_arg(provider), *params], folder)
        check(strategy, "getBaseStableBorrowRate", [], 10**26)
        check(probe, "enableRates", [market, quote, strategy], 1, commit=True)
        check(maker, "supply", [market, quote], 80, commit=True)
        check(probe, "run", [market, asset, 0, 600], 22, commit=True)
        packed = int(name == "L2Pool")
        check(probe, "draw", [market, quote, 201, packed], error="38")
        xp("fastfwd", "1", "-t", "86400")
        draw = operation(probe, "draw", [market, quote, 100, packed])
        reads = [operation(probe, "clock", []), operation(fixed, "getUserLastUpdated", [probe]),
                 operation(fixed, "getUserStableRate", [probe]), operation(fixed, "getAverageStableRate", []),
                 operation(market, "getReserveNormalizedIncome", [quote]),
                 operation(market, "getReserveNormalizedVariableDebt", [quote])]
        for token, owner in [(claim, maker), (fixed, probe), (floating, probe)]:
            reads.extend([operation(token, "balanceOf", [owner]), operation(token, "totalSupply", [])])
        # Read the first snapshot in the same transaction as the draws.
        # Neo Express read-only invocations would simulate the *next* block.
        origin = None
        snapshots = []
        for row in flow["snapshots"]:
            day = row["days"]
            if day:
                # Aim for the middle of the target second to avoid rounding
                # a millisecond block increment into the next Solidity second.
                current = json.loads(xp("show", "block"))["time"]
                delta = (origin + day * 86400) * 1000 + 500 - current
                days, ms = divmod(delta, 86_400_000)
                hours, ms = divmod(ms, 3_600_000)
                minutes, ms = divmod(ms, 60_000)
                seconds, ms = divmod(ms, 1000)
                xp("fastfwd", "1", "-t", f"{days}.{hours:02}:{minutes:02}:{seconds:02}.{ms:03}")
            log, state = execute(reads if day else [draw, *reads], commit=True)
            if state != "HALT" or any(item["type"] != "Integer" for item in log["stack"]):
                raise ValueError(f"Rate snapshot failed: {log}")
            numbers = [int(item["value"]) for item in log["stack"]]
            if not day:
                if numbers.pop(0) != 280:
                    raise ValueError("Incorrect balance after stable and variable draws")
                origin = numbers[0]
            now, start, *values = numbers
            expected = [10**26, 10**26, int(row["incomeIndex"]), int(row["variableIndex"]),
                        *[row[key] for key in ("supply", "stable", "variable") for _ in range(2)]]
            if start != origin or now - start != day * 86400 or values != expected:
                raise ValueError(f"Day {day} elapsed {now-start}: expected {expected}, got {values}")
            snapshots.append(row)
        # The claim contract holds 640 quote. Probe both sides of the 80% kink.
        for row in flow["curve"]:
            params = [*map(int, row["args"]), raw_hash(quote), raw_hash(claim)]
            expected = b"".join(int(rate).to_bytes(32, "big") for rate in row["rates"])
            check(strategy, "calculateInterestRates", [params], expected)
        check(probe, "payStable", [market, quote, 11, packed], 11, commit=True)
        check(fixed, "balanceOf", [probe], 100)
        check(probe, "switchRate", [market, quote, 1, packed], 1, commit=True)
        check(fixed, "balanceOf", [probe], 0)
        check(floating, "balanceOf", [probe], 161)
        check(probe, "switchRate", [market, quote, 1, packed], error="41")
        check(probe, "switchRate", [market, quote, 2, packed], 1, commit=True)
        check(floating, "balanceOf", [probe], 0)
        check(fixed, "balanceOf", [probe], 161)
        check(probe, "payStable", [market, quote, 200, packed], 161, commit=True)
        check(probe, "run", [market, asset, 2, 600], 600, commit=True)
        check(maker, "redeem", [market, quote], 811, commit=True)
        for token in (fixed, floating, claim):
            check(token, "totalSupply", [], 0)
        for owner, balance in ((probe, 108), (maker, 891), (claim, 1)):
            check(quote, "balanceOf", [owner], balance)
        check(probe, "remove", [market, quote], 1, commit=True)
        reserves(market, asset)
        check(probe, "remove", [market, asset], 1, commit=True)
        reserves(market)
        results.append(dict(source=path.relative_to(modules).as_posix(), optimization=level, callt=callt,
                            balances=cases, credit=credit, liquidation=liquidation,
                            interest=snapshots, rateCases=len(flow["curve"]), reserveCounts=[2, 1, 2, 1, 0], **sizes))
    return results
