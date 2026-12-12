// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {TransientSlot} from "@openzeppelin/contracts/utils/TransientSlot.sol";
contract Slots {
    using TransientSlot for bytes32;
    using TransientSlot for TransientSlot.Uint256Slot;
    function run() external returns (uint) {
        bytes32 a=bytes32(uint256(101));
        bytes32 b=bytes32(uint256(202));
        a.asUint256().tstore(7);
        b.asUint256().tstore(9);
        return a.asUint256().tload()*10 + b.asUint256().tload();
    }
}
