// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC165Checker} from "@openzeppelin/contracts/utils/introspection/ERC165Checker.sol";

contract InterfaceProbe {
    function supportsInterface(bytes4 id) external pure returns (bool) {
        if (id == 0xdeadbeef) revert("unsupported");
        return id == 0x01ffc9a7 || id == 0x80ac58cd;
    }

    function run() external view returns (uint) {
        address account = address(this);
        require(ERC165Checker.supportsERC165(account));
        require(ERC165Checker.supportsInterface(account, 0x80ac58cd));
        require(!ERC165Checker.supportsInterface(account, 0x76543210));
        require(!ERC165Checker.supportsERC165InterfaceUnchecked(account, 0xdeadbeef));
        return 165;
    }
}
