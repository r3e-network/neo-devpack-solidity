// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";

contract Powers {
    function run() external view returns (uint) {
        (bool ok, uint r) = Math.tryModExp(uint256(9), 2, 0);
        require(!ok && r == 0);
        require(Math.modExp(uint256(0), 0, 1) == 0);
        require(Math.modExp(uint256(0), 0, 37) == 1);
        require(Math.modExp(type(uint256).max, 3, 97) == 78);
        require(Math.modExp(uint256(2), (uint256(1) << 255) + 13, 97) == 85);
        require(Math.modExp(uint256(2), 3, type(uint256).max) == 8);
        return Math.modExp(uint256(123), 13, 1009);
    }
}
