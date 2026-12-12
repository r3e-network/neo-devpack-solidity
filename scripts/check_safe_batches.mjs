// Use solc method identifiers independently of the Neo replay selector table.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

export async function checkSafeBatches({ solc, createEVM, Account, createAddressFromString, cache, fixture, word }) {
  const path = "@safe-global/safe-contracts/contracts/libraries/MultiSendCallOnly.sol";
  const input = {
    language: "Solidity",
    sources: {
      [path]: { content: readFileSync(join(cache, "node_modules", path), "utf8") },
      "BatchProbe.sol": { content: fixture("BatchProbe.sol") },
    },
    settings: { optimizer: { enabled: true }, outputSelection: { "*": { "*": ["evm.deployedBytecode", "evm.methodIdentifiers"] } } },
  };
  const compiled = JSON.parse(solc.compile(JSON.stringify(input)));
  for (const err of compiled.errors ?? []) if (err.severity === "error") throw new Error(err.formattedMessage);
  const engine = await createEVM();
  // Both contracts have no constructor or immutables.
  const batch = createAddressFromString("0x" + "93".repeat(20));
  const target = createAddressFromString("0x" + "ac".repeat(20));
  const other = createAddressFromString("0x" + "57".repeat(20));
  const probe = compiled.contracts["BatchProbe.sol"].BatchProbe.evm;
  for (const [address, evm] of [[batch, compiled.contracts[path].MultiSendCallOnly.evm], [target, probe], [other, probe]]) {
    await engine.stateManager.putAccount(address, new Account());
    await engine.stateManager.putCode(address, Buffer.from(evm.deployedBytecode.object, "hex"));
  }
  const id = probe.methodIdentifiers;
  const first = word("0x9c9d9e9fa0a1a2a3a4a5a6a7a8a9aaabacadaeaf");
  const second = word("0x0102030405060708090a0b0c0d0e0f1011121314");
  const transfer = id["transfer(address,uint256)"];
  const send = transfer + first + word(2);
  const record = id["record(uint256,bytes)"] + word(6) + word(64) + word(35) + "ff" + "00".repeat(33);
  const data = {
    transfer: send, approve: id["approve(address,uint256)"] + first + word(4),
    transferFrom: id["transferFrom(address,address,uint256)"] + first + second + word(5),
    false: transfer + first + word(3), revert: transfer + first + word(7),
    unknown: "ffffffff", value: send, delegate: send, invalid: send,
    dirty: transfer + "01" + first.slice(2) + word(2), short: send.slice(0, -2),
    record: record + "42" + "00".repeat(29), badRecord: record + "00".repeat(30),
  };
  function frame(action) {
    const receiver = action === "other" || action === "otherRevert" ? other : target;
    if (receiver === other) action = action === "other" ? "transfer" : "revert";
    const op = { delegate: "01", invalid: "02" }[action] ?? "00";
    return op + receiver.toString().slice(2) + word(action === "value" ? 1 : 0) + word(data[action].length / 2) + data[action];
  }
  async function call(payload, to = target) {
    const { execResult } = await engine.runCall({ to, data: Buffer.from(payload, "hex"), gasLimit: 10000000n });
    assert.ifError(execResult.exceptionError);
    return Buffer.from(execResult.returnValue).toString("hex");
  }
  const cases = JSON.parse(fixture("batch_flow.json"));
  for (const row of cases) {
    const packed = row.calls.map(frame).join("");
    const args = word(batch.toString()) + word(64) + word(packed.length / 2) + packed.padEnd(Math.ceil(packed.length / 64) * 64, "0");
    assert.equal(await call(id["attempt(address,bytes)"] + args), word(row.success), row.calls.join(","));
    assert.equal(await call(id["count()"]), word(row.count), row.calls.join(","));
    assert.equal(await call(id["count()"], other), word(row.other ?? 0), row.calls.join(","));
  }
  console.log(cases.length, "Safe MultiSendCallOnly cases passed");
}
