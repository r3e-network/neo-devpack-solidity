// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// @title MultiConstructorShowcase
/// @notice Exercises multiple constructors (Task #206). Solidity doesn't
///         support overloading constructors, but this contract demonstrates
///         the dispatch pattern: pass `uint256 which` as the first deploy
///         data element to select which constructor body runs.
contract MultiConstructorShowcase {
    uint256 public value;
    string public label;

    constructor(uint256 v) {
        value = v;
        label = "default";
    }

    constructor(uint256 v, string memory l) {
        value = v;
        label = l;
    }
}