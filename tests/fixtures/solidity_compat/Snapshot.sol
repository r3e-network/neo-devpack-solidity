// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {EnumerableSet} from "@openzeppelin/contracts/utils/structs/EnumerableSet.sol";

contract Snapshot {
    using EnumerableSet for EnumerableSet.UintSet;
    mapping(uint256 => EnumerableSet.UintSet) private groups;
    function run() external returns (uint256) {
        EnumerableSet.UintSet storage items = groups[7];
        items.add(42);
        items.add(93);
        groups[9].add(81);
        uint256[] memory copy = items.values();
        if (copy.length != 2) return 101;
        if (copy[0] != 42 || copy[1] != 93) return 102;
        items.clear();
        if (items.length() != 0) return 103;
        if (items.contains(42) || items.contains(93)) return 104;
        if (!items.add(42) || items.at(0) != 42) return 105;
        if (groups[9].at(0) != 81) return 106;
        return copy[0]*100 + copy[1];
    }
}
