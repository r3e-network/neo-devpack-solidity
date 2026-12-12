# OpenZeppelin source compatibility on Neo N3

The scan uses matching versions of the unmodified npm packages
`@openzeppelin/contracts` and `@openzeppelin/contracts-upgradeable`. It compiles each
`.sol` entry with its imports at `-O2`. A pass requires a successful compiler
exit and at least one NEF. Every emitted file must pass NEF3 framing,
checksum, token and script size checks. Each corresponding JSON manifest
must have an ABI method list with offsets inside the script.

| OpenZeppelin | v0.32.1 | v0.33.0 | v0.34.0 | Skipped assembly in v0.33.0 | Skipped assembly in v0.34.0 | Unresolved overload traps in v0.34.0 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 5.4.0 | 240 / 291 | 291 / 291 | 291 / 291 | 101 | 9 | 0 |
| 5.6.1 | 244 / 312 | 312 / 312 | 312 / 312 | 141 | 20 | 0 |

Counts include libraries, interfaces, and abstract contracts. Each warning
column counts entry files with at least one matching diagnostic anywhere in
the compilation, including imported dependencies. The runtime trap count tracks the unresolved-overload diagnostic. A zero count does not rule out VM faults.
Check the actual execution paths of a port before relying on its behavior.

When comparing compiler versions with `--baseline`, add
`--fail-on-new-skipped-assembly` to catch a newly skipped function even
when the same entry already has another skipped block. The JSON fields
`resolvedSkippedAssemblyFunctions` and `newSkippedAssemblyFunctions`
compare only inputs that produced valid artifacts in both runs. Compile
gains and regressions are reported separately.

## Changes since v0.33.0

