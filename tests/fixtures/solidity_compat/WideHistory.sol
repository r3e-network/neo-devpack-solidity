// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Checkpoints} from "@openzeppelin/contracts/utils/structs/Checkpoints.sol";

contract WideHistory {
    using Checkpoints for Checkpoints.Trace256;
    Checkpoints.Trace256 private trace;

    function run() external returns (uint) {
        uint256 base = uint256(1) << 240;
        trace.push(base, 17);
        trace.push(base + 1, 48);
        trace.push(base + 1, 52);
        require(trace.length() == 2 && trace.latest() == 52);
        return trace.upperLookup(base) * 100 + trace.lowerLookup(base + 1);
    }
}
