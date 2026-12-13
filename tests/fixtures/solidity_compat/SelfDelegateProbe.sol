// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

/// Harness for the self-delegating `delegatecall` lowering.
///
/// Every mutating method appends a digit to `order`, so a committed batch can
/// be checked for both call ORDER and per-call storage writes. `last` records
/// `msg.sender` as seen INSIDE the delegated sub-call, which is the property a
/// cross-context `System.Contract.Call(self)` would break.
contract SelfDelegateProbe {
    uint256 public count;
    address public last;
    uint256 public order;

    function bump(uint256 n) external returns (uint256) {
        count = count * 10 + n;
        last = msg.sender;
        order = order * 10 + 1;
        return count;
    }

    function tag(uint256 n) external returns (uint256) {
        order = order * 10 + 2;
        return n;
    }

    function boom() external {
        order = order * 10 + 3;
        revert("boom");
    }

    /// OpenZeppelin `Multicall` shape: revert the whole batch on failure.
    function batch(bytes[] calldata data) external returns (bytes[] memory results) {
        results = new bytes[](data.length);
        for (uint256 i = 0; i < data.length; i++) {
            (bool ok, bytes memory ret) = address(this).delegatecall(data[i]);
            if (!ok) {
                revert("batch failed");
            }
            results[i] = ret;
        }
    }

    /// Same loop, but folds every sub-call's ABI-encoded return word into a
    /// single accumulator so returndata encoding can be asserted directly.
    function batchSum(bytes[] calldata data) external returns (uint256 total) {
        for (uint256 i = 0; i < data.length; i++) {
            (bool ok, bytes memory ret) = address(this).delegatecall(data[i]);
            if (!ok) {
                revert("batch failed");
            }
            total = total * 1000 + abi.decode(ret, (uint256));
        }
    }

    /// Reports a failing sub-call instead of reverting, which exposes the
    /// documented "no per-call rollback" deviation.
    function softBatch(bytes[] calldata data) external returns (uint256 okCount) {
        for (uint256 i = 0; i < data.length; i++) {
            (bool ok, ) = address(this).delegatecall(data[i]);
            if (ok) {
                okCount++;
            }
        }
    }

    /// Runs `batch` through an EXTERNAL self-call, so the whole batch executes
    /// in a child context that Neo rolls back as a unit when it faults. A
    /// committed transaction can therefore observe the failure without the
    /// transaction itself faulting.
    function tryBatch(bytes[] calldata data) external returns (bool ok) {
        try this.batch(data) {
            ok = true;
        } catch {
            ok = false;
        }
    }

    /// The delegation target is an opaque parameter, exactly like
    /// `Address.functionDelegateCall(address target, bytes memory data)`.
    function batchTo(address target, bytes calldata data)
        external
        returns (bool ok, bytes memory ret)
    {
        (ok, ret) = target.delegatecall(data);
    }
}
