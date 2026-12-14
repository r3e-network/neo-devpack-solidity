---
title: "Solidity Feature Support: F. Storage and Memory"
description: "F. Storage and Memory from Solidity Feature Support."
---

# F. Storage and Memory

[Back to Solidity Feature Support](/solidity/feature-support)

| Feature                          | Status | Notes                                                                  |
| -------------------------------- | :----: | ---------------------------------------------------------------------- |
| State variables                  |   ✅   | Mapped to Neo Storage with prefix-based keys.                          |
| `constant`                       |   ✅   | Compile-time constants inlined.                                        |
| `immutable`                      |   ✅   | Tracked via `is_immutable` flag. Modification blocked at compile time. |
| `memory` keyword                 |   ✅   | Parsed. NeoVM is stack-based so memory is implicit.                    |
| `storage` keyword                |   ✅   | Storage references for mappings and state variables.                   |
| `calldata` keyword               |   ✅   | Parsed. Treated as `memory` — NeoVM has no calldata region.            |
| Nested mappings                  |   ✅   | `mapping(K1 => mapping(K2 => V))` with composite storage keys.         |
| Struct in storage                |   ✅   | Serialized/deserialized via `StdLib.serialize`/`StdLib.deserialize`.   |
| Array `.push()` / `.pop()`       |   ✅   | Storage array operations supported.                                    |
| Array `.length`                  |   ✅   | Both memory and storage arrays. Fixed-size storage arrays `T[N]` report the declared bound `N`. |
| `new bytes(n)` / `new string(n)` |   ✅   | Buffer allocation via `NEWBUFFER`.                                     |
| `new T[](n)`                     |   ✅   | Dynamic array allocation via `NEWARRAY`.                               |
| `new Contract(...)`              |   ⚠️   | Deploys a linked child NEF with positional constructor arguments and separate storage. Requires zero value and a generated _deploy method. |
| `new X{salt: s}()`               |   ⚠️   | Salt, child NEF, factory and constructor arguments distinguish deployments. Returns a Neo hash. Duplicate creation reverts. |
| `Neo.predictChildAddress(...)`    |   ✅   | Predicts the hash a salted creation or linked Yul `create2` returns, before anything is deployed. |
| Yul `create2` with appended arguments |   ✅   | `abi.encodePacked(type(X).creationCode, abi.encode(args))` decodes one static ABI word per constructor argument. |

## Contract creation via `new`

The compiler links a concrete child in the same compilation unit, including resolved imports. Both forms below call `ContractManagement.deploy` and return the new Neo contract hash.

```solidity
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.26;
contract Counter {
    address public owner;
    uint256 public value;
    constructor(uint256 initial) {
        owner = msg.sender;
        value = initial;
    }
}
contract Factory {
    function create(uint256 initial) external returns (Counter) {
        return new Counter(initial);
    }
    function createSalted(bytes32 salt, uint256 initial) external returns (Counter) {
        return new Counter{salt: salt}(initial);
    }
}
```

Each child owns its storage, events, methods and static fields. Constructor arguments are evaluated once. During initialization, `msg.sender` is the factory. An ordinary creation advances a persistent factory nonce. For salted creation, the factory records a digest incorporating its own hash, the linked image, the serialized arguments and the salt. Reusing the identity reverts, while a different constructor payload can reuse the salt. A failed transaction rolls back the deployment and its storage changes.

Use the returned hash. Neo derives the address from the transaction sender, NEF checksum and manifest name, so Ethereum address prediction does not apply. The factory NEF includes the child image and manifest. Check both deployment size and GAS, including any further creations in the constructor. Nonzero value, unsupported call options, an explicit child `_deploy` and circular code dependencies are rejected. Neo can abort a transaction when a native deployment faults.

The [Yul creation path](../../additional-material/yul.md#linked-child-contracts) additionally checks the runtime image against the linked NEF and requires zero value. Constructor arguments may be appended to the image as ABI words — `abi.encodePacked(type(X).creationCode, abi.encode(args))` — in which case the linked deployer verifies the buffer length and the image prefix, and returns the zero address without deploying when either check fails. Dynamic constructor arguments are rejected at compile time.

## Storage key derivation

State variables are stored in Neo Storage using deterministic key derivation. For simple state variables, the key is derived from the variable name. For mappings, the key is computed as:

```
SHA256(key_bytes || slot_hash)
```

Where `slot_hash` is `SHA256(variable_name)`. Nested mappings iterate this process for each key level. See [Types](/language-description/types) for the full storage lowering specification.

---
