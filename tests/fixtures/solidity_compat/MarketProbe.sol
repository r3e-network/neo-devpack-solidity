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
    function dropReserve(address asset) external;
    function supply(address asset, uint256 amount, address account, uint16 code) external;
    function deposit(address asset, uint256 amount, address account, uint16 code) external;
    function withdraw(address asset, uint256 amount, address account) external returns (uint256);
}

interface PackedPool {
    function supply(bytes32 args) external;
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

// Receipt token at a constant index of one ray.
contract MarketReceipt {
    address public pool;
    Asset public asset;
    mapping(address => uint256) public scaledBalanceOf;
    uint256 public totalSupply;
    constructor(address market, Asset token) {
        pool = market;
        asset = token;
    }
    function mint(address caller, address to, uint256 amount, uint256 index) external returns (bool) {
        require(msg.sender == pool && caller == to && index == 1e27, "mint");
        bool first = scaledBalanceOf[to] == 0;
        scaledBalanceOf[to] += amount;
        totalSupply += amount;
        return first;
    }
    function burn(address from, address to, uint256 amount, uint256 index) external {
        require(msg.sender == pool && index == 1e27, "burn");
        scaledBalanceOf[from] -= amount;
        totalSupply -= amount;
        require(asset.transfer(to, amount), "transfer");
    }
}

// The same test client supplies the configurator, zero debt and zero rates.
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
    function totalSupply() external pure returns (uint256) { return 0; }
    function scaledTotalSupply() external pure returns (uint256) { return 0; }
    function getSupplyData() external pure returns (uint256, uint256, uint256, uint40) {
        return (0, 0, 0, 0);
    }
    function calculateInterestRates(Rates calldata rates) external pure returns (uint256, uint256, uint256) {
        require(rates.added != rates.taken && rates.receipt != address(0), "rates");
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
