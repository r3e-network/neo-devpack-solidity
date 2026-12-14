// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

struct Pair {
    uint256 a;
    address b;
}

struct Inner {
    uint256 a;
    address b;
}

struct Outer {
    Inner inner;
    uint256 c;
}

struct DynPair {
    uint256 a;
    bytes b;
}

/// Target for the nested-ABI forwarding probe. Every method records what the
/// callee actually received, so a check can tell a dispatched frame from one
/// that failed closed before the callee ran.
contract NestedAbiTarget {
    uint256 public total;
    address public lastTo;
    uint256 public lastCount;
    bytes public lastBlob;

    function flat(uint256 a, address b) external returns (bool) {
        total = a;
        lastTo = b;
        return true;
    }

    function staticStruct(Pair memory p) external returns (bool) {
        total = p.a;
        lastTo = p.b;
        return true;
    }

    function nestedStruct(Outer memory o) external returns (bool) {
        total = o.inner.a + o.c;
        lastTo = o.inner.b;
        return true;
    }

    function dynStruct(DynPair memory d) external returns (bool) {
        total = d.a;
        lastBlob = d.b;
        return true;
    }

    function arr(uint256[] memory a) external returns (bool) {
        lastCount = a.length;
        for (uint256 i = 0; i < a.length; i++) {
            total += a[i];
        }
        return true;
    }

    function structArr(Pair[] memory a) external returns (bool) {
        lastCount = a.length;
        for (uint256 i = 0; i < a.length; i++) {
            total += a[i].a;
        }
        return true;
    }

    function bytesArr(bytes[] memory a) external returns (bool) {
        lastCount = a.length;
        for (uint256 i = 0; i < a.length; i++) {
            total += a[i].length;
        }
        return true;
    }
}

/// One opaque Yul CALL shape forwarding an `abi.encodeCall` frame. Each
/// caller encodes a different ABI layout, so the probe measures which
/// layouts the run-time dispatch can actually decode.
contract NestedAbiProbe {
    function raw(address target, bytes memory data)
        external
        returns (bool success, uint256 size)
    {
        assembly {
            success := call(gas(), target, 0, add(data, 0x20), mload(data), 0, 0)
            size := returndatasize()
        }
    }

    function fFlat(address t, uint256 a, address b) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.flat, (a, b)));
    }

    function fStaticStruct(address t, uint256 a, address b) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.staticStruct, (Pair(a, b))));
    }

    function fNestedStruct(address t, uint256 a, address b, uint256 c)
        external
        returns (bool)
    {
        return raw(
            t,
            abi.encodeCall(NestedAbiTarget.nestedStruct, (Outer(Inner(a, b), c)))
        );
    }

    function fDynStruct(address t, uint256 a, bytes memory d) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.dynStruct, (DynPair(a, d))));
    }

    function fArr(address t, uint256[] memory a) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.arr, (a)));
    }

    function fStructArr(address t, Pair[] memory a) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.structArr, (a)));
    }

    function fBytesArr(address t, bytes[] memory a) external returns (bool) {
        return raw(t, abi.encodeCall(NestedAbiTarget.bytesArr, (a)));
    }
}
