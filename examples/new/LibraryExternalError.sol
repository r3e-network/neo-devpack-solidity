// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

library ExternalLib {
    function externalFunc(uint256 x) external pure returns (uint256) {
        return x * 2;
    }

    function internalFunc(uint256 x) internal pure returns (uint256) {
        return x + 1;
    }
}

contract User {
    function use_lib(uint256 x) public pure returns (uint256) {
        return ExternalLib.internalFunc(x);
    }
}
