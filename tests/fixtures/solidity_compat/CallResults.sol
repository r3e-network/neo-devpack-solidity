// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

interface IWord {
    function value(uint256 input) external view returns (uint256);
}

contract CallResults {
    function value(uint256 input) external pure returns (uint256) {
        return input + 5;
    }

    function run() external view returns (uint) {
        bytes memory data = abi.encodeCall(IWord.value, (uint256(29)));
        (bool ok, bytes memory first) = address(this).staticcall(data);
        uint size;
        uint last;
        assembly {
            size := returndatasize()
            returndatacopy(0, 0, size)
            last := mload(0)
        }
        require(ok && size == 32 && last == 34);
        require(abi.decode(first, (uint)) == 34);
        {
            (bool next, bytes memory second) = address(this).staticcall(
                abi.encodeWithSelector(IWord.value.selector, uint256(81))
            );
            require(next && second.length == 32);
        }
        assembly {
            returndatacopy(0, 31, 1)
            last := byte(0, mload(0))
        }
        require(abi.decode(first, (uint)) == 34);
        bytes memory copied = new bytes(32);
        assembly { returndatacopy(add(copied,32), 0, 32) }
        require(abi.decode(copied,(uint)) == 86);
        return size * 100 + last;
    }
}
