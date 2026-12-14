// Authoritative solc 0.8.30 behaviour for `address.call` / `address.staticcall`:
// the (bool, bytes) wrapping AND the returndata bytes, for success, empty
// return, revert-with-reason and bare-revert targets.
//
// Needs real cross-contract state, so this deploys CallTarget and CallProbe
// into a SimpleStateManager and lets the EVM route the inner CALL itself.
//
// Writes call.json; the Python harness reads it. Never hand-transcribe.
const fs = require("fs");
const path = require("path");
const NM = path.join(__dirname, "..", "..", "target", "compat", "node_modules");
const solc = require(path.join(NM, "solc"));
const { createEVM } = require(path.join(NM, "@ethereumjs", "evm"));
const { SimpleStateManager } = require(path.join(NM, "@ethereumjs", "statemanager"));
const { Common, Mainnet, Hardfork } = require(path.join(NM, "@ethereumjs", "common"));
const { createAddressFromString, Account } = require(path.join(NM, "@ethereumjs", "util"));
const { keccak256 } = require(path.join(NM, "js-sha3"));

const source = fs.readFileSync(path.join(__dirname, "Call.sol"), "utf8");
const out = JSON.parse(solc.compile(JSON.stringify({
  language: "Solidity",
  sources: { "Call.sol": { content: source } },
  settings: { evmVersion: "cancun", outputSelection: { "*": { "*": ["evm.bytecode.object", "evm.deployedBytecode.object", "abi"] } } },
})));
const errs = (out.errors || []).filter((e) => e.severity === "error");
if (errs.length) { errs.forEach((e) => console.error(e.formattedMessage)); process.exit(1); }

const C = out.contracts["Call.sol"];
const targetArt = C.CallTarget, probeArt = C.CallProbe;
const fnOf = (art, n) => art.abi.find((x) => x.type === "function" && x.name === n);
const canon = (t) => {
  if (t.type === "tuple") return "(" + t.components.map(canon).join(",") + ")";
  if (t.type === "tuple[]") return "(" + t.components.map(canon).join(",") + ")[]";
  return t.type;
};
const selectorOf = (art, n) => {
  const f = fnOf(art, n);
  return keccak256(`${f.name}(${f.inputs.map(canon).join(",")})`).slice(0, 8);
};

const word = (v) => Buffer.from(BigInt(v).toString(16).padStart(64, "0"), "hex");
const addrWord = (hex) => { const b = Buffer.from(hex.replace(/^0x/, ""), "hex"); const r = Buffer.alloc(32); b.copy(r, 12); return r; };

function encodeCall(art, name, args) {
  const sel = Buffer.from(selectorOf(art, name), "hex");
  const heads = args.map((a) => (a.type === "address" ? addrWord(a.value) : word(a.value)));
  return Buffer.concat([sel, ...heads]);
}

// Decode an ABI `(bool, bytes)` return value.
function decodeBoolBytes(rv) {
  if (rv.length === 0) return { ok: false, data: "" };
  const ok = BigInt("0x" + rv.subarray(0, 32).toString("hex")) !== 0n;
  const off = Number(BigInt("0x" + rv.subarray(32, 64).toString("hex")));
  const len = Number(BigInt("0x" + rv.subarray(off, off + 32).toString("hex")));
  return { ok, data: rv.subarray(off + 32, off + 32 + len).toString("hex") };
}

const PROBES = [
  ["cFlat", [{ type: "uint256", value: 5 }]],
  ["cBool", []],
  ["cAddr", []],
  ["cBytes", []],
  ["cString", []],
  ["cArr", []],
  ["cStruct", []],
  ["cTwo", []],
  ["cNothing", []],
  ["cRevert", []],
  ["cRevertEmpty", []],
  ["cStaticFlat", [{ type: "uint256", value: 5 }]],
  ["cStaticStruct", []],
  ["cStaticRevert", []],
];

(async () => {
  const common = new Common({ chain: Mainnet, hardfork: Hardfork.Cancun });
  const stateManager = new SimpleStateManager();
  const evm = await createEVM({ common, stateManager });

  const deployer = createAddressFromString("0x" + "11".repeat(20));
  const targetAddr = createAddressFromString("0x" + "22".repeat(20));
  const probeAddr = createAddressFromString("0x" + "33".repeat(20));

  await evm.stateManager.putAccount(deployer, new Account(0n, 10n ** 20n));

  async function deploy(art, addr) {
    const res = await evm.runCall({
      caller: deployer, origin: deployer, to: undefined, value: 0n,
      gasLimit: 30_000_000n, data: Buffer.from(art.evm.bytecode.object, "hex"),
    });
    if (res.execResult.exceptionError) {
      throw new Error("deploy failed: " + res.execResult.exceptionError.error);
    }
    await evm.stateManager.putCode(addr, res.execResult.returnValue);
    return addr;
  }
  await deploy(targetArt, targetAddr);
  await deploy(probeArt, probeAddr);

  const result = {};
  for (const [name, args] of PROBES) {
    const data = encodeCall(probeArt, name, [
      { type: "address", value: targetAddr.toString() }, ...args,
    ]);
    const res = await evm.runCall({
      caller: deployer, origin: deployer, to: probeAddr, value: 0n,
      gasLimit: 30_000_000n, data,
    });
    if (res.execResult.exceptionError) {
      // The probe itself reverted — record that rather than aborting, so the
      // harness can tell "probe reverted" from "inner call reverted".
      result[name] = { probeReverted: true, error: res.execResult.exceptionError.error };
      continue;
    }
    result[name] = decodeBoolBytes(Buffer.from(res.execResult.returnValue));
  }

  fs.writeFileSync(path.join(__dirname, "call.json"), JSON.stringify(result, null, 2) + "\n");
  console.log("wrote call.json with " + Object.keys(result).length + " probes");
})();
