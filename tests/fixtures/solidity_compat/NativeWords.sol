// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract NativeWords {
    function two() external view returns (uint256) {
        return StdLib.atoi("12345", 10);
    }

    function three() external view returns (uint256) {
        return StdLib.memorySearch(bytes("xxabcabc"), bytes("abc"), 3);
    }

    function four() external view returns (uint256) {
        return StdLib.memorySearch(bytes("xxabcabc"), bytes("abc"), 3, false);
    }
}
