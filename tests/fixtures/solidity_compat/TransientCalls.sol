// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;

contract TransientCalls {
    uint256 transient counter;

    function inspect() external view returns (uint256) {
        uint256 raw;
        assembly { raw := tload(42) }
        return counter * 100 + raw;
    }

    function update(bool fail) external returns (string memory) {
        counter += 1;
        assembly { tstore(42, add(tload(42), 2)) }
        require(!fail, "rollback");
        return "done";
    }

    function roundtrip() external returns (uint256) {
        require(counter == 0 && this.inspect() == 0, "uncleared");
        counter = 3;
        assembly { tstore(42, 7) }
        require(this.inspect() == 307, "read");
        string memory result = this.update(false);
        require(bytes(result).length == 4, "string");
        require(this.inspect() == 409, "write");
        try this.update(true) returns (string memory) {
            revert("unexpected success");
        } catch {}
        uint256 raw;
        assembly { raw := tload(42) }
        return counter * 100 + raw;
    }
}
