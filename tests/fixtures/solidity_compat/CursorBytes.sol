// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract CursorBytes {
    function copy(bytes memory data) internal pure returns (bytes memory result) {
        uint size = data.length;
        assembly ("memory-safe") {
            result := mload(64)
            let src := add(data, 32)
            let dst := add(result, 32)
            let end := add(src, size)
            for {} lt(src, end) {} {
                mstore(dst, mload(src))
                src := add(src, 32)
                dst := add(dst, 32)
            }
            mstore(result, size)
            mstore(64, dst)
        }
    }

    function run() external pure returns (uint) {
        bytes memory src = new bytes(513);
        src[0] = 0xff;
        src[31] = 0xee;
        src[512] = 0x80;
        bytes memory dest = copy(src);
        require(keccak256(src) == keccak256(dest));
        dest[0] = 0x01;
        require(src[0] == 0xff && copy("").length == 0);
        bytes32 word;
        bytes1 leading;
        uint high;
        uint beyond;
        assembly {
            mstore(0, not(0))
            mstore8(0, 0x100)
            mstore8(2, 0x134)
            mstore8(1, 0xab)
            word := mload(0)
            leading := mload(1)
            high := byte(0, shl(255, 3))
            beyond := or(shl(256, 3), shl(not(0), 1))
        }
        require(word == hex"00ab34ffffffffffffffffffffffffffffffffffffffffffffffffffffffffff");
        require(leading == 0xab && high == 128 && beyond == 0);
        return dest.length + high + uint8(dest[512]);
    }
}
