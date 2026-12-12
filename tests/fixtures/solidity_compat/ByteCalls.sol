// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract ByteCalls {
    address constant RIPEMD = 0x0000000000000000000000000000000000000003;

    function digest(bytes memory input) external view returns (bytes memory) {
        (bool ok, bytes memory data) = RIPEMD.staticcall(input);
        require(ok);
        return data;
    }

    function sha(bytes memory input) external view returns (bytes memory output) {
        output = new bytes(32);
        assembly ("memory-safe") {
            if iszero(staticcall(gas(), 2, add(input, 32), mload(input), add(output, 32), 32)) { revert(0, 0) }
        }
    }

    function ripe(bytes memory input) external view returns (bytes memory output) {
        output = new bytes(32);
        assembly ("memory-safe") {
            if iszero(staticcall(gas(), RIPEMD, add(input, 32), mload(input), add(output, 32), 32)) { revert(0, 0) }
        }
    }

    function copy(bytes memory input) external view returns (bytes memory output) {
        output = new bytes(input.length);
        assembly ("memory-safe") {
            pop(staticcall(gas(), 4, add(input, 32), mload(input), add(output, 32), mload(output)))
        }
    }

    function shifted(bytes memory input) external view returns (bytes memory) {
        require(input.length >= 2);
        assembly ("memory-safe") {
            let length := sub(mload(input), 1)
            pop(staticcall(gas(), 4, add(input, 32), length, add(input, 33), length))
        }
        return input;
    }

    function power(bytes memory input) external view returns (bytes memory output) {
        output = new bytes(1);
        assembly ("memory-safe") {
            if iszero(staticcall(gas(), 5, add(input, 32), mload(input), add(output, 32), 1)) { revert(0, 0) }
        }
    }

    // Omit the final byte of modulus 257. EIP-198 pads it with zero,
    // changing the effective modulus to 256.
    function truncated(bytes memory) external view returns (uint256 result) {
        assembly ("memory-safe") {
            let ptr := mload(64)
            mstore(ptr, 32)
            mstore(add(ptr, 32), 32)
            mstore(add(ptr, 64), 32)
            mstore(add(ptr, 96), 3)
            mstore(add(ptr, 128), 6)
            mstore(add(ptr, 160), 257)
            if iszero(staticcall(gas(), 5, ptr, 191, 0, 32)) { revert(0, 0) }
            result := mload(0)
        }
    }

    function window(bytes memory input) external view returns (uint256 result) {
        assembly ("memory-safe") {
            mstore(0, 77)
            pop(staticcall(gas(), 4, add(input, 32), mload(input), 0, 7))
            result := add(mul(returndatasize(), 100), byte(7, mload(0)))
        }
    }
}
