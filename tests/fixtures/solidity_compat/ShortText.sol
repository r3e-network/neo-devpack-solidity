// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ShortStrings, ShortString} from "@openzeppelin/contracts/utils/ShortStrings.sol";

contract ShortText {
    using ShortStrings for *;
    string private saved;

    function run() external returns (uint) {
        string memory short = "Neo N3";
        string memory longText = "01234567890123456789012345678901";
        ShortString x = short.toShortString();
        require(x.byteLength() == 6);
        require(keccak256(bytes(x.toString())) == keccak256(bytes(short)));
        ShortString empty = ShortStrings.toShortString("");
        require(bytes(empty.toString()).length == 0);
        ShortString y = longText.toShortStringWithFallback(saved);
        require(y.byteLengthWithFallback(saved) == 32);
        require(keccak256(bytes(y.toStringWithFallback(saved))) == keccak256(bytes(longText)));
        ShortString z = short.toShortStringWithFallback(saved);
        require(z.byteLengthWithFallback(saved) == 6);
        require(keccak256(bytes(z.toStringWithFallback(saved))) == keccak256(bytes(short)));
        return bytes(saved).length * 100 + x.byteLength();
    }
}
