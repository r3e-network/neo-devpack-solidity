// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// Each method returns what `abi.encode` produces for one argument layout, so
/// a harness can compare the bytes against solc's own output for the same call.
/// Mirrors scripts/abi_ref/Enc.sol.
contract AbiEncodeProbe {
    struct Inner { uint256 a; bool b; }
    struct Outer { Inner inner; uint256 c; }
    struct Dyn   { uint256 a; bytes data; }
    struct Mixed { uint256 a; string s; uint256 b; }

    function encEmpty() external pure returns (bytes memory) {
        return abi.encode();
    }
    function encFlat(uint256 v) external pure returns (bytes memory) {
        return abi.encode(v);
    }
    function encScalars(uint256 a, address b, bool c) external pure returns (bytes memory) {
        return abi.encode(a, b, c);
    }
    function encStaticStruct(Inner memory o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encNestedStruct(Outer memory o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encDynStruct(Dyn memory o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encMixed(Mixed memory o) external pure returns (bytes memory) {
        return abi.encode(o);
    }
    function encBytes(bytes memory b) external pure returns (bytes memory) {
        return abi.encode(b);
    }
    function encString(string memory s) external pure returns (bytes memory) {
        return abi.encode(s);
    }
    function encArr(uint256[] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encStructArr(Inner[] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encBytesArr(bytes[] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encNestedArr(uint256[][] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encStringArr(string[] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encMulti(uint256 x, bytes memory b, Inner memory o) external pure returns (bytes memory) {
        return abi.encode(x, b, o);
    }
    function encTwoDynamic(bytes memory a, string memory b) external pure returns (bytes memory) {
        return abi.encode(a, b);
    }
    function encDynAndStatic(bytes memory a, uint256 b) external pure returns (bytes memory) {
        return abi.encode(a, b);
    }
    function encStructArrDyn(Dyn[] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    /// A fixed-size array is a STATIC ABI type: the EVM inline layout is one
    /// word per element, with no offset and no length prefix — unlike
    /// `encArr`, whose `uint256[]` argument takes the dynamic wrapper.
    function encFixed2(uint256[2] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    function encFixedNested(uint256[2][3] memory a) external pure returns (bytes memory) {
        return abi.encode(a);
    }
    /// A static argument never takes a head offset, so the fixed array stays
    /// inline while `b` keeps its offset+tail.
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
}
