// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

struct Configuration { uint256 data; }

struct Rates {
    uint256 unbacked;
    uint256 added;
    uint256 taken;
    uint256 stable;
    uint256 variableDebt;
    uint256 average;
    uint256 factor;
    address reserve;
    address receipt;
}

interface Provider {
    function setAddress(bytes32 id, address value) external;
    function getPoolConfigurator() external view returns (address);
}

interface Lending {
    function updateBridgeProtocolFee(uint256 fee) external;
    function updateFlashloanPremiums(uint128 total, uint128 protocol) external;
    function initReserve(address asset, address receipt, address stable, address variableDebt, address strategy) external;
    function getReserveAddressById(uint16 id) external view returns (address);
    function setConfiguration(address asset, Configuration calldata config) external;
    function setReserveInterestRateStrategyAddress(address asset, address strategy) external;
    function swapBorrowRateMode(address asset, uint256 mode) external;
    function dropReserve(address asset) external;
    function supply(address asset, uint256 amount, address account, uint16 code) external;
    function deposit(address asset, uint256 amount, address account, uint16 code) external;
    function liquidationCall(address collateral, address debt, address user, uint256 amount, bool receiveAToken) external;
    function borrow(address asset, uint256 amount, uint256 mode, uint16 code, address account) external;
    function repay(address asset, uint256 amount, uint256 mode, address account) external returns (uint256);
    function repayWithATokens(address asset, uint256 amount, uint256 mode) external returns (uint256);
    function withdraw(address asset, uint256 amount, address account) external returns (uint256);
}

interface PackedPool {
    function supply(bytes32 args) external;
    function liquidationCall(bytes32 args1, bytes32 args2) external;
    function swapBorrowRateMode(bytes32 args) external;
    function borrow(bytes32 args) external;
    function repay(bytes32 args) external returns (uint256);
    function repayWithATokens(bytes32 args) external returns (uint256);
    function withdraw(bytes32 args) external returns (uint256);
}

interface Receipt {
    function scaledBalanceOf(address account) external view returns (uint256);
    function totalSupply() external view returns (uint256);
}

interface Asset {
    function transfer(address to, uint256 amount) external returns (bool);
    function balanceOf(address account) external view returns (uint256);
}

// Disposable test currency. The test market is the only spender.
contract MarketAsset {
    mapping(address => uint256) public balanceOf;
    address public pool;
    constructor(address market, address user) {
        pool = market;
        balanceOf[user] = 1000;
    }
    function transferFrom(address from, address to, uint256 amount) external returns (bool) {
        require(msg.sender == pool, "pool");
        balanceOf[from] -= amount;
        balanceOf[to] += amount;
        return true;
    }
    function transfer(address to, uint256 amount) external returns (bool) {
        balanceOf[msg.sender] -= amount;
        balanceOf[to] += amount;
        return true;
    }
}

interface DepositToken {
    function initialize(address pool, address treasury, address asset, address controller,
                        uint8 decimals, string calldata name, string calldata symbol, bytes calldata params) external;
}
interface DebtToken {
    function initialize(address pool, address asset, address controller,
                        uint8 decimals, string calldata name, string calldata symbol, bytes calldata params) external;
}

