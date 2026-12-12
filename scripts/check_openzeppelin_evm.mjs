// Reference outputs for the Solidity fixtures exercised in Neo Express.
// Use a separate tool installation to keep each OpenZeppelin tree unchanged.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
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
const views = JSON.parse(read(join(fixtures, "view_cases.json")));
const word = (n) => n.toString(16).padStart(64, "0");
const address = createAddressFromString("0x1111111111111111111111111111111111111111");

console.log("solc", solc.version());
for (const root of roots) {
  const pkg = join(root, "@openzeppelin/contracts");
  const version = JSON.parse(read(join(pkg, "package.json"))).version;
  const wide = read(join(pkg, "utils/structs/Checkpoints.sol")).includes("struct Trace256");
  const calldata = read(join(pkg, "utils/cryptography/SignatureChecker.sol"))
    .includes("function isValidERC1271SignatureNowCalldata(");
  const decode = read(join(pkg, "utils/Base64.sol")).includes("function decode(");
  const forwarding = existsSync(join(pkg, "utils/LowLevelCall.sol"));
  const names = Object.keys(cases).filter((name) =>
    (name !== "DecodedText" || decode) && (name !== "ForwardCalls" || forwarding) &&
    (name !== "WideHistory" || wide) && (name !== "SignatureCalldata" || calldata));
  assert(names.length > 0);
  const viewNames = Object.keys(views).filter((name) =>
    name !== "AuthView" || existsSync(join(pkg, "utils/cryptography/WebAuthn.sol")));
  const sources = {};
  const assets = [["DecimalsAsset", 6n], ["FallbackAsset", 18n]];
  for (const name of [...names, ...viewNames, "P256Probe", "SignatureClient", "TokenClient", "VaultCheck", ...assets.map(([name]) => name)]) {
    const file = name + ".sol";
    sources[file] = { content: read(join(fixtures, file)) };
  }
  const input = {
    language: "Solidity",
    sources,
    settings: {
      optimizer: { enabled: true },
      outputSelection: {
        "*": { "*": ["evm.deployedBytecode.object", "evm.methodIdentifiers"] },
        "VaultCheck.sol": { "VaultCheck": ["evm.bytecode.object"] },
      },
    },
  };
  const output = JSON.parse(solc.compile(JSON.stringify(input), {
    import: (path) => ({ contents: read(join(root, path)) }),
  }));
  for (const msg of output.errors ?? []) {
    if (msg.severity === "error") throw new Error(msg.formattedMessage);
  }

  // Osaka activates the P256VERIFY precompile. Exercise the same digest
  // and public-key vectors against the unmodified Solidity libraries.
  {
    const { Common, Mainnet, Hardfork } = requireTool("@ethereumjs/common");
    const common = new Common({ chain: Mainnet, hardfork: Hardfork.Osaka });
    assert(common.isActivatedEIP(7951));
    const evm = await createEVM({ common });
    const artifact = output.contracts["P256Probe.sol"].P256Probe.evm;
    const code = Buffer.from(artifact.deployedBytecode.object, "hex");
    const vectors = JSON.parse(read(join(fixtures, "p256_cases.json")));
    for (const [name, words, raw, proper, onCurve] of vectors) {
      for (const [method, args, expected] of [
        ["raw", [...words, word(160), word(32)], raw ? 3201 : 99],
        ["direct", words, raw ? 32 : 0],
        ["onCurve", words.slice(3), onCurve],
        ["nativeCheck", words, proper],
        ["verify", words, proper],
      ]) {
        const types = args.map((_, i) => i < 5 ? "bytes32" : "uint256");
        const selector = artifact.methodIdentifiers[method + "(" + types.join(",") + ")"];
        const data = Buffer.from(selector + args.join(""), "hex");
        const result = await evm.runCode({ to: address, code, data, gasLimit: 100_000_000n });
        const label = version + " P256Probe " + method + " " + name;
        assert.ifError(result.exceptionError);
        assert.equal(Buffer.from(result.returnValue).toString("hex"), word(BigInt(expected)), label);
        console.log(label, expected);
      }
    }
  }

  for (const name of viewNames) {
    const artifact = output.contracts[name + ".sol"][name].evm;
    const evm = await createEVM();
    const code = Buffer.from(artifact.deployedBytecode.object, "hex");
    for (const [method, hex, expected] of views[name]) {
      const selector = artifact.methodIdentifiers[method + "(bytes)"];
      const encoded = selector + word(32) + word(hex.length / 2) + hex.padEnd(Math.ceil(hex.length / 64) * 64, "0");
      const result = await evm.runCode({ to: address, code, data: Buffer.from(encoded, "hex"), gasLimit: 100_000_000n });
      const label = version + " " + name + "." + method;
      if (expected === null) {
        assert.equal(result.exceptionError?.error, "revert", label);
      } else {
        assert.equal(result.exceptionError, undefined, label);
        assert.equal(result.returnValue.length, 32, label);
        assert.equal(BigInt("0x" + Buffer.from(result.returnValue).toString("hex")), BigInt(expected), label);
      }
    }
    console.log(version, name, views[name].length, "calldata cases");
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

  // ERC4626 caches its asset precision during construction. Execute the
  // actual init code against each asset before querying the deployed vault.
  const vault = output.contracts["VaultCheck.sol"].VaultCheck.evm;
  const vaultAddress = createAddressFromString("0x2222222222222222222222222222222222222222");
  for (const [name, expected] of assets) {
    const asset = output.contracts[name + ".sol"][name].evm;
    const evm = await createEVM();
    await evm.stateManager.putAccount(address, new Account());
    await evm.stateManager.putCode(address, Buffer.from(asset.deployedBytecode.object, "hex"));
    await evm.stateManager.putAccount(vaultAddress, new Account());
    const init = await evm.runCode({
      to: vaultAddress,
      code: Buffer.from(vault.bytecode.object, "hex"),
      gasLimit: 100_000_000n,
    });
    assert.ifError(init.exceptionError);
    const result = await evm.runCode({
      to: vaultAddress,
      code: init.returnValue,
      data: Buffer.from(vault.methodIdentifiers["run()"], "hex"),
      gasLimit: 100_000_000n,
    });
    assert.ifError(result.exceptionError);
    assert.equal(result.returnValue.length, 32);
    const actual = BigInt("0x" + Buffer.from(result.returnValue).toString("hex"));
    assert.equal(actual, expected, name);
    console.log(version, "VaultCheck", name, actual.toString());
  }
}
