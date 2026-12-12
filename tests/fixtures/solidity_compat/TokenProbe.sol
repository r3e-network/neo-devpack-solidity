// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SafeERC20} from "@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";

// Observable writes make a skipped token call distinguishable from success.
contract TokenProbe {
    using SafeERC20 for IERC20;
    uint private sent;
    uint private approved;
    uint private resets;

    function transfer(address to, uint amount) external returns (bool) {
        if (amount == 13) revert("reject");
        if (to != address(0x1234) || amount == 12) return false;
        sent += amount;
        return true;
    }

    function transferFrom(address from, address to, uint amount) external returns (bool) {
        if (from != address(0x4321) || to != address(0x1234)) return false;
        sent += amount;
        return true;
    }

    function approve(address spender, uint amount) external returns (bool) {
        require(spender == address(0x1234));
        if (amount != 0 && approved != 0) return false;
        if (amount == 0) ++resets;
        approved = amount;
        return true;
    }

    function run() external returns (uint) {
        IERC20 token = IERC20(address(this));
        address to = address(0x1234);
        address from = address(0x4321);
        token.safeTransfer(to, 3);
        token.safeTransferFrom(from, to, 7);
        require(token.trySafeTransfer(to, 9));
        require(token.trySafeTransferFrom(from, to, 4));
        require(!token.trySafeTransferFrom(to, from, 4));
        require(!token.trySafeTransfer(to, 12));
        require(!token.trySafeTransfer(to, 13));
        token.forceApprove(to, 5);
        token.forceApprove(to, 8);
        return sent * 100 + approved * 10 + resets;
    }
}
