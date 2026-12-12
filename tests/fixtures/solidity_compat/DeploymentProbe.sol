// SPDX-License-Identifier: AGPL-3.0
pragma solidity ^0.8.24;

import {VersionedInitializable} from "@aave/core-v3/contracts/protocol/libraries/aave-upgradeability/VersionedInitializable.sol";

contract DeploymentProbe is VersionedInitializable {
    uint256 public calls;
    uint256 public initialSize;
    uint256 public initialLength;

    constructor() {
        address aliasOfSelf = address(this);
        initialSize = sizeOf(aliasOfSelf);
        initialLength = aliasOfSelf.code.length;
        initialize();
        initialize();
    }

    function getRevision() internal pure override returns (uint256) {
        return 1;
    }

    function initialize() public initializer {
        ++calls;
    }

    function sizeOf(address account) internal view returns (uint256 result) {
        assembly { result := extcodesize(account) }
    }

    function ownSize() external view returns (uint256 result) {
        assembly { result := extcodesize(address()) }
    }

    function ownLength() external view returns (uint256) {
        return address(this).code.length;
    }

    function missingSize() external view returns (uint256 result) {
        assembly { result := extcodesize(1) }
    }

    function missingLength() external view returns (uint256) {
        bytes memory image = address(1).code;
        return image.length;
    }
}
