// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

contract LedgerChild {
    address public owner;
    address public account;
    bytes4 public code;
    string public label;
    uint256 public balance;

    constructor(address who, uint256 amount, bytes4 tag, string memory text) {
        owner = msg.sender;
        account = who;
        balance = amount;
        code = tag;
        label = text;
    }

    function notifyOwner() external {
        IHost(owner).seen(balance);
    }

    function credit(uint256 amount) external {
        require(msg.sender == owner, "owner");
        balance += amount;
    }
}

interface IHost {
    function seen(uint256 current) external;
}

contract NativeFactory {
    LedgerChild public first;
    LedgerChild public second;
    uint256 public balance = 123;
    uint256 public calls;

    function amount() private returns (uint256) {
        calls++;
        return 37;
    }

    function create(uint256 mode) external returns (uint256) {
        LedgerChild child;
        address who = address(0x1234);
        if (mode == 0) {
            child = new LedgerChild(who, amount(), 0xabcdef01, "hello");
        } else {
            child = new LedgerChild{salt: bytes32(uint256(42))}(who, mode, 0xabcdef01, "hello");
        }
        require(address(child) != address(0), "zero");
        require(child.owner() == address(this) && child.account() == who, "addresses");
        require(child.code() == 0xabcdef01, "code");
        require(keccak256(bytes(child.label())) == keccak256("hello"), "label");
        if (address(first) == address(0)) first = child;
        else {
            require(child != first && child != second, "repeat");
            second = child;
        }
        return child.balance();
    }

    function update() external returns (uint256) {
        first.credit(5);
        second.credit(9);
        require(balance == 123 && calls == 2, "parent");
        return first.balance() * 1000 + second.balance();
    }

    function seen(uint256 current) external {
        require(msg.sender == address(first), "caller");
        balance = current;
    }

    function callback() external returns (uint256) {
        first.notifyOwner();
        return balance;
    }

    function abort() external {
        first.credit(99);
        this.create(11);
        revert("undo");
    }

    function rollback() external returns (uint256) {
        try this.abort() {
            return 0;
        } catch {
            return first.balance() * 1000 + second.balance();
        }
    }

    function duplicate() external returns (uint256) {
        try this.create(7) returns (uint256) {
            return 0;
        } catch {
            return 1;
        }
    }
}
