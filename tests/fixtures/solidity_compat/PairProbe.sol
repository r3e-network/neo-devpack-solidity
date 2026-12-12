// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

interface V2Factory {
    function createPair(address a, address b) external returns (address);
    function getPair(address a, address b) external view returns (address);
    function allPairsLength() external view returns (uint256);
    function allPairs(uint256 i) external view returns (address);
}

interface V2Pair {
    function initialize(address a, address b) external;
    function factory() external view returns (address);
    function token0() external view returns (address);
    function token1() external view returns (address);
    function mint(address to) external returns (uint256);
    function burn(address to) external returns (uint256, uint256);
    function transfer(address to, uint256 value) external returns (bool);
    function balanceOf(address who) external view returns (uint256);
    function totalSupply() external view returns (uint256);
    function swap(uint256 a, uint256 b, address to, bytes calldata data) external;
    function getReserves() external view returns (uint112, uint112, uint32);
    function skim(address to) external;
    function sync() external;
}

interface Currency {
    function pay(address to, uint256 amount) external;
    function balanceOf(address who) external view returns (uint256);
}

contract PairProbe {
    V2Factory factory;
    V2Pair pair;
    Currency first;
    Currency second;

    constructor(V2Factory f, Currency a, Currency b) {
        factory = f;
        first = a;
        second = b;
    }

    function run(uint256 mode) external returns (uint256) {
        address a = address(first);
        address b = address(second);
        address to = address(this);
        if (mode == 0) {
            pair = V2Pair(factory.createPair(b, a));
            require(pair.factory() == address(factory), "factory");
            require(pair.token0() == a && pair.token1() == b, "order");
            require(factory.getPair(a, b) == address(pair) && factory.getPair(b, a) == address(pair), "mapping");
            require(factory.allPairs(0) == address(pair), "index");
            return factory.allPairsLength();
        }
        address pool = address(pair);
        if (mode == 1) {
            first.pay(pool, 1000000);
            second.pay(pool, 1000000);
            return pair.mint(to);
        }
        if (mode == 2 || mode == 9) {
            first.pay(pool, 10000);
            pair.swap(0, mode == 2 ? 9871 : 9872, to, hex"");
        } else if (mode == 3) {
            second.pay(pool, 5000);
            pair.swap(5000, 0, to, hex"");
        } else if (mode == 4) {
            pair.swap(0, 100, to, hex"00ff");
        } else if (mode == 5) {
            first.pay(pool, 23);
            second.pay(pool, 42);
            pair.skim(to);
        } else if (mode == 6) {
            first.pay(pool, 456);
            second.pay(pool, 123);
            pair.sync();
        } else if (mode == 7) {
            require(pair.transfer(pool, pair.balanceOf(to)), "LP transfer");
            (uint256 x, uint256 y) = pair.burn(to);
            return (x << 128) | y;
        } else if (mode == 8) {
            address other = factory.createPair(a, address(1));
            require(other != pool && other == factory.allPairs(1), "second pair");
            require(V2Pair(other).factory() == address(factory), "owner");
            require(factory.getPair(a, b) == pool && factory.getPair(address(1), a) == other, "lookup");
            return factory.allPairsLength();
        } else if (mode == 10) {
            factory.createPair(a, b);
        } else if (mode == 11) {
            pair.initialize(b, a);
        } else if (mode == 12) {
            factory.createPair(b, b);
        } else if (mode == 13) {
            factory.createPair(b, address(0));
        }
        return (first.balanceOf(to) << 128) | second.balanceOf(to);
    }

    function uniswapV2Call(address from, uint256 x, uint256 y, bytes calldata data) external {
        require(msg.sender == address(pair) && from == address(this), "caller");
        require(x == 0 && y == 100 && keccak256(data) == keccak256(hex"00ff"), "payload");
        second.pay(msg.sender, 101);
    }

    function snapshot() external view returns (uint256) {
        (uint112 x, uint112 y,) = pair.getReserves();
        require(x == first.balanceOf(address(pair)) && y == second.balanceOf(address(pair)), "reserve");
        return (uint256(x) << 96) | (uint256(y) << 64)
            | (pair.totalSupply() << 32) | pair.balanceOf(address(this));
    }

    function caught(uint256 mode) external returns (uint256) {
        try this.run(mode) returns (uint256) {
            return 0;
        } catch (bytes memory reason) {
            return uint256(keccak256(reason));
        }
    }
}
