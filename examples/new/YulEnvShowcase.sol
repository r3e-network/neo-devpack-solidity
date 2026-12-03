// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// @title YulEnvShowcase
/// @notice Exercises the environment / block / tx Yul accessors added in
///         Task #201: number, timestamp, gas, chainid, basefee, gaslimit,
///         gasprice, origin, blockhash, selfbalance, extcodesize, stop,
///         invalid, selfdestruct.
contract YulEnvShowcase {
    function blockNumber() external view returns (uint256) {
        uint256 r;
        assembly { r := number() }
        return r;
    }

    function blockTimestamp() external view returns (uint256) {
        uint256 r;
        assembly { r := timestamp() }
        return r;
    }

    function gasLeft() external view returns (uint256) {
        uint256 r;
        assembly { r := gas() }
        return r;
    }

    function chainId() external view returns (uint256) {
        uint256 r;
        assembly { r := chainid() }
        return r;
    }

    function baseFee() external view returns (uint256) {
        uint256 r;
        assembly { r := basefee() }
        return r;
    }

    function gasLimit() external view returns (uint256) {
        uint256 r;
        assembly { r := gaslimit() }
        return r;
    }

    function gasPrice() external view returns (uint256) {
        uint256 r;
        assembly { r := gasprice() }
        return r;
    }

    function txOrigin() external view returns (address) {
        address a;
        assembly { a := origin() }
        return a;
    }

    function blockHash(uint256 n) external view returns (bytes32) {
        bytes32 h;
        assembly { h := blockhash(n) }
        return h;
    }

    function selfBalance() external view returns (uint256) {
        uint256 r;
        assembly { r := selfbalance() }
        return r;
    }

    function extCodeSize(address a) external view returns (uint256) {
        uint256 r;
        assembly { r := extcodesize(a) }
        return r;
    }

    function stopNow() external pure {
        assembly { stop() }
    }

    function invalidNow() external pure {
        assembly { invalid() }
    }

    function selfDestruct(address beneficiary) external {
        assembly { selfdestruct(beneficiary) }
    }
}