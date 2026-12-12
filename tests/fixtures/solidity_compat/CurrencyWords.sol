// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {Currency, CurrencyLibrary} from "@uniswap/v4-core/src/types/Currency.sol";

contract CurrencyWords {
    using CurrencyLibrary for Currency;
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
        Currency.wrap(address(this)).transfer(address(0x1234), amount);
        return total;
    }

    function wrapped(uint256 amount) external returns (bytes memory) {
        try this.run(amount) returns (uint256) {
            return hex"";
        } catch (bytes memory reason) {
            return reason;
        }
    }

    function pay(uint256 amount) external returns (uint256) {
        Currency.wrap(address(0)).transfer(address(0x1234), amount);
        return amount;
    }

    function onNEP17Payment(address, uint256, bytes calldata) external {}

    function sent(uint256 amount) external returns (uint256) {
        address recipient = address(0x1234);
        uint256 beforeBalance = recipient.balance;
        Currency nativeAsset = Currency.wrap(address(0));
        nativeAsset.transfer(recipient, amount);
        return recipient.balance - beforeBalance;
    }
}