// Local configurator and fixed test price feed. The three reserve tokens are upstream contracts.
contract MarketProbe {
    function configure(Provider provider) external returns (uint256) {
        provider.setAddress("POOL_CONFIGURATOR", address(this));
        return provider.getPoolConfigurator() == address(this) ? 1 : 0;
    }
    function fees(Lending market) external returns (uint256) {
        market.updateBridgeProtocolFee(37);
        market.updateFlashloanPremiums(9, 3000);
        return 1;
    }
    function reserve(Lending market, address asset, address receipt, uint16 id) external returns (uint256) {
        market.initReserve(asset, receipt, address(this), address(this), address(this));
        return market.getReserveAddressById(id) == asset ? 1 : 0;
    }
    function activate(Lending market, address asset) external returns (uint256) {
        market.setConfiguration(asset, Configuration(1 << 56));
        return 1;
    }
    function remove(Lending market, address asset) external returns (uint256) {
        market.dropReserve(asset);
        return 1;
    }
    // The placeholder reserve is dropped before trading starts.
    function totalSupply() external pure returns (uint256) { return 0; }
    int256 private price = 3;
    function latestAnswer() external view returns (int256) { return price; }
    function markdown() external returns (uint256) { price = 1; return 1; }
    function getAssetPrice(address) external pure returns (uint256) { return 3; }
    function list(Lending market, address asset, address receipt, address stable, address variableDebt,
                  Provider provider, address oracle, uint16 id) external returns (uint256) {
        provider.setAddress("PRICE_ORACLE", oracle);
        DepositToken(receipt).initialize(address(market), address(this), asset, address(0), 0, "Deposit", "aT", "");
        DebtToken(stable).initialize(address(market), asset, address(0), 0, "Stable", "sT", "");
        DebtToken(variableDebt).initialize(address(market), asset, address(0), 0, "Variable", "vT", "");
        market.initReserve(asset, receipt, stable, variableDebt, address(this));
        return market.getReserveAddressById(id) == asset ? 1 : 0;
    }
    function enableCredit(Lending market, address asset) external returns (uint256) {
        // 50% loan-to-value, 80% liquidation threshold, reserve active and borrowing enabled.
        market.setConfiguration(asset, Configuration(5000 | (8000 << 16) | (10500 << 32) | (1 << 56) | (1 << 58)));
        return 1;
    }
    function enableRates(Lending market, address quote, address strategy) external returns (uint256) {
        price = 3;
        market.setReserveInterestRateStrategyAddress(quote, strategy);
        uint256 flags = (1 << 56) | (1 << 58) | (1 << 59);
        market.setConfiguration(quote, Configuration(5000 | (8000 << 16) | (10500 << 32) | flags));
        return 1;
    }
    function clock() external view returns (uint256) { return block.timestamp; }
    function draw(Lending market, address quote, uint256 amount, uint256 packed) external returns (uint256) {
        // Reserve 0 is the quote currency. Start both debts at the same timestamp.
        if (packed == 0) {
            market.borrow(quote, amount, 1, 0, address(this));
        } else {
            PackedPool(address(market)).borrow(bytes32((uint256(1) << 144) | (amount << 16)));
        }
        market.borrow(quote, 60, 2, 0, address(this));
        return Asset(quote).balanceOf(address(this));
    }
    function switchRate(Lending market, address quote, uint256 mode, uint256 packed) external returns (uint256) {
        if (packed == 0) market.swapBorrowRateMode(quote, mode);
        else PackedPool(address(market)).swapBorrowRateMode(bytes32(mode << 16));
        return 1;
    }
    function payStable(Lending market, address quote, uint256 amount, uint256 packed) external returns (uint256) {
        if (packed == 0) return market.repay(quote, amount, 1, address(this));
        return PackedPool(address(market)).repay(bytes32((uint256(1) << 144) | (amount << 16)));
    }
    // These calls revert inside the pool. Commit the outer transaction to check rollback.
    function rejected(Lending market, address asset, uint256 mode, uint256 amount) external returns (uint256) {
        if (mode == 0) {
            try market.withdraw(asset, amount, address(this)) returns (uint256) {
                revert("unexpected withdrawal");
            } catch Error(string memory reason) {
                require(keccak256(bytes(reason)) == keccak256(bytes("35")), "wrong withdrawal error");
                return 35;
            }
        }
        try market.borrow(asset, amount, mode, 0, address(this)) {
            revert("unexpected borrow");
        } catch Panic(uint256 code) {
            return code;
        }
    }
    function credit(Lending market, address asset, uint256 mode, uint256 amount) external returns (uint256) {
        if (mode == 0) market.borrow(asset, amount, 2, 73, address(this));
        else if (mode == 1) return market.repay(asset, amount, 2, address(this));
        else if (mode == 2) return market.repayWithATokens(asset, amount, 2);
        else {
            bytes32 args = bytes32((uint256(2) << 144) | (amount << 16) | 1);
            if (mode == 3) PackedPool(address(market)).borrow(args | bytes32(uint256(73) << 152));
            else if (mode == 4) return PackedPool(address(market)).repay(args);
            else return PackedPool(address(market)).repayWithATokens(args);
        }
        return Asset(asset).balanceOf(address(this));
    }
    function calculateInterestRates(Rates calldata rates) external pure returns (uint256, uint256, uint256) {
        require(rates.receipt != address(0), "rates");
        return (0, 0, 0);
    }
    function snapshot(Asset asset, Receipt receipt) external view returns (uint256) {
        uint256 balances = asset.balanceOf(address(this)) * 10000 + asset.balanceOf(address(receipt));
        uint256 claims = receipt.scaledBalanceOf(address(this)) * 10000 + receipt.totalSupply();
        return balances * 100000000 + claims;
    }
    function packed(PackedPool market, address asset, uint256 mode, uint256 amount) external returns (uint256) {
        // The active asset is reserve 1. Use referral code 73 for supply.
        uint256 args = (amount << 16) | 1;
        if (mode == 0) {
            market.supply(bytes32(args | (uint256(73) << 144)));
            return Asset(asset).balanceOf(address(this));
        }
        return market.withdraw(bytes32(args));
    }
    function run(Lending market, address asset, uint256 mode, uint256 amount) external returns (uint256) {
        if (mode == 0) market.supply(asset, amount, address(this), 0);
        else if (mode == 1) market.deposit(asset, amount, address(this), 0);
        else return market.withdraw(asset, amount, address(this));
        return Asset(asset).balanceOf(address(this));
    }
}

// A different caller supplies the second reserve and settles the borrower's debt.
contract MarketMaker {
    function supply(Lending market, address quote) external returns (uint256) {
        market.supply(quote, 800, address(this), 0);
        return Asset(quote).balanceOf(address(this));
    }
    function settle(Lending market, address asset, address quote, address user, uint256 packed)
        external returns (uint256) {
        if (packed == 0) {
            market.liquidationCall(asset, quote, user, type(uint256).max, false);
        } else {
            // Collateral is reserve 1, quote is reserve 0, receive the underlying.
            bytes32 args = bytes32((uint256(uint160(user)) << 32) | 1);
            PackedPool(address(market)).liquidationCall(args, bytes32(uint256(type(uint128).max)));
        }
        return Asset(asset).balanceOf(address(this));
    }
    function redeem(Lending market, address quote) external returns (uint256) {
        return market.withdraw(quote, type(uint256).max, address(this));
    }
}
