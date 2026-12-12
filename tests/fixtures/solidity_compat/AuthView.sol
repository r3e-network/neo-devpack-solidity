// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {WebAuthn} from "@openzeppelin/contracts/utils/cryptography/WebAuthn.sol";

contract AuthView {
    function read(bytes calldata raw) external pure returns (uint256) {
        (bool ok, WebAuthn.WebAuthnAuth calldata data) = WebAuthn.tryDecodeAuth(raw);
        if (!ok) return 0;
        require(data.r == bytes32(uint256(81)));
        return data.challengeIndex + data.typeIndex + data.authenticatorData.length
            + bytes(data.clientDataJSON).length + uint8(data.authenticatorData[0]);
    }
}
