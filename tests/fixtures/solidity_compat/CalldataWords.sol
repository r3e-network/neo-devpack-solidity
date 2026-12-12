// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract CalldataWords {
    function inspect(bytes calldata data, uint start) external pure returns (uint) {
        bytes32 first;
        bytes32 second;
        uint high;
        uint past;
        bytes memory out = new bytes(6);
        assembly {
            first := calldataload(data.offset)
            second := calldataload(add(data.offset, 0x20))
            high := byte(0, calldataload(add(start, data.offset)))
            past := calldataload(add(data.offset, data.length))
            calldatacopy(add(out, 32), add(data.offset, start), 6)
        }
        require(first == hex"800102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        require(second == bytes32(hex"feabff") && past == 0);
        require(keccak256(out) == keccak256(hex"feabff000000"));
        assembly { mcopy(add(out, 33), add(out, 32), 4) }
        require(keccak256(out) == keccak256(hex"fefeabff0000"));
        bytes32 hashed;
        assembly {
            calldatacopy(add(out, 33), calldatasize(), 2)
            hashed := keccak256(add(out, 32), mload(out))
        }
        require(hashed == keccak256(hex"fe0000ff0000"));
        return high * 100 + data.length;
    }

    function run() external view returns (uint) {
        return this.inspect(hex"800102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1ffeabff", 32);
    }
}
