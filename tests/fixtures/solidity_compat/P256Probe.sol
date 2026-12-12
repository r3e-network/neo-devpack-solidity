// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {P256} from "@openzeppelin/contracts/utils/cryptography/P256.sol";

contract P256Probe {
    function verify(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y) external view returns (bool) {
        return P256.verify(h, r, s, x, y);
    }

    function nativeCheck(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y) external view returns (bool) {
        return P256.verifyNative(h, r, s, x, y);
    }

    function onCurve(bytes32 x, bytes32 y) external pure returns (bool) {
        return P256.isValidPublicKey(x, y);
    }

    function direct(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y) external view returns (uint256) {
        (bool success, bytes memory data) = address(0x100).staticcall(abi.encode(h, r, s, x, y));
        require(success);
        return data.length;
    }

    function raw(bytes32 h, bytes32 r, bytes32 s, bytes32 x, bytes32 y, uint256 size, uint256 cap) external view returns (uint256 result) {
        assembly ("memory-safe") {
            let ptr := mload(0x40)
            mstore(ptr, h)
            mstore(add(ptr, 32), r)
            mstore(add(ptr, 64), s)
            mstore(add(ptr, 96), x)
            mstore(add(ptr, 128), y)
            mstore(0, 99)
            if iszero(staticcall(gas(), 0x100, ptr, size, 0, cap)) { invalid() }
            result := add(mul(returndatasize(), 100), mload(0))
        }
    }
}
