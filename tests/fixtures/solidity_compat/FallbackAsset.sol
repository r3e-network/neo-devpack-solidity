// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
contract FallbackAsset {
    function decimals() external pure returns (uint8) { revert("unknown"); }
}
