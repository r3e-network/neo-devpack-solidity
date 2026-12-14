// SPDX-License-Identifier: MIT
pragma solidity ^0.8.20;

/// Target for the opaque Yul CALL probe. Its external methods supply the
/// declared selectors that `payload_call` resolves at run time.
contract PayloadTarget {
    uint256 public total;
    address public lastTo;

    function transfer(address to, uint256 amount) external returns (bool) {
        total += amount;
        lastTo = to;
        return true;
    }

    function balanceOf(address owner) external view returns (uint256) {
        return total;
    }

    /// Declared but never encoded with `abi.encodeCall` anywhere in this unit,
    /// so no payload may reach it through an opaque Yul CALL.
    function note(uint256 value) external {
        total += value * 1000;
    }
}

/// The three opaque Yul CALL shapes that `payload_call` accepts. Each one
/// returns the success flag and the size of the callee's returndata, so a
/// check can distinguish a dispatched call from one that failed closed.
///
/// Only the ABI frames constructed below are dispatchable. A raw payload with
/// no referenced frame must still fail closed, so each helper is paired with
/// a caller that encodes one.
contract YulPayloadCallProbe {
    /// The Chainlink `_callWithExactGas` shape: an explicit gas argument that
    /// Neo cannot honour, a parameter receiver and a parameter payload.
    function callWithExactGas(uint256 gasAmount, address target, bytes memory data)
        external
        returns (bool success, uint256 size)
    {
        assembly {
            success := call(gasAmount, target, 0, add(data, 0x20), mload(data), 0, 0)
            size := returndatasize()
        }
    }

    /// The OpenZeppelin `ERC2771Forwarder._execute` shape: the receiver, the
    /// value and the payload are Solidity locals rather than parameters.
    function execute(address to, uint256 value, bytes memory data)
        external
        returns (bool success, uint256 size)
    {
        address dest = to;
        uint256 amount = value;
        bytes memory payload = data;
        assembly {
            success := call(gas(), dest, amount, add(payload, 0x20), mload(payload), 0, 0)
            size := returndatasize()
        }
    }

    /// The read-only variant.
    function query(address target, bytes memory data)
        external
        view
        returns (bool ok, uint256 size)
    {
        assembly {
            ok := staticcall(gas(), target, add(data, 0x20), mload(data), 0, 0)
            size := returndatasize()
        }
    }

    // ---- The referenced frames that make the selectors above dispatchable ----

    function sendTransfer(address target, address to, uint256 amount)
        external
        returns (bool, uint256)
    {
        return callWithExactGas(50000, target, abi.encodeCall(PayloadTarget.transfer, (to, amount)));
    }

    function sendTransferLocal(address target, address to, uint256 amount)
        external
        returns (bool, uint256)
    {
        return execute(target, 0, abi.encodeCall(PayloadTarget.transfer, (to, amount)));
    }

    function readBalance(address target, address owner) external view returns (bool, uint256) {
        return query(target, abi.encodeCall(PayloadTarget.balanceOf, (owner)));
    }
}
