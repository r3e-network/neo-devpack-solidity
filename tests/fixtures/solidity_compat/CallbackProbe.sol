// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

struct PoolKey { address currency0; address currency1; uint24 fee; int24 tickSpacing; address hooks; }
struct Liquidity { int24 tickLower; int24 tickUpper; int256 liquidityDelta; bytes32 salt; }
struct Swap { bool zeroForOne; int256 amountSpecified; uint160 sqrtPriceLimitX96; }

interface Manager {
    function initialize(PoolKey memory key, uint160 sqrtPriceX96) external returns (int24);
    function unlock(bytes calldata data) external returns (bytes memory);
    function mint(address to, uint256 id, uint256 amount) external;
    function burn(address from, uint256 id, uint256 amount) external;
    function balanceOf(address who, uint256 id) external view returns (uint256);
    function sync(address currency) external;
    function settle() external payable returns (uint256);
    function take(address currency, address to, uint256 amount) external;
    function modifyLiquidity(PoolKey memory key, Liquidity memory params, bytes calldata data) external returns (int256, int256);
    function donate(PoolKey memory key, uint256 a, uint256 b, bytes calldata data) external returns (int256);
    function swap(PoolKey memory key, Swap memory params, bytes calldata data) external returns (int256);
}

// Test-only currencies with a faucet for covering the callback's debts.
contract Coin {
    mapping(address => uint256) public balanceOf;
    function pay(address to, uint256 value) external { balanceOf[to] += value; }
    function transfer(address to, uint256 value) external returns (bool) {
        balanceOf[msg.sender] -= value;
        balanceOf[to] += value;
        return true;
    }
}
contract OtherCoin is Coin {}

// Modes in pool_flow.json start from fresh pools. Each result is a scalar,
// two signed int128 deltas packed as BalanceDelta, or a custom error selector.
contract CallbackProbe {
    Manager manager;
    Coin first;
    Coin second;

    constructor(Manager target, Coin a, Coin b) {
        manager = target;
        first = a;
        second = b;
    }

    function key() internal view returns (PoolKey memory) {
        return PoolKey(address(first), address(second), 3000, 60, address(0));
    }

    function run(uint256 mode) external returns (int256) {
        if (mode >= 4 && mode != 12 && mode != 14) require(manager.initialize(key(), 1 << 96) == 0, "initial price");
        bytes memory result = manager.unlock(abi.encode(mode));
        require(result.length == 32, "response size");
        return abi.decode(result, (int256));
    }

    function balances() external view returns (uint256) {
        return (first.balanceOf(address(manager)) << 96) | (second.balanceOf(address(manager)) << 64)
            | (first.balanceOf(address(this)) << 32) | second.balanceOf(address(this));
    }

    function caught(uint256 mode) external returns (uint256) {
        try this.run(mode) returns (int256) {
            return 0;
        } catch (bytes memory reason) {
            return uint32(bytes4(reason));
        }
    }

    function pay(Coin currency, int128 amount) internal {
        if (amount < 0) {
            uint256 debt = uint256(-int256(amount));
            manager.sync(address(currency));
            currency.pay(address(manager), debt);
            require(manager.settle() == debt, "debt");
        } else if (amount > 0) {
            manager.take(address(currency), address(this), uint256(int256(amount)));
        }
    }

    function settleBoth(int256 delta) internal {
        pay(first, int128(delta >> 128));
        pay(second, int128(delta));
    }

    function unlockCallback(bytes calldata data) external returns (bytes memory) {
        require(msg.sender == address(manager), "wrong caller");
        uint256 mode = abi.decode(data, (uint256));
        if (mode == 0) return data;
        if (mode <= 2) {
            manager.mint(address(this), 1, 5);
            require(manager.balanceOf(address(this), 1) == 5, "mint");
            if (mode == 1) {
                manager.burn(address(this), 1, 5);
                require(manager.balanceOf(address(this), 1) == 0, "burn");
            }
            return data;
        }
        if (mode == 3) {
            pay(first, -7);
            pay(first, 7);
            return abi.encode(first.balanceOf(address(this)));
        }
        if (mode == 12) return manager.unlock(data);
        // Mode 14 closes the position created by a previous mode 5 transaction.
        int256 size = mode == 14 ? int256(-1000000) : int256(1000000);
        (int256 delta, int256 fees) = manager.modifyLiquidity(key(), Liquidity(-60, 60, size, bytes32(0)), hex"");
        require(fees == 0, "fees");
        settleBoth(delta);
        if (mode == 4 || mode == 14) return abi.encode(delta);
        if (mode == 9) {
            (delta, fees) = manager.modifyLiquidity(key(), Liquidity(-60, 60, -1000000, bytes32(0)), hex"");
            require(fees == 0, "remove fees");
        } else if (mode == 10) {
            delta = manager.donate(key(), 11, 17, hex"");
        } else {
            bool left = mode != 6 && mode != 8;
            int256 amount = mode == 7 || mode == 8 ? int256(98) : int256(-100);
            if (mode == 13) amount = -3100;
            uint160 limit = left ? 4295128740 : 1461446703485210103287273052203988822378723970341;
            if (mode == 13) limit = 78754240422856966435523493930;
            delta = manager.swap(key(), Swap(left, amount, limit), hex"");
            if (mode == 11) {
                settleBoth(delta);
                (delta, fees) = manager.modifyLiquidity(key(), Liquidity(-60, 60, -1000000, bytes32(0)), hex"");
            }
        }
        settleBoth(delta);
        return abi.encode(delta);
    }
}
