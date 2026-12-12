// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Address} from "@openzeppelin/contracts/utils/Address.sol";

interface IWords {
    function save(bytes4 tag, address account, uint64 value, bool enabled) external returns (uint);
    function read() external view returns (uint);
    function combine(bytes calldata prefix, uint n, string calldata suffix) external pure returns (bytes memory);
}

contract ForwardWords {
    uint private stored;

    function save(bytes4 tag, address account, uint64 value, bool enabled) external returns (uint) {
        require(tag == bytes4(0x81234567) && account == address(0x1234) && enabled);
        stored = value + 2;
        return stored;
    }

    function read() external view returns (uint) {
        return stored;
    }

    function combine(bytes calldata prefix, uint n, string calldata suffix) external pure returns (bytes memory) {
        require(n == 41);
        return bytes.concat(prefix, bytes(suffix));
    }

    function checkDynamic(address target) private view {
        bytes memory prefix = hex"8000ff";
        string memory suffix = "ABCDEFGHIJKLMNOPQRSTUVWXYZ123456789";
        bytes memory query = abi.encodeCall(IWords.combine, (prefix, uint256(41), suffix));
        bytes memory result = Address.functionStaticCall(target, query);
        bytes memory decoded = abi.decode(result, (bytes));
        require(keccak256(decoded) == keccak256(bytes.concat(prefix, bytes(suffix))));
        prefix = hex"";
        suffix = "";
        query = abi.encodeCall(IWords.combine, (prefix, uint256(41), suffix));
        result = Address.functionStaticCall(target, query);
        require(abi.decode(result, (bytes)).length == 0);
        result = Address.functionStaticCall(target, abi.encodeCall(IWords.combine, (hex"80ff", uint256(41), "abc")));
        require(keccak256(abi.decode(result, (bytes))) == keccak256(hex"80ff616263"));
    }

    function run() external returns (uint) {
        address target = address(this);
        checkDynamic(target);
        bytes memory payload = abi.encodeCall(IWords.save, (bytes4(0x81234567), address(0x1234), uint64(37), true));
        bytes memory before = Address.functionCall(target, payload);
        bytes memory afterCall = Address.functionStaticCall(target, abi.encodeWithSignature("read()"));
        require(abi.decode(before, (uint)) == 39);
        return abi.decode(afterCall, (uint));
    }
}
