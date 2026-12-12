// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC721EnumerableUpgradeable} from "@openzeppelin/contracts-upgradeable/token/ERC721/extensions/ERC721EnumerableUpgradeable.sol";
contract Cards is ERC721EnumerableUpgradeable {
    function run() external returns (uint) {
        address x = address(1);
        address y = address(2);
        _mint(x, 42);
        _mint(x, 77);
        _transfer(x, y, 77);
        if (totalSupply()!=2) return 101;
        if (tokenOfOwnerByIndex(y,0)!=77) return 102;
        if (ownerOf(77)!=y || balanceOf(x)!=1) return 103;
        _burn(42);
        if (totalSupply()!=1) return 104;
        return tokenByIndex(0);
    }
}
