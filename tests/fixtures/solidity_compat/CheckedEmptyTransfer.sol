// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {GPv2SafeERC20} from "@aave/core-v3/contracts/dependencies/gnosis/contracts/GPv2SafeERC20.sol";
import {IERC20} from "@aave/core-v3/contracts/dependencies/openzeppelin/contracts/IERC20.sol";

contract CheckedEmptyTransfer {
    using GPv2SafeERC20 for IERC20;
    uint256 public total;

    function transfer(address to, uint256 value) external {
        require(to == address(0x1234), "destination");
        total += value;
    }

    function run(uint256 value) external returns (uint256) {
        IERC20(address(this)).safeTransfer(address(0x1234), value);
        return total;
    }
}
