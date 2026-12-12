// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
contract Coins is ERC20 {
    constructor() ERC20("Coins","COIN") {}
    function issue() external { _mint(msg.sender, 100); }
    function run() external returns(uint) {
        address a = address(1); address b = address(2);
        _mint(a, 100);
        _transfer(a,b,30);
        _burn(a,20);
        _approve(a,b,8);
        _spendAllowance(a,b,3);
        if (totalSupply()!=80) return 101;
        if (balanceOf(a)!=50) return 102;
        if (balanceOf(b)!=30) return 103;
        return allowance(a,b);
    }
}
