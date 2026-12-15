// Authoritative solc 0.8.30 bytes for `abi.encode` across the layouts our
// compiler must match. Each probe method RETURNS the encoded bytes, so we read
// them straight off the EVM return value — no log decoding.
//
// Writes enc.json; the Python harness reads it. Never hand-transcribe these.
const fs = require("fs");
const path = require("path");
const NM = path.join(__dirname, "..", "..", "target", "compat", "node_modules");
const solc = require(path.join(NM, "solc"));
const { createEVM } = require(path.join(NM, "@ethereumjs", "evm"));
const { createAddressFromString } = require(path.join(NM, "@ethereumjs", "util"));
const { keccak256 } = require(path.join(NM, "js-sha3"));

const source = fs.readFileSync(path.join(__dirname, "Enc.sol"), "utf8");
const out = JSON.parse(solc.compile(JSON.stringify({
  language: "Solidity",
  sources: { "Enc.sol": { content: source } },
  settings: { evmVersion: "cancun", outputSelection: { "*": { "*": ["evm.deployedBytecode.object", "abi"] } } },
})));
const errs = (out.errors || []).filter((e) => e.severity === "error");
if (errs.length) { errs.forEach((e) => console.error(e.formattedMessage)); process.exit(1); }

const c = out.contracts["Enc.sol"].EncProbe;
const code = Buffer.from(c.evm.deployedBytecode.object, "hex");
const fnOf = (n) => c.abi.find((x) => x.type === "function" && x.name === n);
const canon = (t) => {
  if (t.type === "tuple") return "(" + t.components.map(canon).join(",") + ")";
  if (t.type === "tuple[]") return "(" + t.components.map(canon).join(",") + ")[]";
  return t.type;
};
const selectorOf = (n) => {
  const f = fnOf(n);
  return keccak256(`${f.name}(${f.inputs.map(canon).join(",")})`).slice(0, 8);
};

// ---- minimal calldata encoder for the CALL we make into the probe ---------
const word = (v) => Buffer.from(BigInt(v).toString(16).padStart(64, "0"), "hex");
const pad32 = (buf) => { const r = Buffer.alloc(Math.ceil(buf.length / 32) * 32); buf.copy(r); return r; };
const addrWord = (hex) => { const b = Buffer.from(hex.replace(/^0x/, ""), "hex"); const r = Buffer.alloc(32); b.copy(r, 12); return r; };

