// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

struct PoolKey { address currency0; address currency1; uint24 fee; int24 tickSpacing; address hooks; }
struct Liquidity { int24 tickLower; int24 tickUpper; int256 liquidityDelta; bytes32 salt; }
struct Swap { bool zeroForOne; int256 amountSpecified; uint160 sqrtPriceLimitX96; }

interface Manager {
    function updateDynamicLPFee(PoolKey memory key, uint24 fee) external;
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

    address hook;
    address activeHook;
    address feeHook;

    constructor(Manager target, Coin a, Coin b, address h, address f) {
        feeHook = f;
        hook = h;
        manager = target;
        first = a;
        second = b;
    }

    function key() internal view returns (PoolKey memory) {
        uint24 fee = activeHook == feeHook ? 0x800000 : 3000;
        return PoolKey(address(first), address(second), fee, 60, activeHook);
    }

    function run(uint256 mode) external returns (int256) {
        activeHook = mode >= 15 ? hook : address(0);
        if (mode >= 20) activeHook = feeHook;
        if ((mode >= 4 && mode <= 13 && mode != 12) || mode == 15 || (mode >= 18 && mode <= 20)) {
            require(manager.initialize(key(), 1 << 96) == 0, "initial price");
        }
        bytes memory result = manager.unlock(abi.encode(mode));
        require(result.length == 32, "response size");
        return abi.decode(result, (int256));
    }

    function balances() external view returns (uint256) {
        return (first.balanceOf(address(manager)) << 96) | (second.balanceOf(address(manager)) << 64)
            | (first.balanceOf(address(this)) << 32) | second.balanceOf(address(this));
    }

    function hookBalances() external view returns (uint256) {
        return (first.balanceOf(hook) << 32) | second.balanceOf(hook);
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
        // Modes 20-23 share a dynamic fee pool across transactions.
        if (mode >= 20) {
            if (mode == 20) {
                (int256 added,) = manager.modifyLiquidity(key(), Liquidity(-60, 60, 1000000, bytes32(0)), hex"");
                settleBoth(added);
            }
            bytes memory options = hex"";
            if (mode == 20) options = hex"01";
            if (mode == 22) options = hex"0102";
            if (mode == 23) options = hex"010203";
            int256 exchanged = manager.swap(key(), Swap(true, -100, 4295128740), options);
            settleBoth(exchanged);
            return abi.encode(exchanged);
        }
        // Mode 14 closes the position created by a previous mode 5 transaction.
        if (mode == 16) {
            int256 gift = manager.donate(key(), 11, 17, hex"");
            settleBoth(gift);
            return abi.encode(gift);
        }
        int256 size = mode == 14 || mode == 17 ? int256(-1000000) : int256(1000000);
        (int256 delta, int256 fees) = manager.modifyLiquidity(key(), Liquidity(-60, 60, size, bytes32(0)), hex"");
        require(mode == 17 || fees == 0, "fees");
        settleBoth(delta);
        if (mode == 4 || mode == 14 || mode == 17) return abi.encode(delta);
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
            bytes memory hookData = mode == 15 ? bytes(hex"001122ff") : bytes("");
            if (mode == 18) hookData = hex"01";
            if (mode == 19) hookData = hex"0203";
            delta = manager.swap(key(), Swap(left, amount, limit), hookData);
            if (mode == 11) {
                settleBoth(delta);
                (delta, fees) = manager.modifyLiquidity(key(), Liquidity(-60, 60, -1000000, bytes32(0)), hex"");
            }
        }
        settleBoth(delta);
        return abi.encode(delta);
    }
}

