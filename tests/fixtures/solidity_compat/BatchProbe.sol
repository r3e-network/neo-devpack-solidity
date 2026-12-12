// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

interface IBatch {
    function multiSend(bytes memory transactions) external;
}

// The caller catches the entire batch so a committed test transaction
// can observe rollback of successful calls before the failing entry.
contract BatchProbe {
    uint256 public count;
    address public last;

    function attempt(IBatch batch, bytes memory data) external returns (uint256) {
        try batch.multiSend(data) {
            return 1;
        } catch {
            return 0;
        }
    }

    function transfer(address recipient, uint256 n) external returns (bool) {
        require(n != 7);
        last = recipient;
        count = count * 10 + n;
        // A false result is still a successful low-level call.
        return n != 3;
    }

    function approve(address recipient, uint256 n) external returns (bool) {
        require(recipient == last);
        count = count * 10 + n;
        return true;
    }

    function transferFrom(address from, address recipient, uint256 n) external returns (bool) {
        require(from == last);
        last = recipient;
        count = count * 10 + n;
        return true;
    }

    function record(uint256 n, bytes calldata data) external {
        require(data.length == 35 && data[0] == 0xff && data[34] == 0x42);
        count = count * 10 + n;
    }
}
