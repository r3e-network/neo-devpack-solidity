// Reference execution for erc721a_collection_on_neoxp. Run the constructor
// and all state changes on the same EthereumJS VM and inspect the logs.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const [tools] = process.argv.slice(2);
if (!tools) throw new Error("Usage: node scripts/check_erc721a_evm.mjs <tools-prefix>");
const requireTool = createRequire(resolve(tools, "package.json"));
const solc = requireTool("solc");
const { createEVM } = requireTool("@ethereumjs/evm");
const { Account, createAddressFromString } = requireTool("@ethereumjs/util");
const source = new URL("../third_party/famous-contracts/samples/nft/ERC721A.sol", import.meta.url);
const input = {
  language: "Solidity",
  sources: { "ERC721A.sol": { content: readFileSync(source, "utf8") } },
  settings: {
    optimizer: { enabled: true, runs: 200 },
    outputSelection: { "*": { "*": ["evm.bytecode.object", "evm.methodIdentifiers"] } },
  },
};
const result = JSON.parse(solc.compile(JSON.stringify(input)));
for (const error of result.errors ?? []) {
  if (error.severity === "error") throw new Error(error.formattedMessage);
}
const artifact = result.contracts["ERC721A.sol"].ERC721ACollection.evm;
const evm = await createEVM();
const owner = "11".repeat(20);
const target = "22".repeat(20);
const operator = "ee".repeat(20);
const to = createAddressFromString("0x" + "33".repeat(20));
const caller = createAddressFromString("0x" + owner);
const options = { to, caller, origin: caller, gasLimit: 100_000_000n };
await evm.stateManager.putAccount(to, new Account());
const init = await evm.runCode({ ...options, code: Buffer.from(artifact.bytecode.object, "hex") });
assert.ifError(init.exceptionError);
await evm.stateManager.putCode(to, init.returnValue);
const word = (v) => v.toString(16).padStart(64, "0");
const transfer = "ddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";
const approval = "8c5be1e5ebec7d5bd14f71427d1e84f3dd0314c0f7b2291e5b200ac8c7c3b925";
async function call(method, args, expected) {
  const selector = artifact.methodIdentifiers[method];
  assert.ok(selector, method);
  const data = Buffer.from(selector + args.map(word).join(""), "hex");
  const out = await evm.runCode({ ...options, code: init.returnValue, data });
  assert.ifError(out.exceptionError);
  if (Array.isArray(expected)) {
    assert.equal(out.logs.length, expected.length, method);
    for (const [i, [address, topics, payload]] of out.logs.entries()) {
      assert.deepEqual(address, to.bytes);
      assert.equal(payload.length, 0);
      assert.deepEqual(topics.map((t) => Buffer.from(t).toString("hex")), expected[i].map(word));
    }
  } else {
    assert.equal(Buffer.from(out.returnValue).toString("hex"), word(expected), method);
  }
  console.log(method, ...args, Array.isArray(expected) ? expected.length + " logs" : expected);
}

console.log("solc", solc.version());
await call("mint(uint256)", [3], [1, 2, 3].map((id) => [transfer, 0, owner, id]));
await call("totalSupply()", [], 3);
await call("balanceOf(address)", [owner], 3);
await call("ownerOf(uint256)", [2], owner);
await call("getApproved(uint256)", [2], 0);
await call("approve(address,uint256)", [operator, 2], [[approval, owner, operator, 2]]);
await call("getApproved(uint256)", [2], operator);
await call("transferFrom(address,address,uint256)", [owner, target, 2], [[transfer, owner, target, 2]]);
await call("getApproved(uint256)", [2], 0);
for (const id of [1, 2, 3]) await call("ownerOf(uint256)", [id], id === 2 ? target : owner);
await call("balanceOf(address)", [owner], 2);
await call("balanceOf(address)", [target], 1);
await call("totalSupply()", [], 3);
