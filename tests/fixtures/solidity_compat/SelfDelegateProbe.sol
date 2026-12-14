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

    /// Static-element array parameter. Folds every word into one accumulator
    /// so a decoded `uint256[]` can be asserted directly.
    function sumAll(uint256[] calldata xs) external returns (uint256 total) {
        for (uint256 i = 0; i < xs.length; i++) {
            total = total * 10 + xs[i];
        }
        order = order * 10 + 4;
        return total;
    }

    /// Dynamic-element array parameter. Sums the element lengths so a decoded
    /// `bytes[]` can be asserted directly.
    function totalSize(bytes[] calldata parts) external returns (uint256 total) {
        for (uint256 i = 0; i < parts.length; i++) {
            total += parts[i].length;
        }
        order = order * 10 + 5;
        return total;
    }

    /// `string[]` shares the `bytes[]` encoding but decodes to a Neo string.
    function textLen(string[] calldata parts) external returns (uint256 total) {
        for (uint256 i = 0; i < parts.length; i++) {
            total += bytes(parts[i]).length;
        }
        order = order * 10 + 6;
        return total;
    }

    /// Mixed static and array parameters, so head offsets can be checked for
    /// staying aligned when an array tail follows scalar words.
    function weighted(uint256 scale, address who, uint256[] calldata xs)
        external
        returns (uint256 total)
    {
        for (uint256 i = 0; i < xs.length; i++) {
            total += xs[i] * scale;
        }
        last = who;
        order = order * 10 + 7;
        return total;
    }

    /// Order-sensitive check for a decoded `bytes[]`: the first and last
    /// element lengths differ, so a reversed pack would be observable.
    function edges(bytes[] calldata parts) external returns (uint256) {
        require(parts.length > 0, "empty");
        order = order * 10 + 8;
        return parts[0].length * 1000 + parts[parts.length - 1].length;
    }

    /// The delegation target is an opaque parameter, exactly like
    /// `Address.functionDelegateCall(address target, bytes memory data)`.
    function batchTo(address target, bytes calldata data)
        external
        returns (bool ok, bytes memory ret)
    {
        (ok, ret) = target.delegatecall(data);
    }

    /// End to end: Solidity itself builds the frame with `abi.encodeCall` and
    /// self-delegates it, so the encoder and the frame decoder must agree with
    /// each other AND with what solc emits. The hand-built frames elsewhere in
    /// the probe only exercise the decoder.
    function encodeAndDelegate(bytes[] calldata parts) external returns (uint256 total) {
        (bool ok, bytes memory ret) =
            address(this).delegatecall(abi.encodeCall(this.totalSize, (parts)));
        require(ok, "delegate failed");
        total = abi.decode(ret, (uint256));
    }

    /// Same, routed at `edges`, whose result is order-sensitive.
    function encodeAndDelegateEdges(bytes[] calldata parts) external returns (uint256) {
        (bool ok, bytes memory ret) =
            address(this).delegatecall(abi.encodeCall(this.edges, (parts)));
        require(ok, "delegate failed");
        return abi.decode(ret, (uint256));
    }
}
