// Reference outputs for tests/neoxp_differential.rs using the same pinned sources.
import { checkSafeBatches } from "./check_safe_batches.mjs";
import { checkMarkets } from "./check_markets.mjs";
import assert from "node:assert/strict";
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const [tools, cache] = process.argv.slice(2);
if (!tools || !cache) throw new Error("Expected a tools prefix and the verified package cache");
const requireTool = createRequire(resolve(tools, "package.json"));
const solc = requireTool("solc");
const { createEVM } = requireTool("@ethereumjs/evm");
const fixture = name => readFileSync(new URL("../tests/fixtures/solidity_compat/" + name, import.meta.url), "utf8");
const { Account, createAddressFromString } = requireTool("@ethereumjs/util");
const names = ["NativeFactory", "FactoryWords", "PairProbe", "TickWords", "HookWords", "FieldWords", "CurrencyWords", "SafeWords", "LibraryScopes", "RouterWords", "SignedWords", "DeploymentProbe", "CheckedTransfer", "CheckedEmptyTransfer"];
const managerPath = "@uniswap/v4-core/src/PoolManager.sol";
const input = {
  language: "Solidity",
  sources: Object.fromEntries(names.map(name => [name + ".sol", { content: fixture(name + ".sol") }])),
  settings: {
    optimizer: { enabled: true },
    outputSelection: Object.fromEntries(names.map(name => [
      name + ".sol", { [name]: ["evm.bytecode.object", "evm.deployedBytecode.object", "evm.methodIdentifiers"] },
    ])),
  },
};
const output = JSON.parse(solc.compile(JSON.stringify(input), {
  import: path => ({ contents: readFileSync(join(cache, "node_modules", path), "utf8") }),
}));
for (const diagnostic of output.errors ?? []) {
  if (diagnostic.severity === "error") throw new Error(diagnostic.formattedMessage);
}
const contract = output.contracts["SignedWords.sol"].SignedWords.evm;
const evm = await createEVM();
const code = Buffer.from(contract.deployedBytecode.object, "hex");
const word = n => BigInt.asUintN(256, BigInt(n)).toString(16).padStart(64, "0");
const cases = JSON.parse(fixture("signed_cases.json"));
for (const [method, args, expected] of cases) {
  const matches = Object.entries(contract.methodIdentifiers).filter(([key]) => key.startsWith(method + "("));
  assert.equal(matches.length, 1, method);
  const data = Buffer.from(matches[0][1] + args.map(word).join(""), "hex");
  const result = await evm.runCode({ code, data, gasLimit: 100_000_000n });
  assert.ifError(result.exceptionError);
  assert.equal(Buffer.from(result.returnValue).toString("hex"), word(expected), method + "(" + args + ")");
}
console.log(solc.version(), cases.length, "signed arithmetic and Uniswap V4 cases passed");

// Run creation code with an empty account. Make the resulting runtime
// available to EXTCODESIZE and to the token probes' external self calls.
async function deploy(name) {
  const engine = await createEVM();
  const to = createAddressFromString("0x1111111111111111111111111111111111111111");
  await engine.stateManager.putAccount(to, new Account());
  const artifact = output.contracts[name + ".sol"][name].evm;
  const init = await engine.runCode({ to, code: Buffer.from(artifact.bytecode.object, "hex"), gasLimit: 100_000_000n });
  assert.ifError(init.exceptionError);
  const runtime = init.returnValue;
  await engine.stateManager.putCode(to, runtime);
  async function check(signature, args, expected) {
    const data = Buffer.from(artifact.methodIdentifiers[signature] + args.map(word).join(""), "hex");
    const result = await engine.runCode({ to, code: runtime, data, gasLimit: 100_000_000n });
    const bytes = Buffer.from(result.returnValue);
    if (Buffer.isBuffer(expected)) {
      assert.equal(result.exceptionError?.error, "revert");
      assert.deepEqual(bytes, expected, name + "." + signature + "(" + args + ")");
    } else if (typeof expected === "string") {
      assert.equal(result.exceptionError?.error, "revert");
      assert.equal(bytes.subarray(0, 4).toString("hex"), "08c379a0");
      assert.equal(bytes.subarray(68, 68 + expected.length).toString(), expected);
    } else {
      assert.ifError(result.exceptionError);
      assert.equal(bytes.toString("hex"), word(expected), name + "." + signature);
    }
  }
  return { check, size: runtime.length };
}

