// Reference outputs for cases that do not depend on constructor state.
// Use a separate tool installation to keep each OpenZeppelin tree unchanged.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const [tools, ...roots] = process.argv.slice(2);
if (!tools || !roots.length) {
  throw new Error("Usage: node scripts/check_openzeppelin_evm.mjs <tools-prefix> <node_modules> ...");
}
const requireTool = createRequire(resolve(tools, "package.json"));
const solc = requireTool("solc");
const { createEVM } = requireTool("@ethereumjs/evm");
const { Account, createAddressFromString } = requireTool("@ethereumjs/util");
const fixtures = fileURLToPath(new URL("../tests/fixtures/solidity_compat/", import.meta.url));
const read = (path) => readFileSync(path, "utf8");
const cases = JSON.parse(read(join(fixtures, "evm_cases.json")));
const address = createAddressFromString("0x1111111111111111111111111111111111111111");

console.log("solc", solc.version());
for (const root of roots) {
  const pkg = join(root, "@openzeppelin/contracts");
  const version = JSON.parse(read(join(pkg, "package.json"))).version;
  const wide = read(join(pkg, "utils/structs/Checkpoints.sol")).includes("struct Trace256");
  const calldata = read(join(pkg, "utils/cryptography/SignatureChecker.sol"))
    .includes("function isValidERC1271SignatureNowCalldata(");
  const names = Object.keys(cases).filter((name) =>
    (name !== "WideHistory" || wide) && (name !== "SignatureCalldata" || calldata));
  assert(names.length > 0);
  const sources = {};
  for (const name of [...names, "SignatureClient", "TokenClient"]) {
    const file = name + ".sol";
    sources[file] = { content: read(join(fixtures, file)) };
  }
  const input = {
    language: "Solidity",
    sources,
    settings: {
      optimizer: { enabled: true },
      outputSelection: { "*": { "*": ["evm.deployedBytecode.object", "evm.methodIdentifiers"] } },
    },
  };
  const output = JSON.parse(solc.compile(JSON.stringify(input), {
    import: (path) => ({ contents: read(join(root, path)) }),
  }));
  for (const msg of output.errors ?? []) {
    if (msg.severity === "error") throw new Error(msg.formattedMessage);
  }

  for (const name of names) {
    const artifact = output.contracts[name + ".sol"][name].evm;
    const evm = await createEVM();
    await evm.stateManager.putAccount(address, new Account());
    // Self-calls must resolve the same runtime code as the entry point.
    await evm.stateManager.putCode(address, Buffer.from(artifact.deployedBytecode.object, "hex"));
    const result = await evm.runCode({
      to: address,
      code: Buffer.from(artifact.deployedBytecode.object, "hex"),
      data: Buffer.from(artifact.methodIdentifiers["run()"], "hex"),
      gasLimit: 100_000_000n,
    });
    const label = version + " " + name;
    if (result.exceptionError) throw new Error(label + " " + result.exceptionError.error);
    assert.equal(result.returnValue.length, 32, label);
    const value = BigInt("0x" + Buffer.from(result.returnValue).toString("hex"));
    assert.equal(value, BigInt(cases[name]), label);
    console.log(label, value.toString());
    if (name === "SignatureProbe" || name === "Coins") {
      const [caller, expected] = name === "Coins" ? ["TokenClient", 2309n] : ["SignatureClient", 1271n];
      const client = output.contracts[caller + ".sol"][caller].evm;
      const from = createAddressFromString("0x2222222222222222222222222222222222222222");
      const peer = await evm.runCode({
        to: from,
        code: Buffer.from(client.deployedBytecode.object, "hex"),
        data: Buffer.from(client.methodIdentifiers["run()"], "hex"),
        gasLimit: 100_000_000n,
      });
      assert.ifError(peer.exceptionError);
      assert.equal(peer.returnValue.length, 32);
      assert.equal(BigInt("0x" + Buffer.from(peer.returnValue).toString("hex")), expected, caller);
      console.log(version, caller, expected.toString());
    }
  }
}
