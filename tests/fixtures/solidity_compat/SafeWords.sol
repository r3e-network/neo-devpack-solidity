// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {SecuredTokenTransfer} from "@safe-global/safe-contracts/contracts/common/SecuredTokenTransfer.sol";

contract SafeWords is SecuredTokenTransfer {
    uint256 public total;

    function transfer(address to, uint256 value) external returns (bool) {
        require(to == address(0x1234), "destination");
        require(value != 13, "rejected by token");
        total += value;
        if (value == 14) { assembly { return(0, 0) } }
        if (value == 15) { assembly { mstore(0, 1) return(31, 1) } }
        if (value == 16) { assembly { mstore(0, 2) return(0, 32) } }
        if (value == 17) { assembly { mstore(0, 1) mstore(32, 0) return(0, 64) } }
        return value != 12;
    }

    function run(uint256 amount) external returns (uint256) {
        bool ok = transferToken(address(this), address(0x1234), amount);
        return total * 10 + (ok ? 1 : 0);
    }
}
