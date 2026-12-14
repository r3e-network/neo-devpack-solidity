// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// Each method returns the calldata `abi.encodeWithSelector` /
/// `abi.encodeWithSignature` produces for one argument layout, so a harness can
/// compare the bytes against solc's own output for the same call.
contract SelectorEncodeProbe {
    struct Inner { uint256 a; bool b; }
    struct Outer { Inner inner; uint256 c; }
    struct Dyn   { uint256 a; bytes data; }
    struct Mixed { uint256 a; string s; uint256 b; }

    function selFlat(uint256 v) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selFlat.selector, v);
    }

    function selStaticStruct(Inner memory o) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selStaticStruct.selector, o);
    }

    function selNestedStruct(Outer memory o) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selNestedStruct.selector, o);
    }

    function selDynStruct(Dyn memory o) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selDynStruct.selector, o);
    }

    function selMixed(Mixed memory o) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selMixed.selector, o);
    }

    function selArr(uint256[] memory a) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selArr.selector, a);
    }

    function selStructArr(Inner[] memory a) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selStructArr.selector, a);
    }

    function selBytesArr(bytes[] memory a) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selBytesArr.selector, a);
    }

    function selBytes(bytes memory b) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selBytes.selector, b);
    }

    function selMulti(uint256 x, bytes memory b, Inner memory o) external pure returns (bytes memory) {
        return abi.encodeWithSelector(this.selMulti.selector, x, b, o);
    }

    function sigNestedStruct(Outer memory o) external pure returns (bytes memory) {
        return abi.encodeWithSignature("sigNestedStruct((uint256,bool),uint256)", o);
    }

    function sigDynStruct(Dyn memory o) external pure returns (bytes memory) {
        return abi.encodeWithSignature("sigDynStruct(uint256,bytes)", o);
    }

    function sigStructArr(Inner[] memory a) external pure returns (bytes memory) {
        return abi.encodeWithSignature("sigStructArr((uint256,bool)[])", a);
    }

    function sigBytesArr(bytes[] memory a) external pure returns (bytes memory) {
        return abi.encodeWithSignature("sigBytesArr(bytes[])", a);
    }

    function sigMulti(uint256 x, bytes memory b, Inner memory o) external pure returns (bytes memory) {
        return abi.encodeWithSignature("sigMulti(uint256,bytes,(uint256,bool))", x, b, o);
    }
}
