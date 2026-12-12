// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {VRF} from "@chainlink/contracts/src/v0.8/vrf/VRF.sol";

contract FieldWords is VRF {
    function power(uint256 base, uint256 exponent) external view returns (uint256) {
        return _bigModExp(base, exponent);
    }

    function root(uint256 x) external view returns (uint256) {
        return _squareRoot(x);
    }

    function square(uint256 x) external pure returns (uint256) {
        return _ySquared(x);
    }

    function maxPower() external view returns (uint256) {
        return _bigModExp(type(uint256).max, type(uint256).max);
    }

    function onCurve(uint256 x, uint256 y) external pure returns (uint256) {
        uint256[2] memory point;
        point[0] = x;
        point[1] = y;
        return _isOnCurve(point) ? 1 : 0;
    }

    function candidate(uint256 seed, uint256 index) external view returns (uint256) {
        return _newCandidateSecp256k1Point(abi.encodePacked(seed))[index];
    }

    function hashPoint(uint256 seed, uint256 index) external view returns (uint256) {
        uint256[2] memory pk;
        pk[0] = 0x79BE667EF9DCBBAC55A06295CE870B07029BFCDB2DCE28D959F2815B16F81798;
        pk[1] = 0x483ADA7726A3C4655DA4FBFC0E1108A8FD17B448A68554199C47D08FFB10D4B8;
        uint256[2] memory result = _hashToCurve(pk, seed);
        if (index == 2) return _isOnCurve(result) ? 1 : 0;
        return result[index];
    }
}
