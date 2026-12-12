// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";

contract VoidToken {
    uint private total;

    function transfer(address to, uint amount) external {
        require(to == address(0x1234));
        total += amount;
    }

    function run() external returns (uint) {
        IERC20 token = IERC20(address(this));
        SafeERC20.safeTransfer(token, address(0x1234), 8);
        require(SafeERC20.trySafeTransfer(token, address(0x1234), 5));
        return total;
    }
}
