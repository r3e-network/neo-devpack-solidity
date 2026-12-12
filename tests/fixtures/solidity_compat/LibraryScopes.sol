// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

library Left {
    uint256 internal constant VALUE = 13;
    uint256 internal constant TWICE = VALUE * 2;
    bytes2 internal constant PREFIX = 0x1234;

    function readLeft() internal pure returns (uint256) { return VALUE; }

    function shadow(uint256 VALUE) internal pure returns (uint256) {
        return TWICE + VALUE;
    }
}

library Right {
    uint256 internal constant VALUE = 17;
    uint256 internal constant TWICE = VALUE * 2;
    bytes2 internal constant PREFIX = 0x5678;

    bytes16 private constant DIGITS = "0123456789abcdef";

    function digit(uint256 index) internal pure returns (uint256 result) {
        assembly { result := byte(index, DIGITS) }
    }

    function readRight() internal pure returns (uint256 result) {
        assembly { result := VALUE }
    }

    function local() internal pure returns (uint256) {
        uint256 VALUE = 3;
        return VALUE + TWICE;
    }
}

contract LibraryScopes {
    uint256 private constant VALUE = 11;
    uint256 private constant MIX = Left.TWICE + Right.TWICE + VALUE;

    function read() external pure returns (uint256) {
        return VALUE * 10000 + Left.VALUE * 100 + Right.VALUE;
    }

    function helpers() external pure returns (uint256) {
        return Left.readLeft() * 100 + Right.readRight();
    }

    function derived() external pure returns (uint256) {
        return Left.TWICE * 100 + Right.TWICE;
    }

    function shadowed() external pure returns (uint256) {
        uint256 VALUE = 8;
        return Left.shadow(VALUE) * 10000 + Right.local() * 100 + MIX;
    }

    function digits() external pure returns (uint256) {
        return Right.digit(0) * 100 + Right.digit(15) + Right.digit(16);
    }

    function prefixes() external pure returns (uint256) {
        return uint256(uint8(Left.PREFIX[0])) * 1000 + uint8(Right.PREFIX[1]);
    }
}
