// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// Twin of tests/fixtures/solidity_compat/AbiEncodeProbe.sol. Each method
/// returns what `abi.encode` produces for one argument layout, so the harness
/// can compare against the compiler's output byte-for-byte.
contract EncProbe {
    struct Inner { uint256 a; bool b; }
    struct Outer { Inner inner; uint256 c; }
    struct Dyn   { uint256 a; bytes data; }
    struct Mixed { uint256 a; string s; uint256 b; }
    struct FixedS { uint256 a; uint256[2] b; }
    struct FixedOuter { FixedS inner; uint256 z; }
    struct FixedMixed { uint256[2] b; string s; }
    struct FixedList { FixedS[2] list; uint256 z; }

    function encEmpty() external pure returns (bytes memory) {
        return abi.encode();
    }
    function encFlat(uint256 v) external pure returns (bytes memory) {
        return abi.encode(v);
    }
    function encScalars(uint256 a, address b, bool c) external pure returns (bytes memory) {
        return abi.encode(a, b, c);
    }
    function encStaticStruct(Inner calldata o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encNestedStruct(Outer calldata o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encDynStruct(Dyn calldata o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encMixed(Mixed calldata o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encBytes(bytes calldata b) external pure returns (bytes memory) {
        return abi.encode(b);
    }
    function encString(string calldata s) external pure returns (bytes memory) {
        return abi.encode(s);
    }
    function encArr(uint256[] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encStructArr(Inner[] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encBytesArr(bytes[] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encNestedArr(uint256[][] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encStringArr(string[] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encMulti(uint256 x, bytes calldata b, Inner calldata o) external pure returns (bytes memory) {
        return abi.encode(x, b, o);
    }
    function encTwoDynamic(bytes calldata a, string calldata b) external pure returns (bytes memory) {
        return abi.encode(a, b);
    }
    function encDynAndStatic(bytes calldata a, uint256 b) external pure returns (bytes memory) {
        return abi.encode(a, b);
    }
    function encStructArrDyn(Dyn[] calldata a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    /// A fixed-size array is a STATIC ABI type: solc inlines one word per
    /// element with no offset and no length prefix. `uint256[]` above is the
    /// contrast — same value, different layout.
    function encFixed2(uint256[2] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encFixedNested(uint256[2][3] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    /// A static argument never takes a head offset, so the fixed array stays
    /// inline while the `bytes` argument keeps its offset+tail.
    function encFixedAndDynamic(uint256[2] memory a, bytes memory b) external pure returns (bytes memory) {
        return abi.encode(a, b);
    }
    function encFixedAndStatic(uint256[2] memory a, uint256 x) external pure returns (bytes memory) {
        return abi.encode(a, x);
    }
    /// Bounds must come from the local's declaration, not a parameter.
    function encFixedLocal() external pure returns (bytes memory) {
        uint256[2] memory a;
        a[0] = 1;
        a[1] = 2;
        return abi.encode(a);
    }
    /// A struct field declared as a fixed-size array is itself a STATIC ABI
    /// type: inline words, no offset, no length prefix.
    function encStructFixed() external pure returns (bytes memory) {
        FixedS memory s;
        s.a = 1;
        s.b[0] = 2;
        s.b[1] = 3;
        return abi.encode(s);
    }
    function encStructFixedNested() external pure returns (bytes memory) {
        FixedOuter memory o;
        o.inner.a = 1;
        o.inner.b[0] = 2;
        o.inner.b[1] = 3;
        o.z = 4;
        return abi.encode(o);
    }
    /// Fixed-array field beside a dynamic field: the fixed array is inline in
    /// the head, the `string` keeps an offset word and its tail.
    function encStructFixedMixed() external pure returns (bytes memory) {
        FixedMixed memory m;
        m.b[0] = 1;
        m.b[1] = 2;
        m.s = "hi";
        return abi.encode(m);
    }
    /// A dynamic array whose static struct element contains a fixed array:
    /// each element is inline at 3 words, with no per-element offset.
    function encStructFixedArr() external pure returns (bytes memory) {
        FixedS[] memory a = new FixedS[](2);
        a[0].a = 1;
        a[0].b[0] = 2;
        a[0].b[1] = 3;
        a[1].a = 4;
        a[1].b[0] = 5;
        a[1].b[1] = 6;
        return abi.encode(a);
    }
    function encStructFixedParam(FixedS calldata s) external pure returns (bytes memory) {
        return abi.encode(s);
    }
    /// Decode solc's canonical bytes for `FixedS{1, [2, 3]}` into the struct
    /// and re-encode it; a wrong inline decode changes the payload or faults.
    function decStructFixed() external pure returns (bytes memory) {
        bytes memory raw = hex"000000000000000000000000000000000000000000000000000000000000000100000000000000000000000000000000000000000000000000000000000000020000000000000000000000000000000000000000000000000000000000000003";
        FixedS memory s = abi.decode(raw, (FixedS));
        s.a = s.a + s.b[0];
        return abi.encode(s);
    }
    /// Decode the mixed struct layout (fixed array inline in the head beside
    /// the string offset) and re-encode it.
    function decStructFixedMixed() external pure returns (bytes memory) {
        bytes memory raw = hex"000000000000000000000000000000000000000000000000000000000000002000000000000000000000000000000000000000000000000000000000000000010000000000000000000000000000000000000000000000000000000000000002000000000000000000000000000000000000000000000000000000000000006000000000000000000000000000000000000000000000000000000000000000026869000000000000000000000000000000000000000000000000000000000000";
        FixedMixed memory m = abi.decode(raw, (FixedMixed));
        m.b[1] = m.b[0] + m.b[1];
        return abi.encode(m);
    }
    /// A fixed-size field whose leaf is itself an all-static struct with a
    /// fixed array field: 2 * (1 + 2) inline words + the trailing scalar.
    function encStructFixedList() external pure returns (bytes memory) {
        FixedList memory h;
        h.list[0].a = 1;
        h.list[0].b[0] = 2;
        h.list[0].b[1] = 3;
        h.list[1].a = 4;
        h.list[1].b[0] = 5;
        h.list[1].b[1] = 6;
        h.z = 7;
        return abi.encode(h);
    }
}
