// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {TickBitmap} from "@uniswap/v4-core/src/libraries/TickBitmap.sol";
import {Pool} from "@uniswap/v4-core/src/libraries/Pool.sol";

contract SignedWords {
    function compressed(int24 tick, int24 spacing) external pure returns (int24) {
        return TickBitmap.compress(tick, spacing);
    }

    function liquidity(int24 spacing) external pure returns (uint128) {
        return Pool.tickSpacingToMaxLiquidityPerTick(spacing);
    }

    function quotient(int256 x, int256 y) external pure returns (int256 result) {
        assembly { result := sdiv(x, y) }
    }

    function remainder(int256 x, int256 y) external pure returns (int256 result) {
        assembly { result := smod(x, y) }
    }

    function extend(uint256 index, uint256 x) external pure returns (int256 result) {
        assembly { result := signextend(index, x) }
    }

    function boundary(int256 divisor) external pure returns (int256 result) {
        assembly { result := sdiv(shl(255, 1), divisor) }
    }

    function negativeIndex(uint256 x) external pure returns (int256 result) {
        assembly { result := signextend(not(0), x) }
    }
}
