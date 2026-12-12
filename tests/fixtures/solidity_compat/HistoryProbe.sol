// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

import {Blockhash} from "@openzeppelin/contracts/utils/Blockhash.sol";

contract HistoryProbe {
    function extended(uint256 n) external view returns (bytes32) {
        return Blockhash.blockHash(n);
    }

    address internal constant HISTORY = 0x0000F90827F1C53a10cb7A02335B175320002935;

    function height() external view returns (uint256) {
        return block.number;
    }

    function recent(uint256 n) external view returns (bytes32) {
        return blockhash(n);
    }

    function yulHash(uint256 n) external view returns (bytes32 result) {
        assembly { result := blockhash(n) }
    }

    function stored(uint256 n) external view returns (bytes32 result) {
        assembly ("memory-safe") {
            let value := blockhash(n)
            mstore(0, value)
            result := mload(0)
        }
    }

    function buffered(bytes memory request, bytes memory output, uint256 capacity) external view returns (bytes memory) {
        assembly ("memory-safe") {
            pop(staticcall(gas(), HISTORY, add(request, 32), mload(request), add(output, 32), capacity))
        }
        return output;
    }

    function query(uint256 n) external view returns (bytes32) {
        (bool ok, bytes memory data) = HISTORY.staticcall(abi.encode(n));
        if (!ok) return bytes32(0);
        return abi.decode(data, (bytes32));
    }

    function raw(uint256 n, uint256 length) external view returns (uint256 status) {
        assembly ("memory-safe") {
            mstore(0, n)
            mstore(32, 77)
            let ok := staticcall(gas(), HISTORY, 0, length, 32, 32)
            status := add(mul(returndatasize(), 100), ok)
            if iszero(ok) { status := mload(32) }
        }
    }

    function frame(bytes memory input) external view returns (uint256) {
        (bool ok, bytes memory data) = address(0x0000F90827F1C53a10cb7A02335B175320002935).staticcall(input);
        if (!ok) return data.length;
        return 100 + data.length;
    }
}
