// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Base64} from "@openzeppelin/contracts/utils/Base64.sol";

contract DecodedText {
    function unpack(string memory text) external pure returns (bytes memory) {
        return Base64.decode(text);
    }

    function run() external pure returns (uint) {
        require(Base64.decode("").length == 0);
        require(keccak256(Base64.decode("Zg==")) == keccak256("f"));
        require(keccak256(Base64.decode("Zm8")) == keccak256("fo"));
        require(keccak256(Base64.decode("Zm9v")) == keccak256("foo"));
        bytes memory mixed = Base64.decode("+_8A-w");
        require(keccak256(mixed) == keccak256(hex"fbff00fb"));
        bytes memory input = hex"000080fffefdfc";
        bytes memory result = Base64.decode(Base64.encodeURL(input));
        require(keccak256(input) == keccak256(result));
        return mixed.length * 100 + result.length;
    }
}
