// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";

interface Issuer {
    function issue() external;
}

contract TokenClient {
    using SafeERC20 for IERC20;

    function run() external returns (uint) {
        address target = address(0x1111111111111111111111111111111111111111);
        Issuer(target).issue();
        IERC20 token = IERC20(target);
        address to = address(0x1234);
        token.safeTransfer(to, 15);
        require(token.trySafeTransfer(to, 8));
        token.forceApprove(to, 4);
        token.safeIncreaseAllowance(to, 11);
        token.safeDecreaseAllowance(to, 6);
        return token.balanceOf(to) * 100 + token.allowance(address(this), to);
    }
}
