// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

type Int is int256;
type UInt is uint256;

using {addI as +} for Int global;
using {addU as +} for UInt global;
using {mulI as *} for Int global;
using {eqI as ==} for Int global;

function addI(Int a, Int b) pure returns (Int) {
    return Int.wrap(Int.unwrap(a) + Int.unwrap(b));
}

function addU(UInt a, UInt b) pure returns (UInt) {
    return UInt.wrap(UInt.unwrap(a) + UInt.unwrap(b));
}

function mulI(Int a, Int b) pure returns (Int) {
    return Int.wrap(Int.unwrap(a) * Int.unwrap(b));
}

function eqI(Int a, Int b) pure returns (bool) {
    return Int.unwrap(a) == Int.unwrap(b);
}

contract UserDefinedOperatorShowcase {
    function add(Int a, Int b) external pure returns (Int) {
        return a + b;
    }

    function addUInt(UInt a, UInt b) external pure returns (UInt) {
        return a + b;
    }

    function mul(Int a, Int b) external pure returns (Int) {
        return a * b;
    }

    function eq(Int a, Int b) external pure returns (bool) {
        return a == b;
    }
}