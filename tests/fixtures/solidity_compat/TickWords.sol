// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {TickBitmap} from "@uniswap/v4-core/src/libraries/TickBitmap.sol";
import {Pool} from "@uniswap/v4-core/src/libraries/Pool.sol";

contract TickWords {
    using TickBitmap for mapping(int16 => uint256);
    using Pool for Pool.State;

    mapping(int16 => uint256) private words;
    mapping(uint256 => Pool.State) private pools;

    function flip(int24 tick, int24 spacing, int16 index) external returns (uint256) {
        words.flipTick(tick, spacing);
        return words[index];
    }

    function nested(int24 tick, int24 spacing, int16 index) external returns (uint256) {
        pools[7].tickBitmap[index] = 42;
        pools[9].tickBitmap[index] = 31;
        pools[7].tickBitmap.flipTick(tick, spacing);
        require(pools[9].tickBitmap[index] == 31);
        return pools[7].tickBitmap[index];
    }

    function twice(int24 tick, int24 spacing, int16 index) external returns (uint256) {
        words[index] = 779;
        words.flipTick(tick, spacing);
        words.flipTick(tick, spacing);
        return words[index];
    }

    function update(int24 tick, int128 added, int128 removed) external returns (int256) {
        Pool.State storage pool = pools[3];
        pool.feeGrowthGlobal0X128 = 17;
        pool.feeGrowthGlobal1X128 = 21;
        pool.updateTick(tick, added, true);
        pool.updateTick(tick, -removed, true);
        Pool.TickInfo storage info = pool.ticks[tick];
        return int256(uint256(info.liquidityGross)) * 1000000 + int256(info.liquidityNet) * 10000
            + int256(info.feeGrowthOutside0X128 * 100 + info.feeGrowthOutside1X128);
    }

    function next(int24 tick, int24 spacing, bool left) external returns (int256) {
        words.flipTick(-18, 3);
        words.flipTick(12, 3);
        (int24 result, bool initialized) = words.nextInitializedTickWithinOneWord(tick, spacing, left);
        return int256(result) * 10 + (initialized ? int256(1) : int256(0));
    }

    function misaligned(int24 tick, int24 spacing) external returns (uint256) {
        try this.flip(tick, spacing, 0) returns (uint256) {
            return 0;
        } catch (bytes memory reason) {
            return uint256(keccak256(reason));
        }
    }
}
