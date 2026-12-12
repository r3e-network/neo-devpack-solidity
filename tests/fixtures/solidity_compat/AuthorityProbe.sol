// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {AuthorityUtils} from "@openzeppelin/contracts/access/manager/AuthorityUtils.sol";

contract AuthorityProbe {
    function canCall(address from, address dest, bytes4 selector) external view returns (bool, uint256) {
        require(from == address(this) && dest == address(this));
        if (selector == 0xdeadbeef) revert("unsupported");
        if (selector == 0x01020304) return (true, 59);
        return (false, 1 << 32);
    }

    function query(bytes4 selector) internal view returns (uint) {
        (bool ok, uint32 delay) = AuthorityUtils.canCallWithDelay(address(this), address(this), address(this), selector);
        return (ok ? 100 : 0) + delay;
    }

    function run() external view returns (uint) {
        require(query(0xdeadbeef) == 0);
        require(query(0xffffffff) == 0);
        return query(0x01020304);
    }
}
