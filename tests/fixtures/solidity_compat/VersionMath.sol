// SPDX-License-Identifier: MIT
pragma solidity >=0.5.0 <0.9.0;

// The differential harness adds an exact compiler pragma before this one.
contract VersionMath {
    function plus(uint a, uint b) internal pure returns (uint) {
        return a + b;
    }

    function wide() external pure returns (uint) {
        return plus(~uint(0), 1);
    }

    function narrow() external pure returns (uint) {
        uint8 x = 255;
        x++;
        x -= 2;
        x *= 3;
        return uint(x);
    }

    function signed() external pure returns (uint) {
        int8 x = 127;
        x += 1;
        return x == -128 ? 1 : 0;
    }

    function powers() external pure returns (uint) {
        uint a = 2;
        uint b = 3;
        uint c = 2;
        require(a ** (b ** c) == 512);
        require((a ** b) ** c == 64);
        return a ** b ** c;
    }

    function zeroDivisor() external pure returns (uint) {
        uint divisor = 0;
        return uint(1) / divisor;
    }
}
