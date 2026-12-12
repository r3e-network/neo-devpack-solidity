---
title: "Manifest Specification: NEF Format"
description: "NEF Format from Manifest Specification."
---

# NEF Format

[Back to Manifest Specification](/internals/contract-metadata)

## Overview

The Neo Executable Format (NEF) is the binary container for NeoVM bytecode. The compiler produces a `.nef` file alongside the manifest for every compiled contract.

| Field         | Size     | Description                                                     |
| ------------- | -------- | --------------------------------------------------------------- |
| Magic         | 4 bytes  | `NEF3` — identifies the file as a Neo N3 executable             |
| Compiler ID   | 64 bytes | UTF-8 string, zero-padded (e.g. `neo-devpack-solidity-0.19.0`)          |
| Source URL    | variable | Length-prefixed string, max 256 bytes. Set via `--nef-source`   |
| Reserved      | 1 byte   | Must be `0x00`                                                  |
| Method Tokens | variable | Varint count + up to 128 token entries for `CALLT` optimization |
| Reserved      | 2 bytes  | Must be `0x0000`                                                |
| Script        | variable | Length-prefixed NeoVM bytecode                     |
| Checksum      | 4 bytes  | First 4 bytes of `SHA256(SHA256(header + script))`              |

::: tip
The `--nef-source` flag embeds a URL or identifier into the NEF header. This is useful for linking deployed contracts back to their source repository. If the value exceeds 256 bytes it is truncated to the nearest valid UTF-8 boundary and a `NEF_SOURCE_TRUNCATED` warning is emitted.
:::

## Deployment size checks

[Neo N3 deserialization](https://github.com/neo-project/neo/blob/master/src/Neo/SmartContract/NefFile.cs) checks both the script and the complete serialized NEF against the [default VM item limit](https://github.com/neo-project/neo-vm/blob/master/src/Neo.VM/ExecutionEngineLimits.cs) of 131,070 bytes. Include the header, method tokens, length prefixes and checksum when sizing the image.

The [Neo N3 transaction reader](https://github.com/neo-project/neo/blob/v3.10.1/src/Neo/Network/P2P/Payloads/Transaction.cs#L188) limits the script field to 65,535 bytes. The entire transaction, including witnesses and framing, must fit in 102,400 bytes. The compiler emits `NEF_SIZE_LIMIT` for oversized images or when a direct call with the compact JSON manifest already exceeds the script limit before constructor data. Ordinary compilation keeps the artifact for inspection.

### Generate an unsigned script

Use one input file and select one contract. For example, if the constructor takes a uint and a string, run the following.

```sh
neo-solc Example.sol --contract Example -O2 --callt --format deploy \
  --deploy-args '[42,"hello"]' -o build/Example
```

The deployment data is a native Neo array in constructor order. Use nested arrays for arrays and positional structs. Strings use UTF-8. Booleans, nulls and integers are accepted. Use `{"integer":"18446744073709551616"}` for large decimal integers, `{"bytes":"0x0102"}` for raw bytes in the given order, and `{"hash160":"0x0102030405060708090a0b0c0d0e0f1011121314"}` for a displayed Neo hash in reverse byte order. Omit the option for zero arguments. The CLI checks arity and encoding. The caller must choose values compatible with the Solidity types.

The compiler writes the usual NEF and manifest plus a hex-encoded script, without a transaction, signer or witness. Small scripts call `ContractManagement.deploy` directly. For an oversized script the compiler tries to compress the NEF and compact JSON independently. NeoVM restores the bytes in memory before the same call, with no additional deployed contract. Generation fails if the result still exceeds the limit. Compression adds execution cost and cannot increase the NEF, manifest or serialized contract state limits.

Simulate the actual transaction and check fees, witnesses and constructor effects. To **submit** the script to an existing disposable Neo Express chain with a funded `node1` account, run the following.

```sh
neoxp execute -j -i local.neo-express -a node1 build/Example.deploy.hex
```
