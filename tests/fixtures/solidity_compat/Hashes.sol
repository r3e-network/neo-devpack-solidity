// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {MessageHashUtils} from "@openzeppelin/contracts/utils/cryptography/MessageHashUtils.sol";
contract Hashes {
    function run() external pure returns (uint256) {
        bytes32 a = hex"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
        bytes32 b = hex"fffefdfcfbfaf9f8f7f6f5f4f3f2f1f0efeeedecebeae9e8e7e6e5e4e3e2e1e0";
        if (MessageHashUtils.toTypedDataHash(a,b) != hex"5dac6fa621b375f9eaf3a3a54b3be57701ccab65d05d966110e5ffd7cbd8c8fc") return 101;
        if (MessageHashUtils.toEthSignedMessageHash(b) != hex"4e8b865ed8a8806311c6fc89928f1dbf65e448466334aa5333b5274e03368be1") return 102;
        return 712;
    }
}
