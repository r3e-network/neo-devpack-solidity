// Check the version-sensitive fixtures using the original Solidity compilers.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const [tools, compilers = tools] = process.argv.slice(2);
if (!tools) throw new Error("Usage: node scripts/check_version_evm.mjs <tools-prefix> [solc-prefix]");
const requireTool = createRequire(resolve(tools, "package.json"));
const requireSolc = createRequire(resolve(compilers, "package.json"));
const { createEVM } = requireTool("@ethereumjs/evm");
const { createAddressFromString } = requireTool("@ethereumjs/util");
const address = createAddressFromString("0x1111111111111111111111111111111111111111");
const read = (file) => readFileSync(new URL("../tests/fixtures/solidity_compat/" + file, import.meta.url), "utf8");
const cases = JSON.parse(read("version_cases.json"));
const source = read("VersionMath.sol");
const packages = { "0.5.16": "solc516", "0.5.17": "solc5", "0.6.12": "solc6", "0.7.6": "solc7", "0.8.12": "solc812" };

for (const [version, methods] of Object.entries(cases)) {
  const solc = version === "0.8.30" ? requireTool("solc") : requireSolc(packages[version]);
  assert.equal(solc.version().split("+")[0], version);
  const input = {
    language: "Solidity",
    sources: { "VersionMath.sol": { content: `pragma solidity ${version};\n${source}` } },
    settings: {
      outputSelection: { "*": { "*": ["evm.deployedBytecode.object", "evm.methodIdentifiers"] } },
    },
  };
  const result = JSON.parse(solc.compile(JSON.stringify(input)));
  for (const error of result.errors ?? []) {
    if (error.severity === "error") throw new Error(error.formattedMessage);
  }
  const artifact = result.contracts["VersionMath.sol"].VersionMath.evm;
  const code = Buffer.from(artifact.deployedBytecode.object, "hex");
  const evm = await createEVM();
  for (const [name, expected] of Object.entries(methods)) {
    const data = Buffer.from(artifact.methodIdentifiers[name + "()"], "hex");
    const output = await evm.runCode({ to: address, code, data, gasLimit: 10_000_000n });
    const label = version + " " + name;
    if (expected === null) {
      assert(["revert", "invalid opcode"].includes(output.exceptionError?.error), label);
    } else {
      assert.equal(output.exceptionError, undefined, label);
      assert.equal(output.returnValue.length, 32, label);
      const value = BigInt("0x" + Buffer.from(output.returnValue).toString("hex"));
      assert.equal(value, BigInt(expected), label);
    }
    console.log(label, expected ?? "FAULT");
  }
}
