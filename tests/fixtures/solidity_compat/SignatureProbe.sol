// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SignatureChecker} from "@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol";
import {IERC1271} from "@openzeppelin/contracts/interfaces/IERC1271.sol";

contract SignatureProbe {
    function isValidSignature(bytes32 digest, bytes calldata sig) external pure returns (bytes4) {
        if (sig.length == 0) revert("empty");
        if (digest != keccak256("N3") || keccak256(sig) != keccak256(hex"8000ff")) return bytes4(0xffffffff);
        return IERC1271.isValidSignature.selector;
    }
    function run() external view returns (uint) {
        bytes32 h = keccak256("N3");
        address signer = address(this);
        bool matchOk = SignatureChecker.isValidERC1271SignatureNow(signer,h,hex"8000ff");
        bool mismatch = SignatureChecker.isValidERC1271SignatureNow(signer,h,hex"8000fe");
        bool failed = SignatureChecker.isValidERC1271SignatureNow(signer,h,hex"");
        return (matchOk ? 100 : 0) + (mismatch ? 10 : 0) + (failed ? 1 : 0);
    }
}
