// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

contract BytePowers {
    function run() external view returns (uint) {
        (bool ok, bytes memory empty) = Math.tryModExp(bytes(hex"03"), hex"02", hex"0000");
        require(!ok && empty.length == 0);
        bytes memory small = Math.modExp(bytes(hex"02"), hex"0a", hex"0003e8");
        require(small.length == 3 && small[0] == 0 && small[1] == 0 && uint8(small[2]) == 24);
        bytes memory one = Math.modExp(bytes(""), bytes(""), hex"000101");
        require(one.length == 3 && uint8(one[2]) == 1);

        // A 257-bit modulus and a base one less give residue 1 when squared.
        bytes memory m = hex"010000000000000000000000000000000000000000000000000000000000000013";
        bytes memory b = hex"010000000000000000000000000000000000000000000000000000000000000012";
        bytes memory large = Math.modExp(b, hex"02", m);
        require(large.length == 33 && uint8(large[32]) == 1);
        for (uint i = 0; i < 32; i++) require(large[i] == 0);

        (bool success, bytes memory raw) = address(5).staticcall(
            abi.encodePacked(uint256(2), uint256(1), uint256(2), hex"0102030101")
        );
        require(success && raw.length == 2 && raw[0] == 0 && uint8(raw[1]) == 1);
        return large.length * 100 + uint8(small[2]);
    }
}
