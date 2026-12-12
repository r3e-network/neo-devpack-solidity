// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Arrays} from "@openzeppelin/contracts/utils/Arrays.sol";
import {StorageSlot} from "@openzeppelin/contracts/utils/StorageSlot.sol";

contract Bounds {
    using Arrays for uint256[];
    uint256[] private values;
    bytes32[] private words;

    function run() external returns (uint) {
        values.push(2);
        values.push(4);
        values.push(5);
        values.push(9);
        StorageSlot.Uint256Slot storage cell = values.unsafeAccess(2);
        cell.value = 4;
        require(values[2] == 4 && Arrays.unsafeAccess(values, 3).value == 9);
        require(values.lowerBound(4) == 1 && values.upperBound(4) == 3);
        require(values.lowerBound(0) == 0 && values.upperBound(10) == 4);
        words.push(bytes32(uint256(27)));
        Arrays.unsafeAccess(words, 0).value = bytes32(uint256(16));
        return values[2] * 100 + uint256(words[0]);
    }
}
