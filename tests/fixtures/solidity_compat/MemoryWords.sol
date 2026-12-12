// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract MemoryWords {
    function run() external pure returns (uint) {
        bytes memory data = new bytes(35);
        bytes memory aliasData = data;
        bytes32 tag = bytes32(hex"80abcdff");
        uint pos = 32;
        assembly {
            mstore(add(data, 32), 4660)
            mstore(add(add(data, 32), pos), tag)
        }
        uint result;
        bytes32 tail;
        assembly {
            result := mload(add(aliasData, 32))
            tail := mload(add(add(data, 32), 32))
        }
        require(result == 4660 && bytes3(tail) == hex"80abcd");
        require(uint8(aliasData[34]) == 205 && data.length == 35);
        bytes memory tiny = hex"000000";
        assembly { mstore(add(tiny, 32), "Neo") }
        require(keccak256(tiny) == keccak256("Neo"));
        bytes memory packed = hex"00020304";
        assembly {
            mstore8(add(32, packed), 0xff)
            mstore(add(packed, 0x22), hex"aabb")
        }
        require(keccak256(packed) == keccak256(hex"ff02aabb"));
        return result + uint8(data[34]);
    }
}
