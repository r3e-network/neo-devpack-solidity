// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Base64} from "@openzeppelin/contracts/utils/Base64.sol";

contract BaseText {
    function pack(bytes memory data) external pure returns (string memory) {
        return Base64.encode(data);
    }

    function run() external pure returns (uint) {
        require(bytes(Base64.encode("")).length == 0);
        require(keccak256(bytes(Base64.encode("f"))) == keccak256("Zg=="));
        require(keccak256(bytes(Base64.encode("fo"))) == keccak256("Zm8="));
        require(keccak256(bytes(Base64.encode("foo"))) == keccak256("Zm9v"));
        bytes memory input = hex"fbff00ff";
        string memory plain = Base64.encode(input);
        string memory url = Base64.encodeURL(input);
        require(keccak256(bytes(plain)) == keccak256("+/8A/w=="));
        require(keccak256(bytes(url)) == keccak256("-_8A_w"));
        require(keccak256(input) == keccak256(hex"fbff00ff"));
        return bytes(plain).length * 100 + bytes(url).length;
    }
}