function installer(engine, artifacts) {
  return async function install(name, byte, args = []) {
    const to = createAddressFromString("0x" + (byte.length === 2 ? byte.repeat(20) : byte));
    await engine.stateManager.putAccount(to, new Account());
    const code = Buffer.from(artifacts[name].evm.bytecode.object + args.map(word).join(""), "hex");
    const init = await engine.runCode({ to, code, gasLimit: 100_000_000n });
    assert.ifError(init.exceptionError);
    await engine.stateManager.putCode(to, init.returnValue);
    return to;
  };
}

// Execute V2 creation bytecode with its original compiler. Keep the
// factory, pools and LP balances alive across all swaps and reverts.
async function checkFactory(coins) {
  const compiler = requireTool("solc516");
  const path = "@uniswap/v2-core/contracts/UniswapV2Factory.sol";
  const load = file => readFileSync(join(cache, "node_modules", file), "utf8");
  const factory = JSON.parse(compiler.compile(JSON.stringify({
    language: "Solidity",
    sources: { [path]: { content: load(path) } },
    settings: {
      optimizer: { enabled: true },
      outputSelection: { [path]: { UniswapV2Factory: ["evm.bytecode.object"] } },
    },
  }), file => ({ contents: load(file) })));
  for (const diagnostic of factory.errors ?? []) {
    if (diagnostic.severity === "error") throw new Error(diagnostic.formattedMessage);
  }
  const engine = await createEVM();
  const install = installer(engine, {
    ...coins, ...factory.contracts[path],
    PairProbe: output.contracts["PairProbe.sol"].PairProbe,
    FactoryWords: output.contracts["FactoryWords.sol"].FactoryWords,
    NativeFactory: output.contracts["NativeFactory.sol"].NativeFactory,
  });
  const f = await install("UniswapV2Factory", "22", [7]);
  const a = await install("Coin", "11");
  const b = await install("OtherCoin", "ee");
  const probe = await install("PairProbe", "33", [f, a, b].map(address => address.toString()));
  const words = await install("FactoryWords", "44");
  const native = await install("NativeFactory", "55");
  const targets = new Map([[probe, "PairProbe"], [words, "FactoryWords"], [native, "NativeFactory"]]);
  async function invoke(signature, args, to = probe) {
    const name = targets.get(to);
    const methods = output.contracts[name + ".sol"][name].evm.methodIdentifiers;
    const data = Buffer.from(methods[signature] + args.map(word).join(""), "hex");
    const { execResult } = await engine.runCall({ to, data, gasLimit: 100_000_000n });
    assert.ifError(execResult.exceptionError);
    return Buffer.from(execResult.returnValue).toString("hex");
  }
  const rows = JSON.parse(fixture("pair_flow.json"));
  for (const { mode, result, error, snapshot } of rows) {
    const expected = error ?? word(result.reduce((x, n) => (x << 128n) | BigInt(n), 0n));
    assert.equal(await invoke(error ? "caught(uint256)" : "run(uint256)", [mode]), expected, "V2 mode " + mode);
    const packed = snapshot.reduce((x, n) => (x << 32n) | BigInt(n), 0n);
    assert.equal(await invoke("snapshot()", []), word(packed), "V2 state " + mode);
  }
  // EVM CREATE2 returns zero for a reverting constructor. The separate
  // Neo Express assertions record the native deployment fault instead.
  for (const [method, expected] of [["check", 1], ["high", 2], ["repeat", 3], ["failed", 1]]) {
    assert.equal(await invoke(method + "()", [], words), word(expected), method);
  }
  console.log(compiler.version(), rows.length, "V2 factory, LP, swap, callback and rollback cases passed");
  const sequence = JSON.parse(fixture("native_factory.json"));
  for (const [method, args, expected] of sequence) {
    const signature = method + (args.length ? "(uint256)" : "()");
    assert.equal(await invoke(signature, args, native), word(expected), signature);
  }
  console.log(sequence.length, "constructor, instance isolation, callback and deployment rollback cases passed");
}

