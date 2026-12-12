// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Checkpoints} from "@openzeppelin/contracts/utils/structs/Checkpoints.sol";

contract History {
    using Checkpoints for Checkpoints.Trace208;
    using Checkpoints for Checkpoints.Trace224;
    Checkpoints.Trace208 private small;
    Checkpoints.Trace224 private wide;

    function run() external returns (uint) {
        small.push(10, 15);
        small.push(20, 24);
        small.push(20, 26);
        wide.push(11, 31);
        wide.push(22, 43);
        require(small.length() == 2 && wide.length() == 2);
        require(small.latest() == 26 && wide.latest() == 43);
        require(small.upperLookup(19) == 15 && small.upperLookup(9) == 0);
        require(wide.lowerLookup(12) == 43 && wide.lowerLookup(23) == 0);
        return uint256(small.upperLookup(20)) * 100 + wide.upperLookup(15);
    }
}
