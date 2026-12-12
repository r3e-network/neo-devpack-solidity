// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Initializable} from "@openzeppelin/contracts-upgradeable/proxy/utils/Initializable.sol";
contract Setup is Initializable {
    uint256 private value;

    function first() internal initializer {
        setValue();
    }
    function setValue() internal onlyInitializing {
        value = 17;
    }
    function next() internal reinitializer(2) {
        value += 6;
    }
    function run() external returns (uint256) {
        if (_getInitializedVersion() != 0) return 101;
        first();
        if (_getInitializedVersion() != 1 || _isInitializing()) return 102;
        next();
        if (_getInitializedVersion() != 2 || _isInitializing()) return 103;
        return value;
    }
}