async function checkCallbacks(engine, manager, artifacts) {
  const install = installer(engine, artifacts);
  const a = await install("Coin", "11");
  const b = await install("OtherCoin", "ee");
  const hook = await install("SwapHook", "44".repeat(18) + "ffff", [manager.toString()]);
  const feeHook = await install("FeeHook", "55".repeat(18) + "1080", [manager.toString()]);
  const to = await install("CallbackProbe", "33", [manager, a, b, hook, feeHook].map(address => address.toString()));
  const selector = artifacts.CallbackProbe.evm.methodIdentifiers["run(uint256)"];
  const rows = JSON.parse(fixture("pool_flow.json"));
  for (const [mode, first, second] of rows) {
    await engine.stateManager.checkpoint();
    try {
      const data = Buffer.from(selector + word(mode), "hex");
      const { execResult } = await engine.runCall({ to, data, gasLimit: 100_000_000n });
      const result = Buffer.from(execResult.returnValue).toString("hex");
      if (first === null) {
        assert.equal(execResult.exceptionError?.error, "revert");
        assert.equal(result, second, "custom error " + mode);
      } else {
        assert.ifError(execResult.exceptionError);
        const delta = second === undefined ? first : (BigInt(first) << 128n) | BigInt.asUintN(128, BigInt(second));
        assert.equal(result, word(delta), "callback " + mode);
      }
    } finally {
      await engine.stateManager.revert();
    }
  }
  // Keep the position across two calls. The packed balances list both
  // manager balances first, then the caller's balances in currency order.
  const methods = artifacts.CallbackProbe.evm.methodIdentifiers;
  const phase = artifacts.SwapHook.evm.methodIdentifiers["phase()"];
  const packed = amounts => amounts.reduce((n, part) => (n << 32n) | BigInt(part), 0n);
  async function expect(target, payload, expected) {
    const data = Buffer.from(payload, "hex");
    const { execResult } = await engine.runCall({ to: target, data, gasLimit: 100_000_000n });
    assert.ifError(execResult.exceptionError);
    assert.equal(Buffer.from(execResult.returnValue).toString("hex"), word(expected), payload);
    return execResult.logs;
  }
  async function checkState(stage, hookBalances, balances) {
    await expect(hook, phase, stage);
    await expect(to, methods["hookBalances()"], packed(hookBalances));
    await expect(to, methods["balances()"], packed(balances));
  }
  await expect(to, selector + word(5), (-100n << 128n) | 98n);
  await expect(to, methods["balances()"], packed([3096, 2898, 0, 98]));
  await expect(to, selector + word(14), (3094n << 128n) | 2896n);
  await checkState(0, [0, 0], [2, 2, 3094, 2994]);

  // Same two currencies and caller, with a second pool distinguished by its hook.
  for (const [mode, error] of [[18, "1e048e1d"], [19, "90bfb865"]]) {
    const logs = await expect(to, methods["caught(uint256)"] + word(mode), "0x" + error);
    assert.equal(logs.length, 0);
    await checkState(0, [0, 0], [2, 2, 3094, 2994]);
  }
  for (const row of JSON.parse(fixture("pool_hooks.json"))) {
    const [first, second] = row.delta.map(BigInt);
    const logs = await expect(to, selector + word(row.mode), (first << 128n) | BigInt.asUintN(128, second));
    assert.equal(logs.length, row.events.length);
    await checkState(row.phase, row.hook, row.balances);
  }
  for (const row of JSON.parse(fixture("pool_fees.json"))) {
    if (row.error) {
      const logs = await expect(to, methods["caught(uint256)"] + word(row.mode), "0x" + row.error);
      assert.equal(logs.length, 0);
    } else {
      const logs = await expect(to, selector + word(row.mode), (-100n << 128n) | BigInt(row.out));
      const data = Buffer.from(logs.at(-1)[2]);
      assert.equal(data.length, 192);
      assert.equal(data.subarray(160).toString("hex"), word(row.fee));
    }
    await expect(to, methods["balances()"], packed(row.balances));
  }
  console.log("PoolManager dynamic fee override, rejection, zero fee and restoration passed");
  console.log("PoolManager ten callbacks, two rollbacks, signed hook deltas and three-party balances passed");
  console.log(rows.length, "PoolManager unlock, settlement, liquidity and swap cases passed");
  console.log("PoolManager persisted swap and subsequent position withdrawal passed");
}