- Compile the history storage query in `Blockhash.sol` in both releases.
  See [block hashes on Neo N3](#block-hashes-on-neo-n3) for window limits.

- Compile the P-256 verification call in `_rip7212`. This removes a skipped
  assembly diagnostic from four entry files in 5.4.0 and eight in 5.6.1.
  See [P-256 digest verification](#p-256-digest-verification) for test cases
  and limits.

- A Yul assignment to a calldata struct pointer or adjacent assignments
  to an array's `.offset` and `.length` can bind a view into a Solidity byte
  buffer. The compiler tracks byte displacements relative to that buffer.
  Array elements and struct fields are read on demand. Copying the array
  into a memory declaration or passing it to `abi.encode` decodes the
  complete value. Raw absolute EVM offsets remain unsupported.
- Memory writes such as `items[i++].value += amount` preserve the selected
  struct reference and evaluate the index once.

- Internal helpers can take one storage argument at any parameter position.
  The compiler evaluates keys once when binding the argument. String and
  bytes references can alias a state variable or an indexed entry.
- A single assignment of a bytes32 key to the return pointer's slot can
  expose a one-field storage wrapper. These views share one dedicated Neo
  mapping keyed by the supplied word. Use compatible field types at each
  key. Passing a raw number does not select a declared Solidity variable.
  A wrapper borrowing an existing string or bytes slot uses that location.
- The compiler recognizes the array slot derivation used by
  `Arrays.unsafeAccess` and the one-word and two-word element strides in
  `Checkpoints`. Both use the existing Neo array layout. Callers still need
  to ensure indices are in range. Other EVM slot calculations need review.
- Assigning zero to both the offset and length of one calldata bytes or
  string variable in an isolated assembly block produces an empty value.
- User-defined value types retain their underlying fixed-byte order through
  local declarations, `wrap`, `unwrap` and conversion to an integer. The
  compiler recognizes the length and payload stores used by `ShortStrings`.
  A numeric Yul `mload` can read a typed bytes object's length or a word
  of its payload, padding partial reads on the right. Typed `mstore` writes
  update the visible bytes of a memory buffer. NeoVM does not retain any
  bytes written past the declared length in the EVM padding area.
- For `abi.encodeCall` and `abi.encodeWithSelector` with a qualified
  interface reference, low-level calls use that declaration's return type.
  A local method with the same name and arity can have a different return
  type. The compiler preserves this information for a saved payload too.
- Saved ABI payloads retain the selector, static words and dynamic tails.
  The compiler evaluates arguments once, including when the same payload
  is also used for a named Neo call. Supported encoders include
  `abi.encodeCall`, qualified `abi.encodeWithSelector` and a literal
  `abi.encodeWithSignature` that matches a known declaration.
- The Solidity and Yul helpers in `Address` and `LowLevelCall` can forward
  these payloads through an address and a bytes parameter. The compiler
  collects the referenced methods before generating selector comparisons,
  so a helper may appear before its callers. A static call uses Neo
  read-only flags. A writable call uses full flags. The Yul output area
  can hold zero, one or two words regardless of the full response length.
- Interface handles support `using SafeERC20 for IERC20`. The compiler
  recognizes the forwarded bytes used by 5.4.0 and the scratch memory
  layout used by 5.6.1. Both paths emit a zero-value call to the declared
  method using Neo's full call flags. A void response has zero return
  bytes. A Boolean false response has one zero word.
- The compiler recognizes the typed read-only call frames used by
  `SignatureChecker` for ERC-1271, `ERC165Checker` and `AuthorityUtils`.
  It emits `System.Contract.Call` with read-only flags and the resolved
  Neo method name. This requires a deployed Neo contract implementing the
  corresponding method. Dynamic addresses can require wildcard contract
  permissions in the manifest. Inspect the allowed methods before deployment.
- Yul can read words at a typed byte slice's `.offset`, copy the slice
  to memory with zero padding, and use overlapping `mcopy` within a
  buffer. The return bytes from a supported low-level call remain visible
  to `returndatasize` and `returndatacopy` across internal calls and blocks.
  The buffer starts empty at each manifest entry. The compiler omits
  this static field when no function reads the buffer.
  Copying a nonempty range past the result length throws.
- Both `Math.tryModExp` overloads and direct calls to `address(5).staticcall`
  are supported. The variable-width path uses the
  [EIP-198](https://eips.ethereum.org/EIPS/eip-198) input layout and the
  [EIP-7823](https://eips.ethereum.org/EIPS/eip-7823) limit of 1,024 bytes
  per operand. A raw call returns exactly as many bytes as declared for
  the modulus, including leading zeroes. Extra input is ignored and
  missing input is zero-filled. Oversized fields return `(false, "")`.
  OpenZeppelin checks for a zero modulus before calling the precompile.
- The compiler builds a shared memory buffer for Yul loops with explicit
  byte or string cursors. This includes the length words, aligned payloads
  and scratch space used by OpenZeppelin Base64. An allocation of the form
  `result := mload(0x40)` followed by `mstore(result, size)` can reserve the
  result when its length is a literal or a Solidity integer available at
  block entry. The buffer is local to the assembly block. It must fit the
  NeoVM item size limit, including input, output and padding. Passing raw
  pointers between blocks or relying on the relative addresses of two
  Solidity objects requires separate review.
- Yul `mstore8` changes just the addressed byte. Word loads into `bytesN`
  keep the leading bytes, and string literals in bitwise expressions use
  big-endian, right-padded words. Left shifts discard bits beyond bit 255.
  Small arithmetic operands use native NeoVM operations, with wrapping
  arithmetic for wide inputs.
- Reading a constant scratch-memory position into a `bytes32` value
  preserves the whole word, including leading zeroes. This lets the
  OpenZeppelin ERC4626 constructor save and restore its memory pointer
  while querying the asset metadata.
- A conditional return with an explicit tuple on each branch uses the
  declared ABI layout for the selected branch. The compiler checks
  both tuple lengths and only evaluates the selected expressions.
- The compiler uses NeoVM `MODPOW` for values that fit in positive signed
  integers. The wide bytes path multiplies and divides in 120-bit limbs.
  These private helpers are emitted once per script when referenced.
  NeoVM charges for the operations actually executed. A long exponent or
  large modulus can exceed the available GAS even within the size limit.
- The compiler reuses NeoVM local slots across disjoint lifetimes. It
  follows branches and loop back edges and preserves values needed by
  exception handlers. The seven most frequently accessed slots receive
  one-byte load and store instructions. The limit of 255 local slots per
  frame still applies.

## Earlier compatibility work

- The compiler follows library references from expanded contract bodies,
  state initializers and operator bindings. It keeps every overload of a
  referenced name and follows calls between helpers. An unused helper no
  longer forces its body into the host's NeoVM code.
- Library-only source units can use peer constants, types and helpers.
  A library called `Bytes` no longer turns the target in `using Bytes for bytes`
  into an address. Static and member calls use argument types to select
  same-arity overloads, including helpers that update a storage struct.
- An unambiguous internal reference such as `Comparators.lt` lowers to
  `PUSHA` for invocation with `CALLA`. Overloaded function values still need
  a wrapper with a unique name.
- Relative imports can reach the same source through a vendor directory
  and an installed package. The resolver coalesces copies with the same
  virtual path and identical contents after CRLF normalization.
- Storage helpers are specialized at the caller's storage path. Index
  expressions are evaluated once when binding the pointer. Field hashes
  and mapping keys are applied in source order, including paths such as
  `groups[k].members[id].values[i]`.
- A zero-argument internal accessor that assigns a literal or constant
  hexadecimal slot to its named struct return in a single assembly statement
  gets a private Neo storage root. The accessor may first bind a local
  bytes32 from a unique no-argument pure getter returning the literal or
  constant. The getter is resolved after inheritance and overrides.
  Repeated uses of the same namespace
  resolve to the same root. This covers the ERC-7201 pattern used in the
  upgradeable package. The on-chain key layout remains Neo-specific.
- Qualified calls keep the library's unique signature when peers declare
  the same name and arity. Library tuple returns stay as VM arrays. The
  compiler recognizes qualified value type conversions such as
  `Memory.Pointer.wrap(0)`.
- The Yul lowerer recognizes sequential single-element memory array
  allocations and word-indexed reads of typed arrays. These support
  ERC1155's single-token updates. Arbitrary EVM pointer arithmetic still
  requires individual review.
- Overlapping `mstore` writes preserve the order of string literals,
  hex strings and typed bytes32 inputs. This covers the 66-byte EIP-712
  and 60-byte EIP-191 messages in the node tests.
- The Yul lowerer reads constants, implements big-endian `byte` and
  recognizes byte cursors into allocated strings and dynamic bytes. It
  supports aligned word reads and writes through array cursors passed to
  internal helpers. The NeoVM array remains shared during in-place sorting.
- Dynamic arrays nested in storage structs can be copied to memory when
  returned from specialized helpers. A helper consisting of a length write
  `sstore(array.slot, len)` updates the corresponding Neo storage root.
  A word-array cast from `bytes32[]` to `uint256[]` converts a snapshot
  element by element. Mutating the result does not update the source.
- Yul addition, subtraction, multiplication and modular multiplication
  share private arithmetic routines in each NEF. For a positive signed
  modulus, unsigned operands are normalized for NeoVM `MODMUL`. The
  upper half of the uint256 modulus range uses full-width reduction.

## Reproduce the scan

Run from the repository root with Python 3 and npm. On Windows, append
`.exe` to the compiler path.

```sh
cargo build --locked --bin neo-solc
npm install --prefix target/compat --no-save --ignore-scripts @openzeppelin/contracts@5.4.0 @openzeppelin/contracts-upgradeable@5.4.0
python scripts/check_openzeppelin_compat.py target/debug/neo-solc target/compat/node_modules
npm install --prefix target/compat-new --no-save --ignore-scripts @openzeppelin/contracts@5.6.1 @openzeppelin/contracts-upgradeable@5.6.1
python scripts/check_openzeppelin_compat.py target/debug/neo-solc target/compat-new/node_modules
```

The script reports the first diagnostic for each failed entry and lists
paths flagged by skipped assembly or runtime trap diagnostics.
`skippedAssemblyFunctions` gives the affected function names per entry,
including imported dependencies. Overloads with the same name share a
listing. CI uses `--fail-on-runtime-trap` to reject newly unresolved
overloads. Add `--fail-on-skipped-assembly` to reject skipped blocks too.
Its default exit status is nonzero if any entry fails. Pass
`--baseline /path/to/previous/neo-solc` to compile the same inputs twice
and fail on regressions or any explicitly selected warning categories. Each probe uses a fresh directory.

## Compile one entry

The fixtures use ordinary Solidity imports. For example, compile the ERC20
fixture from the repository root with the 5.6.1 installation above.

```sh
target/debug/neo-solc tests/fixtures/solidity_compat/Coins.sol -I target/compat-new/node_modules --nef-source examples/Coins.sol -O2 -o target/coins/Coins
```

Use `Coins-Coins.nef` and `Coins-Coins.manifest.json` for the derived
contract. The explicit `--nef-source` label is embedded verbatim up to the
NEF length limit, so moving the checkout does not change the checksum.
Omitting the flag embeds the canonical input path.

## EVM reference checks

After installing both OpenZeppelin versions above, run the following with Node.js 24.

```sh
npm install --prefix target/evm --no-save --ignore-scripts solc@0.8.30 @ethereumjs/evm@10.1.3 @ethereumjs/util@10.1.3 @ethereumjs/common@10.1.3
node scripts/check_openzeppelin_evm.mjs target/evm target/compat/node_modules target/compat-new/node_modules
```

This compiles the cases listed in `tests/fixtures/solidity_compat/evm_cases.json`
with solc and runs each `run()` method in a fresh EthereumJS EVM. These cases
start with empty storage on the EVM and do not depend on constructor
state. For example, the ERC20 fixture does not read the token name or
symbol. The Neo Express tests deploy the contracts and read the same
expected return values. The EVM runner installs each contract's runtime
code at its address to support self-calls. It also runs separate clients
against the signature probe and the ERC20 token. Trace256 and the
calldata variant of ERC-1271 run only when their declarations are
present in the installed package. ForwardCalls requires LowLevelCall.sol.
DecodedText requires an OpenZeppelin release with `Base64.decode`. The
Neo Express suite also checks long payloads against the Rust base64
library and expects invalid characters to fault.

The separate VaultCheck tests run the ERC4626 constructor against two
deployed asset implementations. The EVM test executes the creation
bytecode first and queries the resulting runtime code. The Neo test
deploys the asset and embeds its script hash into the vault constructor.
The normal asset reports six decimals. The other asset reverts, which
makes the constructor select its fallback of eighteen.

## Block hashes on Neo N3

Solidity `blockhash(n)` and Yul `blockhash(n)` return a hash only for the
previous 256 heights. Both reject the current height, future heights and
older heights by returning 32 zero bytes. The compiler checks the range
before invoking [Ledger.getBlock](https://github.com/neo-project/neo/blob/master/src/Neo/SmartContract/Native/LedgerContract.cs).
It uses the bytes of the native block hash in NeoVM order. Reverse those
bytes to compare with the hexadecimal hash printed by Neo Express.

OpenZeppelin `Blockhash.blockHash(n)` uses a longer window. A literal
or constant [EIP-2935](https://eips.ethereum.org/EIPS/eip-2935) history
address in a Solidity static call or Yul `staticcall(gas(), ...)` reads the
previous 8,191 heights. Supply the block number as one big-endian word.
Invalid requests return a false success flag and empty data. A valid
request for a block outside the node's traceable history returns a zero
word. Neo supplies its own block hashes. Ethereum's chain history and
fork activation schedule do not carry over.

`HistoryProbe.sol` exercises the original OpenZeppelin library. The
Neo Express test mints 8,200 empty blocks, compares hash bytes with
`neoxp show block` and checks both ends of each window. The EthereumJS
reference executes the history contract code published in EIP-2935 with
deterministic block hashes. It checks the corresponding window decisions
on the EVM.

## Byte precompiles

Yul static calls with `gas()` support SHA-256 (2), RIPEMD-160 (3),
identity (4), modular exponentiation (5) and P256VERIFY (256).
Use literal targets or constants. The input and output can be scratch
offsets or positions in Solidity memory bytes, such as `add(data, 32)`.
The output must fit in the allocated buffer. The copy uses the smaller
of the output capacity and the full return length. `returndatasize()`
reports the full length. The adapter snapshots the input first, so
overlapping identity copies preserve the original bytes.

The RIPEMD-160 precompile now returns a 32-byte word with 12 leading
zeros in both Solidity and Yul. Code that needs the unpadded 20-byte
digest can use `ripemd160(data)` directly. `ByteCalls.sol` and
`byte_cases.json` cover empty inputs, multiword data and overlapping
copies against EthereumJS and Neo Express.

## P-256 digest verification

The compiler recognizes `address(0x100).staticcall(input)` and the Yul form
`staticcall(gas(), 0x100, ptr, size, out, capacity)` with a literal or constant target.
It emits private NeoVM routines only when the contract needs them.
The first word is already a digest. Passing that word to
[CryptoLib.VerifyWithECDsa](https://github.com/neo-project/neo/blob/master/src/Neo/SmartContract/Native/CryptoLib.cs)
would hash it again.

The [EIP-7951](https://eips.ethereum.org/EIPS/eip-7951) frame has five
big-endian 32-byte words in order `h, r, s, qx, qy`. Success returns a
32-byte one. Invalid signatures and wrong input lengths return empty bytes
with the call success flag set. The Yul call copies only the returned
prefix that fits the output window. The scratch buffer for these blocks
is 320 bytes, enough for five words at the initial free memory pointer
and a trailing output word. Offsets outside this buffer can fault.
NeoVM charges for executing the arithmetic instructions. Ethereum's
precompile gas schedule does not apply.

`P256Probe.sol` imports the npm library directly. The EthereumJS reference
uses the Osaka hard fork. Each entry in `p256_cases.json` contains a label,
the five input words, the expected raw result, the OpenZeppelin result
and the public key validity. The raw precompile accepts a valid high-s
signature. Both OpenZeppelin wrappers enforce low s. The cases include
the library's small-signature probe, a Node.js SHA-256 signature, a changed
digest, invalid keys and scalars, point doubling, cancellation to infinity,
an all-ones digest and an affine x-coordinate equal to r + n.

With `-O2 --nef-source P256Probe.sol`, the five-method probe produced a
22,901-byte NEF with OpenZeppelin 5.4.0 and a 24,762-byte NEF with 5.6.1.
On a fresh Neo Express chain the 12 calls to `verify` ranged from 0.0240549
to 6.4965495 GAS. Invalid inputs can be expensive when the library checks
for precompile availability by verifying a second signature. These are
fixture measurements. They are not a fee bound for other inputs or networks.

Run the following after installing Neo Express and the npm packages.
Set `NEO_SOL_OZ_INSTALL_DIR` to the other node_modules tree to repeat
the node test with 5.4.0.

```sh
cargo test --test p256_tests --test addmod_words --test block_history --test byte_precompiles
cargo build --release --bin neo-solc
NEO_SOLC="$PWD/target/release/neo-solc" NEO_SOL_OZ_INSTALL_DIR="$PWD/target/compat-new/node_modules" cargo test --features neoxp-diff --test neoxp_differential -- --ignored --nocapture p256_on_neoxp block_history_on_neoxp byte_precompiles_on_neoxp
```

## Modular exponentiation benchmark

With Python 3.9 or newer and Neo Express installed, build the optimized
compiler and run the reproducible probe in a temporary local chain.

```sh
cargo build --locked --release --bin neo-solc
python scripts/check_modexp_neoxp.py target/release/neo-solc target/compat-new/node_modules
```

On Windows, append `.exe` to the compiler path. The probe imports the
original OpenZeppelin Math library, uses exponent 65,537 and tests nine
widths from 32 through 1,024 bytes. Each call checks the length and
Keccak-256 digest against a Python `pow` result before reporting GAS.
These figures include the digest checks and depend on the input and
chain configuration. They are not cost estimates for arbitrary exponents.

## Local chain checks

With Neo-Express installed, set `NEO_SOL_OZ_INSTALL_DIR` to the absolute
path of `target/compat/node_modules`. Run the following command to deploy
the test contracts to temporary local chains.

```sh
cargo test --locked --features neoxp-diff --test neoxp_differential -- --ignored --nocapture --test-threads=1
```

The test imports the npm sources from the selected installation. The
fixtures in `tests/fixtures/solidity_compat` exercise the following
operations within individual invocations on temporary Neo Express chains.

| Case | Checks |
| --- | --- |
| WordView | Nonzero byte offsets, reversed assignment order, local Yul offsets, byte slices and independent memory copies |
| BatchView | Unmodified `ERC7579Utils.decodeBatch`, dynamic fields, empty and truncated batches, in-place memory edits and ABI round trips |
| AuthView | Unmodified `WebAuthn.tryDecodeAuth` on 5.6.1, valid and short input, dynamic field lengths and offsets. Signature verification is outside this test. |
| Math and ERC1155 metadata | Average, ceiling division, maximum, initial balance and constructor URI |
| ERC20 | Mint, transfer, burn, supply, balances and allowance spending |
| TokenClient | Independently deployed ERC20, two transfers, force approval, increased and decreased allowance and balance read-back |
| TokenProbe and VoidToken | Transfer, delegated transfer, false and reverted calls, reset before reapproval and a token with no return value |
| VaultCheck | ERC4626 construction, asset precision from another contract and the metadata failure fallback |
| ERC20TemporaryApproval | Independent spenders and spending temporary credit before ordinary credit |
| ERC721EnumerableUpgradeable | Ownership, transfer, burn, per-owner and global indexes |
| ERC1155 | Mint, transfer and burn to ordinary addresses |
| AccessControlEnumerableUpgradeable | Two roles, duplicate grants, revocation and enumeration |
| EnumerableSet and EnumerableMap | Duplicate keys, value replacement, indexing, tuple results and removal |
| Strings and Math | Decimal, signed and hexadecimal formatting, parse round trip, invalid digits, powers of two |
| Arrays | Ascending and descending sort, aliases, duplicates, empty arrays and independent buffers |
| Bounds | Storage array reads, writes, duplicate keys and lower and upper bounds |
| History | Trace208 and Trace224 updates, replacement at the same key and lookups between keys |
| WideHistory | Trace256 with keys above 2^240 when the installed package provides it |
| PersistentSlots | Keyed and borrowed storage, deletion, aliasing, key evaluation and empty calldata |
| Powers | Integer modular exponentiation, zero modulus, zero exponent and high-bit operands |
| BytePowers | Raw precompile calls, leading zeroes, empty inputs and a 257-bit modulus |
| MaxBytePowers | 1,024-byte base and modulus with exponent 65,537 and a full output digest check |
| AuthorityProbe | Two-word canCall result, oversized delay and reverted call |
| InterfaceProbe | ERC-165 detection, supported and unknown IDs, reverted call |
| SignatureProbe and SignatureCalldata | Matching, mismatched and reverted contract responses for memory and calldata signatures |
| SignatureClient | Independent deployment calling the signature probe, with a conflicting local return type |
| ForwardWords | Address calls with mixed fixed types, two dynamic tails, empty values, short literals and a bytes result |
| ForwardCalls | LowLevelCall success, failure, saved copies, tuple words, nonzero value rejection and void returns |
| ReturnWindow | Internal calls, identity precompile, a 321-byte response, attempted payments and clearing previous data |
| CallResults | Stored and inline ABI payloads, repeated calls, return data length and partial copies |
| CalldataWords | Full and partial words, zero extension, overlapping memory copies and hashing |
| BaseText | Standard and URL-safe Base64 alphabets, padding, empty input and multiword encoding |
| DecodedText | Mixed alphabets, padded and unpadded decoding, long binary input and invalid characters |
| CursorBytes | 513-byte allocation, independent output, adjacent byte stores and shifts at the word boundary |
| MemoryWords | Shared buffers, numeric and fixed-byte writes, partial words and string literals |
| ShortText | Short and empty strings, a 32-byte fallback, and preserving the saved value |
| Set snapshots | Copy, clear, reinsert and retain independent values under two mapping keys |
| Initializable | Initial version, onlyInitializing, initializer, reinitializer and version transitions |
| MessageHashUtils | EIP-191 and EIP-712 digests against independent Keccak-256 vectors |
| Storage | Separate namespace roots, nested mappings, typed transient fields and Yul slots |

The differential test also compiles the unmodified
[PoseidonT3 sample](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.33.0/third_party/famous-contracts/samples/zkp/PoseidonT3.sol).
It checks three independent reference outputs on a real Neo Express node
for inputs `[1,2]`, `[0,0]` and `[33,450]`. With `-O2 --nef-source PoseidonT3.sol`,
the NEF measures 51,391 bytes, down from 52,322 bytes in v0.33.0. This case reads the sole unnamed
`uint256[N] memory` input from aligned offsets starting at `0x80`.
Other memory layouts require separate validation.

With the same input path and `-O2`, the v0.33.0 three-method `UseMath` example in
[`tests/neoxp_differential.rs`](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.33.0/tests/neoxp_differential.rs) produced
a 5,541-byte NEF, down from 112,551 bytes at `f6459182`. The original
build reported three skipped assembly blocks in unused dependencies.
The smaller build emitted no such warnings. Savings depend on how much of
each imported library the contract uses.

## Runtime limits

Internal calls and synchronous callbacks share transient values. The
[callback bridge](../additional-material/yul.md#transient-state-during-callbacks)
uses temporary storage and costs extra GAS. Separate top-level calls in one
transaction start fresh. Typed variables and Yul keys use separate maps.
The compiler reports `W_TRANSIENT_INVOCATION` for typed transient state.

Raw Yul scratch memory is block-local. Its default limit is 256 bytes,
raised to 320 bytes for the generic P-256 and modular exponentiation adapters. The
recognized array and byte operations use separate NeoVM objects. Arbitrary
pointer casts and cross-block scratch data are outside the tested subset.
The sorting checks use uint256 elements.

These call adapters do not provide general EVM call emulation. The
selector, payload layout and result type must be identifiable. The
30,000-gas ERC-165 stipend has no separate enforcement on Neo. Execution
uses the Neo invocation budget. The SignatureChecker fixtures cover contract
responses. They do not exercise EOA recovery. Raw calldata addresses unrelated to
a typed byte slice and unrestricted delegate calls remain unsupported.

Address-based forwarding recognizes `address`, `bool`, unsigned integer
widths, `int256`, fixed bytes, `bytes` and `string` arguments. Dynamic
tails must be consecutive, word-aligned and zero-padded. Selectors are
matched against supported payloads constructed in the compiling contract.
Unknown selectors and malformed frames return false when a dispatch table
exists. A completely opaque helper with no usable declaration still
produces a diagnostic. A Neo implementation must expose the corresponding
method by name and arity. Multiple return values require ABI-encoded bytes.
NeoVM integer and item-size limits still apply.

Nonzero value on a supported low-level `address.call` or forwarded Yul
call returns false without calling the target. Use an explicit token
transfer for payments. The empty, zero-value Solidity call keeps its
compatibility result and does not emulate an EVM fallback.

The typed token Yul adapters target deployed contracts with ERC20-style
methods. They require a declared Boolean result and one to three
`address` or `uint256` arguments. The forwarded bytes path rejects
unknown selectors, wrong lengths and nonzero address padding. A
two-argument ERC20 transfer cannot directly invoke a four-argument
NEP-17 transfer. The compiler does not supply NEP-17 witness checks or
payment callbacks for these calls.

The tests do not cover ERC1155 receiver callbacks, upgrade transactions,
or every imported method. ERC1155 has no direct Neo token standard equivalent.
Review compiler warnings and dynamic call permissions for each concrete contract.

Native payments also need review. Solidity literals keep their exact
multipliers, including `1e-3 ether == 10^15`. The compiler emits
`W_ETHER_UNITS` because one GAS has 10^8 fractions. Use
`--Werror=W_ETHER_UNITS` to reject these literals in a migration build.
