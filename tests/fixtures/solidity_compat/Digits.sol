// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Strings} from "@openzeppelin/contracts/utils/Strings.sol";
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

contract Digits {
    function run() external pure returns (uint256) {
        if (!Strings.equal(Strings.toString(0), "0")) return 101;
        if (!Strings.equal(Strings.toString(103050709), "103050709")) return 102;
        if (!Strings.equal(Strings.toStringSigned(-572), "-572")) return 103;
        if (!Strings.equal(Strings.toHexString(uint256(43981)), "0xabcd")) return 104;
        if (Math.log2(127) != 6 || Math.log2(65536) != 16) return 105;
        if (Strings.parseUint("0009546") != 9546) return 106;
        (bool valid, ) = Strings.tryParseUint("1a");
        if (valid) return 107;
        return Strings.parseUint(Strings.toString(9876543210));
    }
}