// Test hook. The deployment must set all fourteen V4 permission bits.
contract SwapHook {
    Manager manager;
    address caller;
    uint256 public phase;

    constructor(Manager target) { manager = target; }

    function advance(address sender, PoolKey calldata k, uint256 next) internal {
        require(msg.sender == address(manager) && k.hooks == address(this), "hook address");
        require(sender == caller && phase + 1 == next, "order");
        phase = next;
    }

    function beforeInitialize(address sender, PoolKey calldata k, uint160 price) external returns (bytes4) {
        caller = sender;
        advance(sender, k, 1);
        require(price == 1 << 96, "price");
        return this.beforeInitialize.selector;
    }

    function afterInitialize(address sender, PoolKey calldata k, uint160 price, int24 tick) external returns (bytes4) {
        advance(sender, k, 2);
        require(price == 1 << 96 && tick == 0, "tick");
        return this.afterInitialize.selector;
    }

    function beforeAddLiquidity(address sender, PoolKey calldata k, Liquidity calldata p, bytes calldata data)
        external returns (bytes4) {
        advance(sender, k, 3);
        require(p.tickLower == -60 && p.tickUpper == 60 && p.liquidityDelta == 1000000 && data.length == 0, "add");
        return this.beforeAddLiquidity.selector;
    }

    function afterAddLiquidity(address sender, PoolKey calldata k, Liquidity calldata p, int256 delta,
        int256 fees, bytes calldata data) external returns (bytes4, int256) {
        advance(sender, k, 4);
        require(p.liquidityDelta == 1000000 && fees == 0 && data.length == 0, "add fees");
        require(int128(delta >> 128) == -2996 && int128(delta) == -2996, "add delta");
        return (this.afterAddLiquidity.selector, 0);
    }

    function beforeSwap(address sender, PoolKey calldata k, Swap calldata p, bytes calldata data)
        external returns (bytes4, int256, uint24) {
        advance(sender, k, 5);
        require(p.zeroForOne && p.amountSpecified == -100 && p.sqrtPriceLimitX96 == 4295128740, "input");
        manager.take(k.currency0, address(this), 5);
        // Reject only after mutating the hook, manager and currency.
        if (data.length == 1) return (bytes4(0), 0, 0);
        if (data.length == 2) revert("cancel");
        require(keccak256(data) == keccak256(hex"001122ff"), "data");
        return (this.beforeSwap.selector, int256(5) << 128, 0);
    }

    function afterSwap(address sender, PoolKey calldata k, Swap calldata p, int256 delta, bytes calldata data)
        external returns (bytes4, int128) {
        advance(sender, k, 6);
        require(p.amountSpecified == -100 && data.length == 4, "params");
        require(int128(delta >> 128) == -95 && int128(delta) == 93, "output");
        manager.take(k.currency1, address(this), 3);
        return (this.afterSwap.selector, 3);
    }

    function beforeDonate(address sender, PoolKey calldata k, uint256 a, uint256 b, bytes calldata data)
        external returns (bytes4) {
        advance(sender, k, 7);
        require(a == 11 && b == 17 && data.length == 0, "donate");
        return this.beforeDonate.selector;
    }

    function afterDonate(address sender, PoolKey calldata k, uint256 a, uint256 b, bytes calldata data)
        external returns (bytes4) {
        advance(sender, k, 8);
        require(a == 11 && b == 17 && data.length == 0, "donated");
        return this.afterDonate.selector;
    }

    function beforeRemoveLiquidity(address sender, PoolKey calldata k, Liquidity calldata p, bytes calldata data)
        external returns (bytes4) {
        advance(sender, k, 9);
        require(p.liquidityDelta == -1000000 && data.length == 0, "remove");
        return this.beforeRemoveLiquidity.selector;
    }

    function afterRemoveLiquidity(address sender, PoolKey calldata k, Liquidity calldata p,
        int256 delta, int256 fees, bytes calldata data) external returns (bytes4, int256) {
        advance(sender, k, 10);
        require(p.liquidityDelta == -1000000 && data.length == 0 && delta > 0 && fees > 0, "removed");
        manager.take(k.currency0, address(this), 2);
        return (this.afterRemoveLiquidity.selector, int256(2) << 128);
    }
}

// This hook uses only AFTER_INITIALIZE and BEFORE_SWAP (0x1080).
contract FeeHook {
    Manager manager;

    constructor(Manager target) { manager = target; }

    function afterInitialize(address, PoolKey calldata k, uint160, int24) external returns (bytes4) {
        require(msg.sender == address(manager) && k.hooks == address(this) && k.fee == 0x800000, "pool");
        manager.updateDynamicLPFee(k, 30000);
        return this.afterInitialize.selector;
    }

    function beforeSwap(address, PoolKey calldata k, Swap calldata, bytes calldata data)
        external view returns (bytes4, int256, uint24) {
        require(msg.sender == address(manager) && k.fee == 0x800000, "manager");
        uint24 fee;
        if (data.length == 1) fee = 0x400000 | 50000;
        if (data.length == 2) fee = 0x400000 | 1000001;
        if (data.length == 3) fee = 0x400000;
        return (this.beforeSwap.selector, 0, fee);
    }
}
