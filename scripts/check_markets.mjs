// Exercise the original Pool and L2Pool with their linked Solidity libraries.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

export async function checkMarkets({ solc, createEVM, Account, createAddressFromString, cache, fixture, word }) {
  const base = "@aave/core-v3/contracts/protocol/";
  const source = path => readFileSync(join(cache, "node_modules", path), "utf8");
  const paths = [base + "pool/L2Pool.sol", base + "configuration/PoolAddressesProvider.sol",
    "@aave/core-v3/contracts/misc/AaveOracle.sol",
    ...["AToken", "StableDebtToken", "VariableDebtToken"].map(t => base + "tokenization/" + t + ".sol")];
  const strategyName = "DefaultReserveInterestRateStrategy";
  const strategyPath = base + "pool/" + strategyName + ".sol";
  paths.push(strategyPath);
  const input = {
    language: "Solidity",
    sources: { ...Object.fromEntries(paths.map(p => [p, { content: source(p) }])),
               "MarketProbe.sol": { content: fixture("MarketProbe.sol") } },
    settings: { optimizer: { enabled: true, runs: 1 },
                outputSelection: { "*": { "*": ["evm.bytecode", "evm.methodIdentifiers"] } } },
  };
  const compiled = JSON.parse(solc.compile(JSON.stringify(input), {
    import: path => ({ contents: source(path) }),
  }));
  for (const diagnostic of compiled.errors ?? []) {
    if (diagnostic.severity === "error") throw new Error(diagnostic.formattedMessage);
  }
  const rows = JSON.parse(fixture("market_flow.json"));
  for (const name of ["Pool", "L2Pool"]) {
    const engine = await createEVM();
    const block = { header: { timestamp: 0n, number: 1n, gasLimit: 100_000_000n } };
    const libraries = new Map();
    const methods = new Map();
    let next = 0x1000;
    async function deploy(file, contract, args = []) {
      const evm = compiled.contracts[file][contract].evm;
      const { object, linkReferences } = evm.bytecode;
      let linked = object;
      for (const [path, refs] of Object.entries(linkReferences)) {
        for (const [lib, positions] of Object.entries(refs)) {
          const key = path + ":" + lib;
          if (!libraries.has(key)) libraries.set(key, await deploy(path, lib));
          for (const { start, length } of positions) {
            assert.equal(length, 20);
            linked = linked.slice(0, 2 * start) + libraries.get(key).slice(2) + linked.slice(2 * (start + length));
          }
        }
      }
      const address = "0x" + word(next++).slice(-40);
      const to = createAddressFromString(address);
      await engine.stateManager.putAccount(to, new Account());
      const code = Buffer.from(linked + args.map(word).join(""), "hex");
      const init = await engine.runCode({ to, code, gasLimit: 100_000_000n });
      assert.ifError(init.exceptionError);
      await engine.stateManager.putCode(to, init.returnValue);
      methods.set(address, evm.methodIdentifiers);
      return address;
    }
    async function invoke(address, signature, args = [], error) {
      const selector = methods.get(address)[signature];
      assert.ok(selector, signature);
      const data = Buffer.from(selector + args.map(word).join(""), "hex");
      const { execResult } = await engine.runCall({ block, to: createAddressFromString(address), data, gasLimit: 100_000_000n });
      const result = Buffer.from(execResult.returnValue).toString("hex");
      if (error) {
        assert.equal(execResult.exceptionError?.error, "revert", signature);
        assert.equal(result, "08c379a0" + word(32) + word(error.length) + Buffer.from(error).toString("hex").padEnd(64, "0"));
      } else {
        assert.ifError(execResult.exceptionError);
      }
      return result;
    }
    const src = "MarketProbe.sol";
    const probe = await deploy(src, "MarketProbe");
    const provider = await deploy(paths[1], "PoolAddressesProvider", [64, probe, 4, 0x54657374n << 224n]);
    const market = await deploy(base + "pool/" + name + ".sol", name, [provider]);
    const asset = await deploy(src, "MarketAsset", [market, probe]);
    const receipt = await deploy(paths[3], "AToken", [market]);
    const stable = await deploy(paths[4], "StableDebtToken", [market]);
    const debt = await deploy(paths[5], "VariableDebtToken", [market]);
    const oracle = await deploy(paths[2], "AaveOracle", [provider, 192, 256, probe, provider, 100, 1, asset, 1, probe]);
    assert.equal(await invoke(oracle, "getAssetPrice(address)", [asset]), word(3));
    assert.equal(await invoke(oracle, "getAssetPrice(address)", [provider]), word(100));
    await invoke(market, "initialize(address)", [provider]);
    assert.equal(await invoke(market, "MAX_STABLE_RATE_BORROW_SIZE_PERCENT()"), word(2500));
    assert.equal(await invoke(probe, "configure(address)", [provider]), word(1));
    assert.equal(await invoke(probe, "fees(address)", [market]), word(1));
    const reserve = "reserve(address,address,address,uint16)";
    assert.equal(await invoke(probe, reserve, [market, provider, probe, 0]), word(1));
    const listing = "list(address,address,address,address,address,address,address,uint16)";
    assert.equal(await invoke(probe, listing, [market, asset, receipt, stable, debt, provider, oracle, 1]), word(1));
    const list = () => invoke(market, "getReservesList()");
    assert.equal(await list(), [32, 2, provider, asset].map(word).join(""));
    assert.equal(await invoke(probe, "remove(address,address)", [market, provider]), word(1));
    assert.equal(await list(), [32, 1, asset].map(word).join(""));
    await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 0, 100], "27");
    assert.equal(await invoke(probe, "activate(address,address)", [market, asset]), word(1));
    let count = 0;
    for (const { method, mode, amount, expected, error, balance } of rows) {
      if (method === "packed" && name !== "L2Pool") continue;
      const signature = method + "(address,address,uint256,uint256)";
      const result = await invoke(probe, signature, [market, asset, mode, amount], error);
      if (!error) assert.equal(result, word(expected));
      assert.equal(await invoke(asset, "balanceOf(address)", [probe]), word(balance));
      assert.equal(await invoke(asset, "balanceOf(address)", [receipt]), word(1000 - balance));
      assert.equal(await invoke(receipt, "scaledBalanceOf(address)", [probe]), word(1000 - balance));
      assert.equal(await invoke(receipt, "totalSupply()"), word(1000 - balance));
      count++;
    }
    assert.equal(await invoke(probe, "enableCredit(address,address)", [market, asset]), word(1));
    let loans = 0;
    for (const { method, mode, amount, expected, error, collateral, debt: owed } of JSON.parse(fixture("credit_flow.json"))) {
      if (method === "credit" && mode >= 3 && name !== "L2Pool") continue;
      const result = await invoke(probe, method + "(address,address,uint256,uint256)", [market, asset, mode, amount], error);
      if (!error) assert.equal(result, word(expected));
      assert.equal(await invoke(asset, "balanceOf(address)", [probe]), word(1000 - collateral + owed));
      assert.equal(await invoke(asset, "balanceOf(address)", [receipt]), word(collateral - owed));
      for (const [token, amount] of [[receipt, collateral], [debt, owed], [stable, 0]]) {
        assert.equal(await invoke(token, "balanceOf(address)", [probe]), word(amount));
        assert.equal(await invoke(token, "totalSupply()"), word(amount));
      }
      const value = BigInt(collateral) * 3n;
      const borrowed = BigInt(owed) * 3n;
      const risk = (value * 8n + 5n) / 10n;
      const health = owed ? (risk * 10n ** 18n + borrowed / 2n) / borrowed : -1;
      const account = [value, borrowed, (value + 1n) / 2n - borrowed,
                       collateral ? 8000 : 0, collateral ? 5000 : 0, health];
      assert.equal(await invoke(market, "getUserAccountData(address)", [probe]), account.map(word).join(""));
      loans++;
    }
    const remaining = name === "Pool" ? 370 : 280;
    assert.equal(await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 2, remaining]), word(remaining));
    console.log(name, loans, "credit cases passed");
    const maker = await deploy(src, "MarketMaker");
    const quote = await deploy(src, "MarketAsset", [market, maker]);
    const claim = await deploy(paths[3], "AToken", [market]);
    const fixed = await deploy(paths[4], "StableDebtToken", [market]);
    const floating = await deploy(paths[5], "VariableDebtToken", [market]);
    assert.equal(await invoke(probe, listing, [market, quote, claim, fixed, floating, provider, oracle, 0]), word(1));
    assert.equal(await list(), [32, 2, quote, asset].map(word).join(""));
    assert.equal(await invoke(probe, "enableCredit(address,address)", [market, quote]), word(1));
    assert.equal(await invoke(oracle, "getAssetPrice(address)", [quote]), word(3));
    assert.equal(await invoke(maker, "supply(address,address)", [market, quote]), word(200));
    assert.equal(await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 0, 400]), word(600));
    assert.equal(await invoke(probe, "credit(address,address,uint256,uint256)", [market, quote, 0, 120]), word(120));
    const position = async (expected, account) => {
      const reads = [[asset, probe], [asset, maker], [asset, receipt], [receipt, probe], [floating, probe],
                     [quote, maker], [quote, claim], [quote, probe], [claim, maker]];
      for (const [i, [token, holder]] of reads.entries()) {
        assert.equal(await invoke(token, "balanceOf(address)", [holder]), word(expected[i]));
      }
      assert.equal(await invoke(market, "getUserAccountData(address)", [probe]), account.map(word).join(""));
    };
    const before = [600, 0, 400, 400, 120, 200, 680, 120, 800];
    await position(before, [1200, 360, 240, 8000, 5000, 2666666666666666667n]);
    const settle = "settle(address,address,address,address,uint256)";
    const params = [market, asset, quote, probe, name === "L2Pool" ? 1 : 0];
    await invoke(maker, settle, params, "45");
    assert.equal(await invoke(probe, "markdown()"), word(1));
    assert.equal(await invoke(oracle, "getAssetPrice(address)", [asset]), word(1));
    assert.equal(await invoke(oracle, "getAssetPrice(address)", [quote]), word(3));
    await position(before, [400, 360, 0, 8000, 5000, 888888888888888889n]);
    assert.equal(await invoke(maker, settle, params), word(378));
    await position([600, 378, 22, 22, 0, 80, 800, 120, 800], [22, 0, 11, 8000, 5000, -1]);
    assert.equal(await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 2, 22]), word(22));
    assert.equal(await invoke(maker, "redeem(address,address)", [market, quote]), word(800));
    const flow = JSON.parse(fixture("interest_flow.json"));
    const strategy = await deploy(strategyPath, strategyName, [provider, ...flow.ratePercentages.map(n => BigInt(n) * 10n ** 25n)]);
    assert.equal(await invoke(strategy, "getBaseStableBorrowRate()"), word(10n ** 26n));
    assert.equal(await invoke(probe, "enableRates(address,address,address)", [market, quote, strategy]), word(1));
    assert.equal(await invoke(maker, "supply(address,address)", [market, quote]), word(80));
    assert.equal(await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 0, 600]), word(22));
    const packed = name === "L2Pool" ? 1 : 0;
    const action = (method, amount, error) => invoke(probe, method + "(address,address,uint256,uint256)",
                                                     [market, quote, amount, packed], error);
    await action("draw", 201, "38");
    const start = 1_850_000_000n;
    block.header.timestamp = start;
    assert.equal(await action("draw", 100), word(280));
    for (const row of flow.snapshots) {
      block.header.timestamp = start + BigInt(row.days) * 86400n;
      assert.equal(await invoke(probe, "clock()"), word(block.header.timestamp));
      assert.equal(await invoke(fixed, "getUserLastUpdated(address)", [probe]), word(start));
      assert.equal(await invoke(fixed, "getUserStableRate(address)", [probe]), word(10n ** 26n));
      assert.equal(await invoke(fixed, "getAverageStableRate()"), word(10n ** 26n));
      assert.equal(await invoke(market, "getReserveNormalizedIncome(address)", [quote]), word(row.incomeIndex));
      assert.equal(await invoke(market, "getReserveNormalizedVariableDebt(address)", [quote]), word(row.variableIndex));
      for (const [token, owner, balance] of [[claim, maker, row.supply], [fixed, probe, row.stable], [floating, probe, row.variable]]) {
        assert.equal(await invoke(token, "balanceOf(address)", [owner]), word(balance));
        assert.equal(await invoke(token, "totalSupply()"), word(balance));
      }
    }
    const calculate = "calculateInterestRates((uint256,uint256,uint256,uint256,uint256,uint256,uint256,address,address))";
    for (const row of flow.curve) {
      assert.equal(await invoke(strategy, calculate, [...row.args, quote, claim]), row.rates.map(word).join(""));
    }
    assert.equal(await action("payStable", 11), word(11));
    assert.equal(await invoke(fixed, "balanceOf(address)", [probe]), word(100));
    assert.equal(await action("switchRate", 1), word(1));
    assert.equal(await invoke(fixed, "balanceOf(address)", [probe]), word(0));
    assert.equal(await invoke(floating, "balanceOf(address)", [probe]), word(161));
    await action("switchRate", 1, "41");
    assert.equal(await action("switchRate", 2), word(1));
    assert.equal(await invoke(floating, "balanceOf(address)", [probe]), word(0));
    assert.equal(await invoke(fixed, "balanceOf(address)", [probe]), word(161));
    assert.equal(await action("payStable", 200), word(161));
    assert.equal(await invoke(probe, "run(address,address,uint256,uint256)", [market, asset, 2, 600]), word(600));
    assert.equal(await invoke(maker, "redeem(address,address)", [market, quote]), word(811));
    for (const token of [fixed, floating, claim]) assert.equal(await invoke(token, "totalSupply()"), word(0));
    for (const [owner, balance] of [[probe, 108], [maker, 891], [claim, 1]]) {
      assert.equal(await invoke(quote, "balanceOf(address)", [owner]), word(balance));
    }
    console.log(name, "stable and variable interest, rate switches and settlement passed");
    assert.equal(await invoke(probe, "remove(address,address)", [market, quote]), word(1));
    assert.equal(await list(), [32, 1, asset].map(word).join(""));
    console.log(name, "two-reserve liquidation passed");
    assert.equal(await invoke(probe, "remove(address,address)", [market, asset]), word(1));
    assert.equal(await list(), word(32) + word(0));
    console.log(name, count, "supply, deposit, withdrawal and revert cases passed with", libraries.size, "linked libraries");
  }
}
