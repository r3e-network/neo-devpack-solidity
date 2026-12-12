// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Calldata} from "@openzeppelin/contracts/utils/Calldata.sol";
import {StorageSlot} from "@openzeppelin/contracts/utils/StorageSlot.sol";

contract PersistentSlots {
    using StorageSlot for bytes32;
    string private label;
    bytes private payload;
    uint private calls;

    function key() private returns (bytes32) {
        calls++;
        return bytes32(uint256(101));
    }

    function run() external returns (uint) {
        bytes32 a = bytes32(uint256(101));
        bytes32 b = bytes32(uint256(102));
        StorageSlot.Uint256Slot storage slot = StorageSlot.getUint256Slot(key());
        slot.value = 37;
        slot.value += 5;
        b.getUint256Slot().value = 71;
        require(calls == 1 && a.getUint256Slot().value == 42);
        require(StorageSlot.getUint256Slot(b).value == 71);
        delete StorageSlot.getUint256Slot(b).value;
        require(b.getUint256Slot().value == 0);
        StorageSlot.getBooleanSlot(b).value = true;
        require(StorageSlot.getBooleanSlot(b).value);
        StorageSlot.getAddressSlot(b).value = address(123);
        require(StorageSlot.getAddressSlot(b).value == address(123));
        StorageSlot.getBytes32Slot(b).value = a;
        require(StorageSlot.getBytes32Slot(b).value == a);
        StorageSlot.getInt256Slot(b).value = -7;
        require(StorageSlot.getInt256Slot(b).value == -7);
        string storage aliasLabel = label;
        StorageSlot.getStringSlot(aliasLabel).value = "hello";
        require(Calldata.emptyBytes().length == 0 && bytes(Calldata.emptyString()).length == 0);
        StorageSlot.getBytesSlot(payload).value = hex"abcd";
        // Dynamic data needs a slot with a valid bytes/string length encoding.
        bytes32 text = bytes32(uint256(103));
        StorageSlot.getStringSlot(text).value = "neo";
        require(bytes(label).length == 5 && payload.length == 2);
        require(bytes(StorageSlot.getStringSlot(text).value).length == 3);
        StorageSlot.getBytesSlot(text).value = hex"01ff02";
        require(StorageSlot.getBytesSlot(text).value.length == 3);
        return slot.value * 100 + bytes(label).length * 10 + payload.length;
    }
}
