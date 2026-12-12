// Exercise the original Pool and L2Pool with their linked Solidity libraries.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

export async function checkMarkets({ solc, createEVM, Account, createAddressFromString, cache, fixture, word }) {
  const base = "@aave/core-v3/contracts/protocol/";
  const source = path => readFileSync(join(cache, "node_modules", path), "utf8");
  const paths = [base + "pool/L2Pool.sol", base + "configuration/PoolAddressesProvider.sol"];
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
      const { execResult } = await engine.runCall({ to: createAddressFromString(address), data, gasLimit: 100_000_000n });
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
    const receipt = await deploy(src, "MarketReceipt", [market, asset]);
    await invoke(market, "initialize(address)", [provider]);
    assert.equal(await invoke(market, "MAX_STABLE_RATE_BORROW_SIZE_PERCENT()"), word(2500));
    assert.equal(await invoke(probe, "configure(address)", [provider]), word(1));
    assert.equal(await invoke(probe, "fees(address)", [market]), word(1));
    const reserve = "reserve(address,address,address,uint16)";
    assert.equal(await invoke(probe, reserve, [market, provider, probe, 0]), word(1));
    assert.equal(await invoke(probe, reserve, [market, asset, receipt, 1]), word(1));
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
    assert.equal(await invoke(probe, "remove(address,address)", [market, asset]), word(1));
    assert.equal(await list(), word(32) + word(0));
    console.log(name, count, "supply, deposit, withdrawal and revert cases passed with", libraries.size, "linked libraries");
  }
}
