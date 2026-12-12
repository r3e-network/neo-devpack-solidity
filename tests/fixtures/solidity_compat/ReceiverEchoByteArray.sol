// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

// Self-call fixture for the Neo receiver ABI. No NFT contract is required.
contract ReceiverEchoByteArray {
    bytes private observed;

    function onNEP11Payment(address, uint256, bytes calldata tokenId, bytes calldata) external {
        observed = bytes(tokenId);
    }

    function probe() external returns (bytes memory) {
        this.onNEP11Payment(address(this), 1, hex"ff0080", hex"");
        return observed;
    }
}
