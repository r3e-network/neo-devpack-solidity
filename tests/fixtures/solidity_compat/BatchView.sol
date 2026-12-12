// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {Execution} from "@openzeppelin/contracts/interfaces/draft-IERC7579.sol";
import {ERC7579Utils} from "@openzeppelin/contracts/account/utils/draft-ERC7579Utils.sol";

contract BatchView {
    function read(bytes calldata raw) external pure returns (uint256 result) {
        Execution[] calldata items = ERC7579Utils.decodeBatch(raw);
        result = items.length;
        for (uint256 i; i < items.length; ++i) {
            Execution calldata item = items[i];
            result += item.value + item.callData.length + uint8(item.callData[1]);
        }
        require(items[0].target == address(0x1234));
        require(items[1].target == address(0x5678));
    }

    function count(bytes calldata raw) external pure returns (uint256) {
        return ERC7579Utils.decodeBatch(raw).length;
    }

    function first(bytes calldata raw) external pure returns (uint256) {
        Execution[] calldata items = ERC7579Utils.decodeBatch(raw);
        return items[0].value;
    }

    function copy(bytes calldata raw) external pure returns (uint256) {
        Execution[] memory items = ERC7579Utils.decodeBatch(raw);
        items[0].value = 7;
        return items[0].value + items[1].value;
    }

    function reencode(bytes calldata raw) external pure returns (uint256) {
        Execution[] calldata items = ERC7579Utils.decodeBatch(raw);
        bytes memory encoded = abi.encode(items);
        return keccak256(encoded) == keccak256(raw) ? 1 : 0;
    }
}
