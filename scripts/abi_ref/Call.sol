// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// Target of the low-level call probes. Each method returns one shape so the
/// harness can compare the RETURNDATA a caller observes.
contract CallTarget {
    struct Inner { uint256 a; bool b; }

    function tFlat(uint256 v) external pure returns (uint256) { return v; }
    function tBool() external pure returns (bool) { return true; }
    function tAddr() external pure returns (address) { return address(0x1111111111111111111111111111111111111111); }
    function tBytes() external pure returns (bytes memory) { return "hello"; }
    function tString() external pure returns (string memory) { return "hi"; }
    function tArr() external pure returns (uint256[] memory) { uint256[] memory a = new uint256[](3); a[0]=1; a[1]=2; a[2]=3; return a; }
    function tStruct() external pure returns (Inner memory) { return Inner(1, true); }
    function tTwo() external pure returns (uint256, bool) { return (5, true); }
    function tNothing() external pure {}
    function tRevert() external pure { revert("boom"); }
    function tRevertEmpty() external pure { revert(); }
}

/// Returns what `address.call` / `address.staticcall` hand back, so the
/// harness can compare the (bool, bytes) wrapping and the returndata bytes.
contract CallProbe {
    function cFlat(address t, uint256 v) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tFlat(uint256)", v)); return (ok, data);
    }
    function cBool(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tBool()")); return (ok, data);
    }
    function cAddr(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tAddr()")); return (ok, data);
    }
    function cBytes(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tBytes()")); return (ok, data);
    }
    function cString(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tString()")); return (ok, data);
    }
    function cArr(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tArr()")); return (ok, data);
    }
    function cStruct(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tStruct()")); return (ok, data);
    }
    function cTwo(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tTwo()")); return (ok, data);
    }
    function cNothing(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tNothing()")); return (ok, data);
    }
    function cRevert(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tRevert()")); return (ok, data);
    }
    function cRevertEmpty(address t) external returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.call(abi.encodeWithSignature("tRevertEmpty()")); return (ok, data);
    }
    function cStaticFlat(address t, uint256 v) external view returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.staticcall(abi.encodeWithSignature("tFlat(uint256)", v)); return (ok, data);
    }
    function cStaticStruct(address t) external view returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.staticcall(abi.encodeWithSignature("tStruct()")); return (ok, data);
    }
    function cStaticRevert(address t) external view returns (bool, bytes memory) {
        (bool ok, bytes memory data) = t.staticcall(abi.encodeWithSignature("tRevert()")); return (ok, data);
    }
}
