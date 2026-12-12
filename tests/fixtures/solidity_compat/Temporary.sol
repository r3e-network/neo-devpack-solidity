// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC20TemporaryApproval} from "@openzeppelin/contracts/token/ERC20/extensions/draft-ERC20TemporaryApproval.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
contract Temporary is ERC20TemporaryApproval {
    constructor() ERC20("Credits","CRD") {}
    function run() external returns(uint) {
        address a = address(1); address b = address(2);
        _approve(a,b,8);
        _temporaryApprove(a,b,12);
        if (allowance(a,b)!=20) return 101;
        if (allowance(a,address(3))!=0) return 102;
        _spendAllowance(a,b,9);
        if (allowance(a,b)!=11) return 103;
        _spendAllowance(a,b,5);
        return allowance(a,b);
    }
}
