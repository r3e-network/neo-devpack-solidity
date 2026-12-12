// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
contract Events {
    event Log2(bool used);
    event Ping(uint256 indexed id, uint256 count);
    bytes32 constant SIG = keccak256("Ping(uint256,uint256)");
    function run() external {
        assembly {
            mstore(0, 123)
            log2(0, 32, SIG, 7)
            log2(30, 2, 11, not(0))
            log0(0, 0)
            log1(0, 0, 5)
            log4(0, 0, 1, 2, 3, 4)
        }
    }
}
