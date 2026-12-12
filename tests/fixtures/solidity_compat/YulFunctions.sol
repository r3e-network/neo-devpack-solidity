// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract YulFunctions {
    uint256 private constant SCALE = 10;

    function factorial() external pure returns (uint256 n) {
        assembly {
            n := fac(6)
            function fac(x) -> result {
                result := 1
                if lt(x, 2) { leave }
                result := mul(x, fac(sub(x, 1)))
            }
        }
    }

    function mutual() external pure returns (uint256 n) {
        assembly {
            function even(x) -> result {
                if iszero(x) { result := 1 leave }
                result := odd(sub(x, 1))
            }
            function odd(x) -> result {
                if iszero(x) { leave }
                result := even(sub(x, 1))
            }
            n := add(mul(10, even(8)), odd(7))
        }
    }

    function tuples() external pure returns (uint256 n) {
        assembly {
            function flip(a, b) -> c, d { c := b d := a }
            let x, y := flip(2, 7)
            let z, w
            z, n := flip(x, y)
            n := add(add(mul(n, SCALE), z), w)
        }
    }

    function nested() external pure returns (uint256 n) {
        assembly {
            function twice(x) -> y { y := add(x, x) }
            function sum(limit) -> total {
                function step(x) -> y { y := twice(add(x, 1)) }
                for { let i := 0 } lt(i, limit) { i := add(i, 1) } {
                    if eq(i, 2) { continue }
                    if eq(i, 4) { leave }
                    total := add(total, step(i))
                }
                total := 100
            }
            n := sum(8)
        }
    }

    function memoryOrder() external pure returns (uint256 n) {
        assembly {
            function writeAt(p, v) { mstore(p, v) }
            function next() -> x {
                x := add(mload(0), 1)
                writeAt(0, x)
            }
            function digits(a, b) -> x { x := add(mul(10, a), b) }
            mstore(0, 2)
            n := add(digits(next(), next()), mul(100, mload(0)))
            n := add(n, mul(1000, mload(0)))
        }
    }

    function scopes() external pure returns (uint256 n) {
        assembly {
            {
                function local(x) -> y { y := add(x, 3) }
                n := local(1)
            }
            {
                function local(x) -> y { y := mul(x, 3) }
                n := local(n)
            }
        }
        assembly {
            function local(x) -> y { y := add(x, 1) }
            n := local(n)
        }
    }

    function exitChain() external pure returns (uint256 n) {
        assembly {
            function check(x) {
                if lt(x, 4) { leave }
                let p := mload(0x40)
                mstore(p, add(p, x))
                return(p, 32)
            }
            function run(x) {
                for { let i := 0 } lt(i, x) { i := add(i, 1) } { check(i) }
            }
            run(6)
            n := 999
        }
    }

    function exitZero() external pure returns (uint256 n) {
        assembly {
            function done() { mstore(0, 0) return(0, 32) }
            done()
            n := 9
        }
    }

    function resumeAfterLeave() external pure returns (uint256 n) {
        assembly {
            function guard(x) {
                if x { leave }
                mstore(0, 0)
                return(0, 32)
            }
            guard(1)
            n := 85
        }
    }

    function exitFromExpression() external pure returns (uint256 n) {
        assembly {
            function descend(x) -> y {
                if iszero(x) { mstore(0, 37) return(0, 32) }
                y := add(100, descend(sub(x, 1)))
            }
            function outer(x) -> y { y := mul(2, x) }
            n := add(9, outer(descend(4)))
        }
    }

    function ordinaryTuple() external pure returns (uint256 n) {
        assembly {
            function split(x) -> a, b {
                if iszero(x) { mstore(0, 0) return(0, 32) }
                a := add(x, 1)
                b := x
            }
            let p, q := split(7)
            n := sub(p, q)
        }
    }

    function transientWord() external returns (uint256 n) {
        assembly {
            function bump(p) {
                tstore(p, add(tload(p), 1))
            }
            tstore(5, 91)
            bump(5)
            n := tload(5)
            tstore(5, 0)
        }
    }
}
