// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

import {Multicall} from "@openzeppelin/contracts/utils/Multicall.sol";

/// Upstream OpenZeppelin `Multicall`, exercised unchanged. `multicall` routes
/// every entry through `Address.functionDelegateCall(address(this), data[i])`,
/// so the compiler only sees an opaque `address target` parameter at the
/// `delegatecall` site and must decide self vs. non-self at runtime.
contract OzMulticallProbe is Multicall {
    uint256 public count;
    address public last;
    uint256 public order;

    function bump(uint256 n) external returns (uint256) {
        count = count * 10 + n;
        last = msg.sender;
        order = order * 10 + 1;
        return count;
    }

    function tag(uint256 n) external returns (uint256) {
        order = order * 10 + 2;
        return n;
    }

    function boom() external {
        order = order * 10 + 3;
        revert("boom");
    }

    /// Runs the inherited `multicall` through an EXTERNAL self-call so a
    /// committed transaction can observe an aborted batch: Neo rolls the child
    /// context back as a unit when it faults.
    function tryMulticall(bytes[] calldata data) external returns (bool ok) {
        try this.multicall(data) {
            ok = true;
        } catch {
            ok = false;
        }
    }
}
