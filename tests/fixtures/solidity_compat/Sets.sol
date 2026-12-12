// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {EnumerableSet} from "@openzeppelin/contracts/utils/structs/EnumerableSet.sol";
contract Sets {
    using EnumerableSet for EnumerableSet.UintSet;
    EnumerableSet.UintSet private s;
    function run() external returns(uint) {
        if (!s.add(42)) return 101;
        if (s.add(42)) return 102;
        if (!s.add(93)) return 103;
        if (s.length()!=2) return 104;
        if (!s.remove(42)) return 105;
        if (s.contains(42)) return 106;
        if (!s.contains(93)) return 107;
        if (s.at(0)!=93) return 108;
        if (!s.remove(93)) return 109;
        return s.length();
    }
}
