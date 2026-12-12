---
title: "Manifest Standards Auto-Detection"
description: "Standards Auto-Detection from Manifest Specification."
---

# Manifest Standards Auto-Detection

[Back to Manifest Specification](/internals/contract-metadata)

The compiler analyzes your contract's public method signatures and events to automatically populate the `supportedstandards` array. Detection is case-insensitive.

## NEP-17 Detection (Fungible Token)

| Requirement      | Detail                                                              |
| ---------------- | ------------------------------------------------------------------- |
| Required methods | `symbol`, `decimals`, `totalSupply`, `balanceOf`, `transfer`        |
| Exclusion        | `ownerOf` must NOT be present (indicates NFT)                       |
| Transfer event   | `Transfer` event with 3 parameters                                  |
| Hint             | `transfer` should have 4 parameters: `from`, `to`, `amount`, `data` |
| Near-miss        | Warning emitted if 3+ of 5 required methods are present             |

## NEP-11 Detection (Non-Fungible Token)

| Requirement        | Detail                                                       |
| ------------------ | ------------------------------------------------------------ |
| Core methods       | `balanceOf` AND `ownerOf`                                    |
| Transfer mechanism | At least one of: `transfer`, `transferFrom`, `tokensOf`      |
| Transfer event     | `Transfer` event with 4 parameters                           |
| Hint               | `transfer` should have 3 parameters: `to`, `tokenId`, `data` |
| Near-miss          | Warning if `ownerOf` present but no transfer mechanism       |

## NEP-24 Detection (Token Discovery / Royalty)

| Requirement | Detail                                     |
| ----------- | ------------------------------------------ |
| Trigger     | `tokenUri` OR `royaltyInfo` method present |

## NEP-26 and NEP-27 receiver detection

The compiler checks the case-sensitive callback name, parameter types, mutability and return type. A compatible receiver is public or external, can change state, takes an address and integer amount, and returns no value.

- NEP-26 uses `onNEP11Payment` with a dynamic byte or string token ID followed by the data argument.
- NEP-27 uses `onNEP17Payment` with the data argument directly after the amount.

The final dynamic `bytes` parameter becomes `Any` in the Neo manifest. An automatically generated callback for `receive()` already uses `Any`. See [token callbacks](../../mapping/calls-and-assets.md#token-callbacks) for the NFT deployment check.

::: tip
The compiler emits diagnostics when your contract almost matches a standard. Check compiler output for `[warning][NEP-17]` or `[info][NEP-26]` messages to catch missing methods before deployment.
:::
