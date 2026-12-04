// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// @title YulMathShowcase
/// @notice Exercises the arithmetic/shift/signextend Yul opcodes added in
///         Task #202: exp, addmod, mulmod, signextend, sar, slt, sgt, mcopy.
contract YulMathShowcase {
    function exp2(uint256 e) external pure returns (uint256) {
        uint256 r;
        assembly { r := exp(2, e) }
        return r;
    }

    function addmod3(uint256 a, uint256 b, uint256 m) external pure returns (uint256) {
        uint256 r;
        assembly { r := addmod(a, b, m) }
        return r;
    }

    function mulmod3(uint256 a, uint256 b, uint256 m) external pure returns (uint256) {
        uint256 r;
        assembly { r := mulmod(a, b, m) }
        return r;
    }

    function signextend1(uint256 b, uint256 x) external pure returns (uint256) {
        uint256 r;
        assembly { r := signextend(b, x) }
        return r;
    }

    function sar1(uint256 shift, uint256 x) external pure returns (uint256) {
        uint256 r;
        assembly { r := sar(shift, x) }
        return r;
    }

    function slt1(int256 a, int256 b) external pure returns (uint256) {
        uint256 r;
        assembly { r := slt(a, b) }
        return r;
    }

    function sgt1(int256 a, int256 b) external pure returns (uint256) {
        uint256 r;
        assembly { r := sgt(a, b) }
        return r;
    }

    function mcopyRoundtrip(uint256 v) external pure returns (uint256) {
        uint256 r;
        assembly {
            mstore(0x00, v)
            mcopy(0x20, 0x00, 0x20)
            r := mload(0x20)
        }
        return r;
    }
}