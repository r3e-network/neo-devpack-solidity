// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

// The caller, callee and reader use separate Solidity stack frames.
contract ReturnWindow {
    uint private touched;

    function accept(uint n) external payable returns (uint) {
        touched += n;
        return touched;
    }

    function size() private pure returns (uint n) {
        assembly { n := returndatasize() }
    }

    function remember(bytes memory input) private view {
        (bool ok, bytes memory data) = address(4).staticcall(input);
        require(ok && data.length == input.length);
    }

    function run() external returns (uint) {
        require(size() == 0);
        bytes memory payload = new bytes(321);
        payload[320] = 0xab;
        remember(payload);
        require(size() == 321);
        bytes memory last = new bytes(1);
        assembly { returndatacopy(add(last, 32), 320, 1) }
        require(last[0] == 0xab);
        (bool paid, bytes memory response) = address(this).call{value: 1}(
            abi.encodeCall(this.accept, (uint256(7)))
        );
        require(!paid && response.length == 0 && touched == 0 && size() == 0);
        remember(hex"123456");
        require(size() == 3);
        (bool sent, ) = address(0x1234).call{value: 1}("");
        require(!sent && size() == 0);
        return payload.length + uint8(last[0]);
    }
}
