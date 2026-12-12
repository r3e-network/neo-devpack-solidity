// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

contract MaxBytePowers {
    function run() external view returns (uint) {
        // At the 8192-bit limit, (-1)^65537 is still -1 modulo m.
        bytes memory b = new bytes(1024);
        bytes memory m = new bytes(1024);
        b[0] = 0xf1;
        m[0] = 0xf1;
        b[1023] = 0xab;
        m[1023] = 0xac;
        bytes memory out = Math.modExp(b, hex"010001", m);
        require(keccak256(out) == keccak256(b));
        return out.length;
    }
}
