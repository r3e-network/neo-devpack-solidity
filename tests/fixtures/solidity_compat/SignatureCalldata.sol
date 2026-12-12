// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SignatureChecker} from "@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol";
import {IERC1271} from "@openzeppelin/contracts/interfaces/IERC1271.sol";

contract SignatureCalldata {
    function isValidSignature(bytes32 digest, bytes calldata sig) external pure returns (bytes4) {
        if (sig.length == 0) revert("empty");
        if (digest != keccak256("Neo") || keccak256(sig) != keccak256(hex"0011ff")) return bytes4(0xffffffff);
        return IERC1271.isValidSignature.selector;
    }

    function check(bytes calldata signature) external view returns (uint256) {
        return SignatureChecker.isValidERC1271SignatureNowCalldata(
            address(this), keccak256("Neo"), signature
        ) ? 1 : 0;
    }

    function run() external view returns (uint256) {
        return this.check(hex"0011ff") * 100 + this.check(hex"0011fe") * 10 + this.check(hex"");
    }
}