// A value is INLINE (occupies its slots in the head) or a TAIL (head holds one
// offset word). Static tuples inline at any depth; a tuple with a dynamic
// member, and any array, is a tail.
const enc = (type, v) => {
  if (type === "uint256") return { inline: word(v) };
  if (type === "bool") return { inline: word(v ? 1 : 0) };
  if (type === "address") return { inline: addrWord(v) };
  if (type === "bytes") return { tail: Buffer.concat([word(v.length), pad32(v)]) };
  if (type === "string") return { tail: Buffer.concat([word(v.length), pad32(Buffer.from(v, "utf8"))]) };
  if (type === "uint256[]") return { tail: Buffer.concat([word(v.length), ...v.map(word)]) };
  // A fixed-size array is a static type: its slots are INLINE in the head, with
  // no offset word and no length prefix.
  if (type === "uint256[2]") return { inline: Buffer.concat(v.map(word)) };
  if (type === "uint256[2][3]") {
    return { inline: Buffer.concat(v.flat().map(word)) };
  }
  if (type === "bytes[]" || type === "string[]") {
    const n = v.length;
    let off = 32 * n; const offs = [];
    for (const b of v) { offs.push(word(off)); off += 32 + pad32(b).length; }
    return { tail: Buffer.concat([word(n), ...offs, ...v.map((b) => Buffer.concat([word(b.length), pad32(b)]))]) };
  }
  if (type === "uint256[][]") {
    // outer length, then one offset per inner array relative to the element
    // head area (which starts after the outer length word).
    const n = v.length;
    let off = 32 * n; const offs = []; const bodies = [];
    for (const inner of v) {
      offs.push(word(off));
      const body = Buffer.concat([word(inner.length), ...inner.map(word)]);
      bodies.push(body); off += body.length;
    }
    return { tail: Buffer.concat([word(n), ...offs, ...bodies]) };
  }
  if (type === "tuple") return v.static ? { inline: v.bytes } : { tail: v.bytes };
  if (type === "tuple[]") {
    const n = v.length;
    if (v.every((e) => e.static)) return { tail: Buffer.concat([word(n), ...v.map((e) => e.bytes)]) };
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

const A = "0x" + "11".repeat(20);
const inner = { static: true,  bytes: Buffer.concat([word(1), word(1)]) };
const outer = { static: true,  bytes: Buffer.concat([word(1), word(1), word(7)]) };
const dyn   = { static: false, bytes: Buffer.concat([word(1), word(64), word(3), pad32(Buffer.from("abc"))]) };
const mixed = { static: false, bytes: Buffer.concat([word(1), word(96), word(9), word(2), pad32(Buffer.from("hi"))]) };

const CASES = [
  ["encEmpty",        []],
  ["encFlat",         [["uint256", 5]]],
  ["encScalars",      [["uint256", 5], ["address", A], ["bool", true]]],
  ["encStaticStruct", [["tuple", inner]]],
  ["encNestedStruct", [["tuple", outer]]],
  ["encDynStruct",    [["tuple", dyn]]],
  ["encMixed",        [["tuple", mixed]]],
  ["encBytes",        [["bytes", Buffer.from("hello")]]],
  ["encString",       [["string", "hi"]]],
  ["encArr",          [["uint256[]", [1, 2, 3]]]],
  ["encStructArr",    [["tuple[]", [inner, inner]]]],
  ["encBytesArr",     [["bytes[]", [Buffer.from("ab"), Buffer.from("cde")]]]],
  ["encNestedArr",    [["uint256[][]", [[1, 2], [3]]]]],
  ["encStringArr",    [["string[]", [Buffer.from("ab"), Buffer.from("cde")]]]],
  ["encMulti",        [["uint256", 5], ["bytes", Buffer.from("hi")], ["tuple", inner]]],
  ["encTwoDynamic",   [["bytes", Buffer.from("ab")], ["string", Buffer.from("cde")]]],
  ["encDynAndStatic", [["bytes", Buffer.from("ab")], ["uint256", 9]]],
  ["encStructArrDyn", [["tuple[]", [dyn, dyn]]]],
  ["encFixed2",       [["uint256[2]", [1, 2]]]],
  ["encFixedNested",  [["uint256[2][3]", [[1, 2], [3, 4], [5, 6]]]]],
  ["encFixedAndDynamic", [["uint256[2]", [1, 2]], ["bytes", Buffer.from("hi")]]],
  ["encFixedAndStatic",  [["uint256[2]", [1, 2]], ["uint256", 9]]],
  ["encFixedLocal",   []],
  ["encStructFixed",  []],
  ["encStructFixedNested", []],
  ["encStructFixedMixed",  []],
  ["encStructFixedArr",    []],
  ["encStructFixedParam", [["tuple", { static: true, bytes: Buffer.concat([word(1), word(2), word(3)]) }]]],
  ["decStructFixed",      []],
  ["decStructFixedMixed", []],
  ["encStructFixedList",  []],
];

(async () => {
  const evm = await createEVM();
  const addr = createAddressFromString("0x" + "11".repeat(20));
  const result = {};
  for (const [name, args] of CASES) {
    const data = encodeCall(name, args);
    const res = await evm.runCode({ code, address: addr, caller: addr, origin: addr, gasLimit: 30_000_000n, data });
    if (res.exceptionError) { console.error("EXCEPTION " + name + ": " + res.exceptionError.error); process.exit(1); }
    const rv = Buffer.from(res.returnValue);
    const len = Number(BigInt("0x" + rv.subarray(32, 64).toString("hex")));
    result[name] = rv.subarray(64, 64 + len).toString("hex");
  }
  fs.writeFileSync(path.join(__dirname, "enc.json"), JSON.stringify(result, null, 2) + "\n");
  console.log("wrote enc.json with " + Object.keys(result).length + " layouts");
})();
