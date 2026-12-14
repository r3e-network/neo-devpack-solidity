// Authoritative solc 0.8.30 calldata for abi.encodeWithSelector /
// encodeWithSignature. Each probe function RETURNS the encoded bytes, so we
// read them straight off the EVM return value — no log decoding.
const fs = require("fs");
const path = require("path");
const solc = require(path.join(__dirname, "..", "..", "target", "compat", "node_modules", "solc"));
const { createEVM } = require(path.join(__dirname, "..", "..", "target", "compat", "node_modules", "@ethereumjs", "evm"));
const { createAddressFromString } = require(path.join(__dirname, "..", "..", "target", "compat", "node_modules", "@ethereumjs", "util"));
const { keccak256 } = require(path.join(__dirname, "..", "..", "target", "compat", "node_modules", "js-sha3"));

const source = fs.readFileSync(path.join(__dirname, "Sel.sol"), "utf8");
const out = JSON.parse(solc.compile(JSON.stringify({
  language: "Solidity",
  sources: { "Sel.sol": { content: source } },
  settings: { evmVersion: "cancun", outputSelection: { "*": { "*": ["evm.deployedBytecode.object", "abi"] } } },
})));
const errs = (out.errors || []).filter((e) => e.severity === "error");
if (errs.length) { errs.forEach((e) => console.log(e.formattedMessage)); process.exit(1); }

const c = out.contracts["Sel.sol"].SelProbe;
const code = Buffer.from(c.evm.deployedBytecode.object, "hex");
const fnOf = (n) => c.abi.find((x) => x.type === "function" && x.name === n);
// solc reports tuple inputs as type "tuple"; the selector uses the CANONICAL
// form, e.g. "(uint256,bool)". Recurse through components.
const canon = (t) => {
  if (t.type === "tuple") return "(" + t.components.map(canon).join(",") + ")";
  if (t.type === "tuple[]") return "(" + t.components.map(canon).join(",") + ")[]";
  return t.type;
};
const selectorOf = (n) => {
  const f = fnOf(n);
  return keccak256(`${f.name}(${f.inputs.map(canon).join(",")})`).slice(0, 8);
};

// ---- minimal ABI encoder for the CALL we make into the probe --------------
const word = (v) => Buffer.from(BigInt(v).toString(16).padStart(64, "0"), "hex");
const pad32 = (buf) => {
  const r = Buffer.alloc(Math.ceil(buf.length / 32) * 32);
  buf.copy(r);
  return r;
};
// A value is either INLINE (occupies its slots in the head) or a TAIL
// (head holds one offset word). Static tuples inline at any depth; a tuple
// with a dynamic member, and any array, is a tail.
const enc = (type, v) => {
  if (type === "uint256") return { inline: word(v) };
  if (type === "bytes") return { tail: Buffer.concat([word(v.length), pad32(v)]) };
  if (type === "uint256[]") return { tail: Buffer.concat([word(v.length), ...v.map(word)]) };
  if (type === "bytes[]") return { tail: (() => {
    const n = v.length, hsz = 32 * n;
    let off = hsz; const offs = [];
    for (const b of v) { offs.push(word(off)); off += 32 + pad32(b).length; }
    return Buffer.concat([word(n), ...offs, ...v.map((b) => Buffer.concat([word(b.length), pad32(b)]))]);
  })() };
  if (type === "tuple") return v.static ? { inline: v.bytes } : { tail: v.bytes };
  if (type === "tuple[]") {
    // Static elements INLINE in the element head area (no offset words);
    // a dynamic element gets one offset word relative to that head area,
    // which starts AFTER the length word.
    const n = v.length;
    if (v.every((e) => e.static)) {
      return { tail: Buffer.concat([word(n), ...v.map((e) => e.bytes)]) };
    }
    let off = 32 * n; const offs = [];
    for (const e of v) { offs.push(word(off)); off += e.bytes.length; }
    return { tail: Buffer.concat([word(n), ...offs, ...v.map((e) => e.bytes)]) };
  }
  throw new Error("unhandled " + type);
};

function encodeCall(name, args) {
  const sel = Buffer.from(selectorOf(name), "hex");
  const parts = args.map(([t, v]) => enc(t, v));
  const headSize = parts.reduce((a, p) => a + (p.inline ? p.inline.length : 32), 0);
  const heads = [];
  let off = headSize;
  for (const p of parts) {
    if (p.inline) heads.push(p.inline);
    else { heads.push(word(off)); off += p.tail.length; }
  }
  return Buffer.concat([sel, ...heads, ...parts.filter((p) => !p.inline).map((p) => p.tail)]);
}

const inner = { static: true,  bytes: Buffer.concat([word(1), word(1)]) };          // {a:1,b:true}
const outer = { static: true,  bytes: Buffer.concat([word(1), word(1), word(7)]) };   // {inner:{1,true},c:7}
const dyn   = { static: false, bytes: Buffer.concat([word(1), word(64), word(3), pad32(Buffer.from("abc"))]) };
const mixed = { static: false, bytes: Buffer.concat([word(1), word(96), word(9), word(2), pad32(Buffer.from("hi"))]) };

const CASES = [
  ["selFlat",          [["uint256", 5]]],
  ["selStaticStruct",  [["tuple", inner]]],
  ["selNestedStruct",  [["tuple", outer]]],
  ["selDynStruct",     [["tuple", dyn]]],
  ["selMixed",         [["tuple", mixed]]],
  ["selArr",           [["uint256[]", [1, 2, 3]]]],
  ["selStructArr",     [["tuple[]", [inner, inner]]]],
  ["selBytesArr",      [["bytes[]", [Buffer.from("ab"), Buffer.from("cde")]]]],
  ["selBytes",         [["bytes", Buffer.from("hello")]]],
  ["selMulti",         [["uint256", 5], ["bytes", Buffer.from("hi")], ["tuple", inner]]],
  ["sigNestedStruct",  [["tuple", outer]]],
  ["sigDynStruct",     [["tuple", dyn]]],
  ["sigStructArr",     [["tuple[]", [inner, inner]]]],
  ["sigBytesArr",      [["bytes[]", [Buffer.from("ab"), Buffer.from("cde")]]]],
  ["sigMulti",         [["uint256", 5], ["bytes", Buffer.from("hi")], ["tuple", inner]]],
];

(async () => {
  const evm = await createEVM();
  const addr = createAddressFromString("0x" + "11".repeat(20));
  const out = {};
  for (const [name, args] of CASES) {
    const data = encodeCall(name, args);
    const res = await evm.runCode({ code, address: addr, caller: addr, origin: addr, gasLimit: 30_000_000n, data });
    if (res.exceptionError) { console.error("EXCEPTION " + name + ": " + res.exceptionError.error); process.exit(1); }
    const rv = Buffer.from(res.returnValue);
    // return is ABI-encoded bytes: offset(32) || length(32) || data
    const len = Number(BigInt("0x" + rv.subarray(32, 64).toString("hex")));
    out[name] = rv.subarray(64, 64 + len).toString("hex");
  }
  // Written as JSON so the Python harness reads solc's bytes verbatim.
  // Never hand-transcribe these into the harness.
  fs.writeFileSync(path.join(__dirname, "sel.json"), JSON.stringify(out, null, 2) + "\n");
  console.log("wrote sel.json with " + Object.keys(out).length + " layouts");
})();