// Execute the upstream constructor to populate the noDelegateCall immutable.
// Roll back price probes. Keep one initialization to test pool identity.
async function checkPoolManager() {
  const pool = JSON.parse(fixture("pool_init.json"));
  const compiler = requireTool("solc826");
  const content = readFileSync(join(cache, "node_modules", managerPath), "utf8");
  const manager = JSON.parse(compiler.compile(JSON.stringify({
    language: "Solidity",
    sources: { [managerPath]: { content }, "CallbackProbe.sol": { content: fixture("CallbackProbe.sol") } },
    settings: {
      optimizer: { enabled: true },
      viaIR: true,
      remappings: ["solmate/=@uniswap/v4-core/lib/solmate/"],
      outputSelection: {
        [managerPath]: { PoolManager: ["evm.bytecode.object", "evm.methodIdentifiers"] },
        "CallbackProbe.sol": { "*": ["evm.bytecode.object", "evm.methodIdentifiers"] },
      },
    },
  }), { import: path => ({ contents: readFileSync(join(cache, "node_modules", path), "utf8") }) }));
  for (const diagnostic of manager.errors ?? []) {
    if (diagnostic.severity === "error") throw new Error(diagnostic.formattedMessage);
  }
  const artifact = manager.contracts[managerPath].PoolManager.evm;
  const engine = await createEVM();
  const to = createAddressFromString("0x2222222222222222222222222222222222222222");
  await engine.stateManager.putAccount(to, new Account());
  const code = Buffer.from(artifact.bytecode.object + word(7), "hex");
  const init = await engine.runCode({ to, code, gasLimit: 100_000_000n });
  assert.ifError(init.exceptionError);
  await engine.stateManager.putCode(to, init.returnValue);
  const selector = artifact.methodIdentifiers["initialize((address,address,uint24,int24,address),uint160)"];
  assert.ok(selector);
  async function initialize(price, tick, fee = pool.fee, spacing = pool.spacing) {
    const args = [0, "0x" + pool.currency1, fee, spacing, 0, price];
    const data = Buffer.from(selector + args.map(word).join(""), "hex");
    const result = await engine.runCode({ to, code: init.returnValue, data, gasLimit: 100_000_000n });
    if (tick === null) {
      assert.equal(result.exceptionError?.error, "revert", String(price));
      return;
    }
    assert.ifError(result.exceptionError);
    assert.equal(Buffer.from(result.returnValue).toString("hex"), word(tick));
    if (fee === pool.fee && spacing === pool.spacing) {
      assert.equal(result.logs.length, 1);
      const [, topics, payload] = result.logs[0];
      assert.deepEqual(topics.map(x => Buffer.from(x).toString("hex")),
        [pool.topic, pool.id, word(0), word(args[1])]);
      assert.equal(Buffer.from(payload).toString("hex"), [fee, spacing, 0, price, tick].map(word).join(""));
    }
  }
  for (const [price, tick] of pool.prices) {
    await engine.stateManager.checkpoint();
    await initialize(price, tick);
    await engine.stateManager.revert();
  }
  await checkCallbacks(engine, to, manager.contracts["CallbackProbe.sol"]);
  await checkFactory(manager.contracts["CallbackProbe.sol"]);
  const one = 1n << 96n;
  await initialize(one, 0);
  await initialize(one, null);
  await initialize(one, 0, 500);
  await initialize(one, 0, pool.fee, 61);
  console.log("PoolManager initialization, events, bounds, replay and distinct keys passed");
}
await checkPoolManager();

// Every row starts with the same empty storage as a read-only Neo invocation.
const poolSignatures = {
  flip: "int24,int24,int16", nested: "int24,int24,int16", twice: "int24,int24,int16",
  update: "int24,int128,int128", next: "int24,int24,bool", misaligned: "int24,int24",
  init: "uint160", rejected: "uint160", afterCall: "int256", beforeCall: "int256",
};
for (const [name, file] of [["TickWords", "tick_cases.json"], ["HookWords", "hook_cases.json"]]) {
  const rows = JSON.parse(fixture(file));
  for (const [method, args, expected] of rows) {
    const contract = await deploy(name);
    await contract.check(method + "(" + poolSignatures[method] + ")", args, BigInt(expected));
  }
  console.log(rows.length, name, "cases passed");
}

const field = await deploy("FieldWords");
const fieldCases = JSON.parse(fixture("field_cases.json"));
for (const [method, args, expected] of fieldCases) {
  await field.check(method + "(" + args.map(() => "uint256").join(",") + ")", args, BigInt(expected));
}
console.log(fieldCases.length, "Chainlink VRF field and hash-to-curve cases passed");

// The two libraries intentionally have different return-data rules.
// Use fresh accounts for every row so token state cannot leak between calls.
const transfers = JSON.parse(fixture("token_cases.json"));
for (const [amount, result, error] of transfers) {
  const safe = await deploy("SafeWords");
  await safe.check("run(uint256)", [amount], result);
  const currency = await deploy("CurrencyWords");
  const expected = error ? Buffer.from(error.replace("{address}", "11".repeat(20)), "hex") : amount;
  await currency.check("run(uint256)", [amount], expected);
}
console.log(transfers.length, "Safe and Uniswap transfer pairs passed, including exact ERC-7751 errors");

