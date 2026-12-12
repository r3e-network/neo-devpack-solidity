// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {SignatureChecker} from "@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol";
import {IERC1271} from "@openzeppelin/contracts/interfaces/IERC1271.sol";

contract SignatureClient {
    // Deliberately different return type from the external interface.
    function isValidSignature(bytes32, bytes calldata) external pure returns (uint) {
        return 99;
    }

    function run() external view returns (uint) {
        address wallet = address(0x1111111111111111111111111111111111111111);
        bytes32 digest = keccak256("N3");
        bytes memory proof = hex"8000ff";
        bytes memory data = abi.encodeCall(IERC1271.isValidSignature, (digest, proof));
        (bool ok, bytes memory result) = wallet.staticcall(data);
        require(ok && result.length == 32 && abi.decode(result, (bytes32)) == bytes32(IERC1271.isValidSignature.selector));
        require(SignatureChecker.isValidERC1271SignatureNow(wallet, digest, proof));
        require(!SignatureChecker.isValidERC1271SignatureNow(wallet, digest, hex"00"));
        require(!SignatureChecker.isValidERC1271SignatureNow(wallet, digest, hex""));
        return 1271;
    }
}
