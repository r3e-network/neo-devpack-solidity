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
}
