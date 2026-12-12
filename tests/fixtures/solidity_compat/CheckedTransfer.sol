// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {GPv2SafeERC20} from "@aave/core-v3/contracts/dependencies/gnosis/contracts/GPv2SafeERC20.sol";
import {IERC20} from "@aave/core-v3/contracts/dependencies/openzeppelin/contracts/IERC20.sol";

contract CheckedTransfer {
    using GPv2SafeERC20 for IERC20;
    uint256 public total;

    function transfer(address to, uint256 value) external returns (bool) {
        require(to == address(0x1234), "destination");
        require(value != 13, "rejected by token");
        total += value;
        return value != 12;
    }

    function transferFrom(address from, address to, uint256 value) external returns (bool) {
        require(from == address(0x4321) && to == address(0x1234), "order");
        total += value * 100;
        return true;
    }

    function run(uint256 value) external returns (uint256) {
        IERC20 token = IERC20(address(this));
        token.safeTransfer(address(0x1234), value);
        token.safeTransferFrom(address(0x4321), address(0x1234), 7);
        return total;
    }
}
