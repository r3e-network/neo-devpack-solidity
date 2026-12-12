// Reference outputs for tests/neoxp_differential.rs using the same pinned sources.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";

const [tools, cache] = process.argv.slice(2);
if (!tools || !cache) throw new Error("Expected a tools prefix and the verified package cache");
const requireTool = createRequire(resolve(tools, "package.json"));
const solc = requireTool("solc");
const { createEVM } = requireTool("@ethereumjs/evm");
const fixture = name => readFileSync(new URL("../tests/fixtures/solidity_compat/" + name, import.meta.url), "utf8");
const { Account, createAddressFromString } = requireTool("@ethereumjs/util");
const names = ["SignedWords", "DeploymentProbe", "CheckedTransfer", "CheckedEmptyTransfer"];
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
    if (typeof expected === "string") {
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
