// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract WordView {
    function words(bytes calldata data) internal pure returns (uint256[] calldata result) {
        assembly {
            let cursor := 3
            let size := 2
            result.offset := add(data.offset, cursor)
            result.length := size
        }
    }

    function read(bytes calldata data) external pure returns (uint256) {
        uint256[] calldata values = words(data);
        return values[1] + values[0] * values.length;
    }

    function take(bytes calldata data) internal pure returns (bytes calldata result) {
        assembly {
            let prefix := 2
            result.length := 3
            result.offset := add(prefix, data.offset)
        }
    }

    function slice(bytes calldata data) external pure returns (uint256) {
        bytes calldata part = take(data);
        return uint8(part[0]) + uint8(part[2]) + part.length;
    }

    function copy(bytes calldata data) external pure returns (uint256) {
        uint256[] memory values = words(data);
        values[0] = 3;
        return values[0] + values[1] + words(data)[0];
    }

    function normal(bytes calldata) external pure returns (uint256) {
        uint256[] memory items = new uint256[](1);
        items[0] = 35;
        return items[0] + items.length;
    }
}
