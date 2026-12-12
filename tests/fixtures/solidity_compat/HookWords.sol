// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {Hooks} from "@uniswap/v4-core/src/libraries/Hooks.sol";
import {ParseBytes} from "@uniswap/v4-core/src/libraries/ParseBytes.sol";
import {IHooks} from "@uniswap/v4-core/src/interfaces/IHooks.sol";
import {PoolKey} from "@uniswap/v4-core/src/types/PoolKey.sol";
import {Currency} from "@uniswap/v4-core/src/types/Currency.sol";
import {SwapParams} from "@uniswap/v4-core/src/types/PoolOperation.sol";
import {BalanceDelta} from "@uniswap/v4-core/src/types/BalanceDelta.sol";
import {BeforeSwapDelta} from "@uniswap/v4-core/src/types/BeforeSwapDelta.sol";

contract HookWords {
    using Hooks for IHooks;
    using ParseBytes for bytes;

    function poolKey() internal view returns (PoolKey memory) {
        return PoolKey(Currency.wrap(address(1)), Currency.wrap(address(2)), 500, -3, IHooks(address(this)));
    }

    function check(address sender, PoolKey calldata key) internal view {
        require(sender == address(7) && address(key.hooks) == address(this));
        require(Currency.unwrap(key.currency0) == address(1) && Currency.unwrap(key.currency1) == address(2));
        require(key.fee == 500 && key.tickSpacing == -3);
    }

    function beforeInitialize(address sender, PoolKey calldata key, uint160 price) external view returns (bytes4) {
        check(sender, key);
        require(price > 0);
        return price == 1 ? bytes4(0) : IHooks.beforeInitialize.selector;
    }

    function afterSwap(address sender, PoolKey calldata key, SwapParams calldata params, BalanceDelta delta,
        bytes calldata data) external view returns (bytes4, int128) {
        check(sender, key);
        require(params.zeroForOne && params.sqrtPriceLimitX96 == 88);
        require(BalanceDelta.unwrap(delta) == -9 && keccak256(data) == keccak256(hex"001122ff"));
        return (IHooks.afterSwap.selector, int128(params.amountSpecified));
    }

    function beforeSwap(address sender, PoolKey calldata key, SwapParams calldata params, bytes calldata data)
        external view returns (bytes4, BeforeSwapDelta, uint24) {
        check(sender, key);
        require(!params.zeroForOne && params.sqrtPriceLimitX96 == 99 && data.length == 0);
        return (IHooks.beforeSwap.selector, BeforeSwapDelta.wrap(params.amountSpecified), 301);
    }

    function init(uint160 price) external returns (uint256) {
        bytes memory payload = abi.encodeCall(IHooks.beforeInitialize, (address(7), poolKey(), price));
        return IHooks(address(this)).callHook(payload).length;
    }

    function afterCall(int256 amount) external returns (int256) {
        SwapParams memory params = SwapParams(true, amount, 88);
        bytes memory payload = abi.encodeCall(IHooks.afterSwap,
            (address(7), poolKey(), params, BalanceDelta.wrap(-9), hex"001122ff"));
        return IHooks(address(this)).callHookWithReturnDelta(payload, true);
    }

    function beforeCall(int256 amount) external returns (int256) {
        SwapParams memory params = SwapParams(false, amount, 99);
        bytes memory payload = abi.encodeCall(IHooks.beforeSwap, (address(7), poolKey(), params, bytes("")));
        bytes memory result = IHooks(address(this)).callHook(payload);
        require(result.length == 96);
        return result.parseReturnDelta() * 1000 + int256(uint256(result.parseFee()));
    }

    function rejected(uint160 price) external returns (uint256) {
        try this.init(price) returns (uint256) {
            return 0;
        } catch (bytes memory reason) {
            // Wrapped hook errors contain the contract's chain-specific address.
            return price == 0 ? reason.length : uint256(keccak256(reason));
        }
    }
}
