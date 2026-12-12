// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC1155} from "@openzeppelin/contracts/token/ERC1155/ERC1155.sol";
contract Many is ERC1155 {
    constructor() ERC1155("ar://{id}") {}
    function run() external returns(uint) {
        address a = address(1); address b = address(2);
        _mint(a, 10, 100, "");
        _safeTransferFrom(a,b,10,30,"");
        _burn(a,10,20);
        if (balanceOf(a,10)!=50) return 102;
        return balanceOf(b,10);
    }
}