const scopes = await deploy("LibraryScopes");
for (const [method, expected] of JSON.parse(fixture("scope_cases.json"))) {
  await scopes.check(method + "()", [], expected);
}
console.log("Library constant scopes and shadowing passed");

const probe = await deploy("DeploymentProbe");
await probe.check("calls()", [], 2);
for (const method of ["initialSize", "initialLength", "missingSize", "missingLength"]) {
  await probe.check(method + "()", [], 0);
}
for (const method of ["ownSize", "ownLength"]) await probe.check(method + "()", [], probe.size);
await probe.check("initialize()", [], "Contract instance has already been initialized");
for (const [amount, expected] of [[3, 703], [12, "GPv2: failed transfer"], [13, "rejected by token"]]) {
  const token = await deploy("CheckedTransfer");
  await token.check("run(uint256)", [amount], expected);
}
const empty = await deploy("CheckedEmptyTransfer");
await empty.check("run(uint256)", [5], 5);
console.log("Aave initialization and GPv2 checked transfers passed");

const router = output.contracts["RouterWords.sol"].RouterWords.evm;
const routerCode = Buffer.from(router.deployedBytecode.object, "hex");
const routes = JSON.parse(fixture("router_cases.json"));
async function route(method, hex) {
  const input = router.methodIdentifiers[method + "(bytes)"] + word(32) + word(hex.length / 2)
    + hex.padEnd(Math.ceil(hex.length / 64) * 64, "0");
  return evm.runCode({ code: routerCode, data: Buffer.from(input, "hex"), gasLimit: 100_000_000n });
}
for (const [method, hex, expected] of routes) {
  const result = await route(method, hex);
  if (expected == null) assert.equal(result.exceptionError?.error, "revert", method);
  else assert.ifError(result.exceptionError);
  assert.equal(Buffer.from(result.returnValue).toString("hex"), expected == null ? "3b99b53d" : word(expected), method);
}
console.log(routes.length, "Uniswap router calldata cases passed");

// Optional differential input for the Neo application engine. Exercise both
// sides of word boundaries without storing hundreds of ABI blobs in git.
if (process.argv[4]) {
  const vectors = [];
  const dynamic = hex => word(hex.length / 2) + hex.padEnd(Math.ceil(hex.length / 64) * 64, "0");
  const bytes = (size, seed) => Buffer.from(Array.from({ length: size }, (_, i) => (seed + 113 * i) & 255)).toString("hex");
  async function record(method, hex, rejected = false) {
    const result = await route(method, hex);
    const output = Buffer.from(result.returnValue).toString("hex");
    if (rejected) {
      assert.equal(result.exceptionError?.error, "revert", method);
      assert.equal(output, "3b99b53d");
    } else {
      assert.ifError(result.exceptionError);
      assert.equal(output.length, 64);
    }
    vectors.push({ method, hex, output, rejected });
  }
  for (const edge of [0, 32, 64, 96, 128, 256]) {
    for (const delta of [-2, -1, 0, 1, 2, 3]) {
      const n = edge + delta;
      if (n < 0) continue;
      const input = bytes(n, 247 - n);
      await record("scan", input);
      await record("copy", input);
      const tail = word(32) + word(n) + input;
      await record("tail", tail);
      await record("tail", n ? tail.slice(0, -2) : word(32) + word(1), true);

      const actions = dynamic(bytes(n + 2, n + 17));
      const first = dynamic(bytes(n + 1, 191 - n));
      const second = dynamic(word(32) + dynamic(bytes(n + 1, 255 - n)));
      const params = word(2) + word(64) + word(64 + first.length / 2) + first + second;
      const data = word(64) + word(64 + actions.length / 2) + actions + params;
      for (const method of ["lengths", "inspect", "nested"]) await record(method, data);
      await record("lengths", data.slice(0, -2), true);
    }
  }
  writeFileSync(process.argv[4], JSON.stringify(vectors));
  console.log(vectors.length, "router boundary results generated by EthereumJS");
}

await checkSafeBatches({solc, createEVM, Account, createAddressFromString, cache, fixture, word});
await checkMarkets({solc, createEVM, Account, createAddressFromString, cache, fixture, word});
