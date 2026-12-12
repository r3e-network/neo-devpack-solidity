// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {LowLevelCall} from "@openzeppelin/contracts/utils/LowLevelCall.sol";
import {Address} from "@openzeppelin/contracts/utils/Address.sol";

interface ICounter {
    function change(uint amount) external returns (uint);
    function pair(uint amount) external view returns (uint, uint);
    function clear() external;
    function reject() external;
}

contract ForwardCalls {
    uint private count;

    function change(uint amount) external returns (uint) {
        count += amount;
        return count;
    }

    function pair(uint amount) external view returns (uint, uint) {
        return (amount + count, amount * 2);
    }

    function clear() external {
        count = 0;
    }

    function reject() external pure {
        revert("no");
    }

    function run() external returns (uint) {
        address target = address(this);
        require(LowLevelCall.returnDataSize() == 0);
        bytes memory data = abi.encodeCall(ICounter.change, (uint256(9)));
        require(LowLevelCall.callNoReturn(target, data));
        require(LowLevelCall.returnDataSize() == 32);
        bytes memory saved = LowLevelCall.returnData();
        require(abi.decode(saved, (uint)) == 9);
        bytes memory query = abi.encodeCall(ICounter.pair, (uint256(7)));
        uint sum = verifyPair(target, query);
        require(!LowLevelCall.callNoReturn(target, abi.encodeCall(ICounter.reject, ())));
        require(!LowLevelCall.callNoReturn(target, 1, data));
        bytes memory result = Address.functionCall(target, data);
        require(abi.decode(result, (uint)) == 18);
        bytes memory readBack = Address.functionStaticCall(target, query);
        require(readBack.length == 64);
        require(abi.decode(saved, (uint)) == 9);
        uint previous = count;
        require(LowLevelCall.callNoReturn(target, abi.encodeCall(ICounter.clear, ())));
        require(LowLevelCall.returnDataSize() == 0 && count == 0);
        return previous * 100 + sum;
    }

    function verifyPair(address target, bytes memory query) private returns (uint) {
        (bool ok, bytes32 a, bytes32 b) = LowLevelCall.staticcallReturn64Bytes(target, query);
        require(ok && uint(a) == 16 && uint(b) == 14);
        require(LowLevelCall.returnDataSize() == 64);
        require(LowLevelCall.staticcallNoReturn(target, query));
        bytes memory both = LowLevelCall.returnData();
        (uint first, uint second) = abi.decode(both, (uint, uint));
        require(first == 16 && second == 14);
        (bool called, bytes32 x, bytes32 y) = LowLevelCall.callReturn64Bytes(target, query);
        require(called && a == x && y == b);
        return first + second;
    }
}
