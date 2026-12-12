// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {CalldataDecoder} from "@uniswap/v4-periphery/src/libraries/CalldataDecoder.sol";

contract RouterWords {
    using CalldataDecoder for bytes;
    function lengths(bytes calldata data) external pure returns (uint256) {
        (bytes calldata actions, bytes[] calldata params) = data.decodeActionsRouterParams();
        return actions.length * 100 + params.length;
    }

    function inspect(bytes calldata data) external pure returns (uint256) {
        (bytes calldata actions, bytes[] calldata params) = data.decodeActionsRouterParams();
        return uint256(uint8(actions[1])) * 10000 + uint256(uint8(params[0][0])) * 100 + params[1].length;
    }

    function nested(bytes calldata data) external pure returns (uint256) {
        (,bytes[] calldata params) = data.decodeActionsRouterParams();
        bytes calldata inner = params[1].toBytes(0);
        return inner.length * 1000 + uint8(inner[0]);
    }

    function scan(bytes calldata data) external pure returns (uint256 total) {
        assembly {
            let cursor := data.offset
            let end := add(cursor, data.length)
            for {} lt(cursor, end) {cursor := add(cursor, 32)} {
                total := add(total, byte(0, calldataload(cursor)))
            }
            total := add(mul(total, 100), sub(cursor, end))
        }
    }

    function copy(bytes calldata data) external pure returns (uint256) {
        bytes memory out = new bytes(3);
        assembly {
            let cursor := add(1, data.offset)
            let source := cursor
            calldatacopy(add(out, 32), source, 3)
        }
        return uint256(uint8(out[0])) * 10000 + uint256(uint8(out[1])) * 100 + uint8(out[2]);
    }

    function caught(bytes calldata data) external view returns (bytes memory) {
        try this.lengths(data) returns (uint256) {
            return hex"";
        } catch (bytes memory reason) {
            return reason;
        }
    }

    function caughtTail(bytes calldata data) external view returns (bytes memory) {
        try this.tail(data) returns (uint256) {
            return hex"";
        } catch (bytes memory reason) {
            return reason;
        }
    }

    function tail(bytes calldata data) external pure returns (uint256) {
        bytes calldata result = data.toBytes(0);
        return result.length == 0 ? 0 : result.length * 1000 + uint8(result[0]);
    }
}
