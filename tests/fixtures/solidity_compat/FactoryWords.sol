// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

contract CreatedChild {
    address public owner;
    constructor() { owner = callerAddress(); }
    function callerAddress() public view returns (address) { return msg.sender; }
}

contract FailedChild {
    constructor() { revert("constructor failed"); }
}

contract FactoryWords {
    function numeric(uint256 salt) internal returns (address result) {
        bytes memory image = type(CreatedChild).creationCode;
        assembly { result := create2(0, add(image, 32), mload(image), salt) }
    }

    function binary(bytes32 salt) internal returns (address result) {
        bytes memory image = type(CreatedChild).creationCode;
        assembly { result := create2(0, add(image, 32), mload(image), salt) }
    }

    function changed() internal returns (address result) {
        bytes memory image = type(CreatedChild).creationCode;
        image[0] = 0x00;
        assembly { result := create2(0, add(image, 32), mload(image), 1) }
    }

    function failed() external returns (uint256) {
        bytes memory image = type(FailedChild).creationCode;
        address result;
        assembly { result := create2(0, add(image, 32), mload(image), 1) }
        require(result == address(0), "failed");
        return 1;
    }

    function encoded(uint256 x) internal pure returns (bool) {
        bytes32 expected = hex"ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        return bytes32(x) == expected && keccak256(abi.encode(x)) == keccak256(abi.encodePacked(expected))
            && keccak256(abi.encodePacked(x)) == keccak256(abi.encodePacked(expected));
    }

    // On the EVM a leading STOP is valid initcode for an empty runtime.
    // Neo must reject any change to the linked NEF before deployment.
    function modified() external returns (uint256) {
        require(changed() == address(0), "changed");
        return 4;
    }

    function check() external returns (uint256) {
        address a = numeric(1);
        require(a != address(0) && CreatedChild(a).owner() == address(this), "owner");
        require(binary(bytes32(uint256(1))) == address(0), "duplicate");
        return 1;
    }

    function repeat() external returns (uint256) {
        require(numeric(1) == address(0), "stored salt");
        return 3;
    }

    function high() external returns (uint256) {
        require(encoded(type(uint256).max), "word");
        address b = binary(bytes32(type(uint256).max));
        require(b != address(0), "other");
        require(numeric(type(uint256).max) == address(0), "max");
        require(CreatedChild(b).callerAddress() == address(this), "sender");
        return 2;
    }
}
