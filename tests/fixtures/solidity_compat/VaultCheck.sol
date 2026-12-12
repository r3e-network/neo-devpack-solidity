// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC4626} from "@openzeppelin/contracts/token/ERC20/extensions/ERC4626.sol";
import {ERC20} from "@openzeppelin/contracts/token/ERC20/ERC20.sol";
import {IERC20} from "@openzeppelin/contracts/token/ERC20/IERC20.sol";
contract VaultCheck is ERC4626 {
    constructor() ERC20("Vault", "VLT") ERC4626(IERC20(address(0x1111111111111111111111111111111111111111))) {}
    function run() external view returns (uint) { return decimals(); }
}
