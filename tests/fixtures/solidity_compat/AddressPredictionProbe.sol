// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;

/// A child with constructor arguments, deployed through `new C{salt: s}(...)`.
contract PredictedChild {
    address public owner;
    uint256 public value;

    constructor(address owner_, uint256 value_) {
        owner = owner_;
        value = value_;
    }
}

/// A zero-argument child, deployed through the linked Yul CREATE2 pattern.
contract EmptyChild {
    uint256 public marker;

    constructor() {
        marker = 1;
    }
}

/// A child whose constructor takes one static ABI word per argument, deployed
/// through the linked Yul CREATE2 pattern with the ABI-encoded arguments
/// appended to the creation image — the EVM `new C{salt: s}(args)` idiom.
contract ArgChild {
    address public owner;
    uint256 public value;
    bool public active;
    bytes32 public tag;

    constructor(address owner_, uint256 value_, bool active_, bytes32 tag_) {
        owner = owner_;
        value = value_;
        active = active_;
        tag = tag_;
    }
}

/// `Neo.predictChildAddress` must return the address `ContractManagement.Deploy`
/// assigns. Both deployment paths salt the child manifest name with the same
/// identity, so the prediction is exact — Neo derives a contract hash from
/// `(transaction sender, NEF checksum, manifest name)` rather than from a
/// factory nonce, and the deploying contract's address enters only the salted
/// name, not the hash.
contract AddressPredictionProbe {
    /// The exact linked creation image both paths deploy. The verification
    /// script recomputes the expected address from these bytes independently.
    function creationImage() external view returns (bytes memory) {
        return type(EmptyChild).creationCode;
    }

    // ---- Yul CREATE2, zero-argument child ----

    function deployCreate2(bytes32 salt) external returns (address) {
        bytes memory image = type(EmptyChild).creationCode;
        address deployed;
        assembly {
            deployed := create2(0, add(image, 32), mload(image), salt)
        }
        return deployed;
    }

    /// Neo hashes the transaction sender, so `tx.origin` is the account that
    /// must sign the deploying transaction.
    function predictCreate2(bytes32 salt) external view returns (address) {
        return Neo.predictChildAddress(type(EmptyChild).creationCode, tx.origin, salt);
    }

    function predictCreate2For(bytes32 salt, address sender) external view returns (address) {
        return Neo.predictChildAddress(type(EmptyChild).creationCode, sender, salt);
    }

    // ---- `new C{salt: s}(args)`, constructor arguments ----

    function deployWithArgs(bytes32 salt, address owner, uint256 value) external returns (address) {
        return new PredictedChild{salt: salt}(owner, value);
    }

    function predictWithArgs(bytes32 salt, address owner, uint256 value)
        external
        view
        returns (address)
    {
        return Neo.predictChildAddress(
            type(PredictedChild).creationCode, tx.origin, salt, owner, value
        );
    }

    // ---- Yul CREATE2 with the constructor arguments appended to the image ----

    /// The linked image the appended-payload deployer verifies the buffer
    /// prefix against.
    function argChildImage() external view returns (bytes memory) {
        return type(ArgChild).creationCode;
    }

    function deployCreate2WithArgs(
        bytes32 salt,
        address owner,
        uint256 value,
        bool active,
        bytes32 tag
    ) external returns (address) {
        bytes memory init = abi.encodePacked(
            type(ArgChild).creationCode,
            abi.encode(owner, value, active, tag)
        );
        address deployed;
        assembly {
            deployed := create2(0, add(init, 32), mload(init), salt)
        }
        return deployed;
    }

    function predictCreate2WithArgs(
        bytes32 salt,
        address owner,
        uint256 value,
        bool active,
        bytes32 tag
    ) external view returns (address) {
        return Neo.predictChildAddress(
            type(ArgChild).creationCode, tx.origin, salt, owner, value, active, tag
        );
    }

    /// The same child through `new`, which builds the identity from the
    /// argument values directly. Both paths must land on one address.
    function deployNewArgChild(
        bytes32 salt,
        address owner,
        uint256 value,
        bool active,
        bytes32 tag
    ) external returns (address) {
        return new ArgChild{salt: salt}(owner, value, active, tag);
    }

    /// An argument tail one word short must deploy nothing.
    function deployCreate2Truncated(
        bytes32 salt,
        address owner,
        uint256 value,
        bool active
    ) external returns (address) {
        bytes memory init = abi.encodePacked(
            type(ArgChild).creationCode,
            abi.encode(owner, value, active)
        );
        address deployed;
        assembly {
            deployed := create2(0, add(init, 32), mload(init), salt)
        }
        return deployed;
    }

    /// A buffer whose image prefix is not the linked child must deploy nothing.
    function deployCreate2WrongImage(
        bytes32 salt,
        address owner,
        uint256 value,
        bool active,
        bytes32 tag
    ) external returns (address) {
        bytes memory init = abi.encodePacked(
            bytes1(0x00),
            type(ArgChild).creationCode,
            abi.encode(owner, value, active, tag)
        );
        address deployed;
        assembly {
            deployed := create2(0, add(init, 32), mload(init), salt)
        }
        return deployed;
    }
}
