// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {EnumerableMap} from "@openzeppelin/contracts/utils/structs/EnumerableMap.sol";
contract Maps {
    using EnumerableMap for EnumerableMap.UintToUintMap;
    EnumerableMap.UintToUintMap private m;
    function run() external returns (uint) {
        if (!m.set(4, 30)) return 101;
        if (m.set(4, 50)) return 102;
        if (m.get(4)!=50) return 103;
        (uint k, uint v) = m.at(0);
        if (k!=4 || v!=50) return 104;
        (bool ok, uint w) = m.tryGet(4);
        if (!ok || w!=50) return 105;
        if (!m.remove(4)) return 106;
        return m.length();
    }
}
