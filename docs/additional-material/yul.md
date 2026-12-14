# Inline Yul on Neo N3

`neo-solc` parses inline `assembly { ... }` in Solidity and lowers the supported operations to NeoIR. The compiler uses NeoIR for optimization and NeoVM code generation. The CLI accepts Solidity source files. Standalone Yul files and the Ethereum Yul optimizer are outside this pipeline.

## Linked child contracts

For a concrete child in the same compilation unit, `type(Child).creationCode` produces the compiled NEF3 image with its method tokens and checksum. `type(Child).runtimeCode` produces the NeoVM script. Both evaluate to writable memory bytes. Circular references are rejected.

```solidity
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
contract Child {
    address public creator;
    constructor() { creator = msg.sender; }
}
contract Factory {
    function deploy(bytes32 salt) external returns (address child) {
        bytes memory image = type(Child).creationCode;
        assembly { child := create2(0, add(image, 32), mload(image), salt) }
    }
}
```

The linker recognizes a local directly initialized with the complete creation image. The value must be literal zero. The child must use the generated `_deploy` entry. Arbitrary EVM initcode and partial buffers are outside this path. Solidity [contract creation via `new`](../solidity/feature-support/f-storage-and-memory.md#contract-creation-via-new) also supports positional constructor arguments.

A child whose constructor takes arguments is deployed by appending the ABI-encoded arguments to the image, exactly as EVM init code does:

```solidity
contract Child {
    address public owner;
    uint256 public value;
    constructor(address owner_, uint256 value_) { owner = owner_; value = value_; }
}
contract Factory {
    function deploy(bytes32 salt, address owner, uint256 value) external returns (address child) {
        bytes memory init = abi.encodePacked(
            type(Child).creationCode,
            abi.encode(owner, value)
        );
        assembly { child := create2(0, add(init, 32), mload(init), salt) }
    }
}
```

The generated helper verifies that the buffer is exactly the linked image followed by one 32-byte word per constructor argument, decodes those words into the child's constructor arguments and deploys the linked image. Each argument must be a static ABI word (`uintN`, `intN`, `bool`, `address`, `bytesN`); a dynamic argument fails compilation. A buffer of any other length, or one whose prefix is not the linked image, returns the zero address without deploying. The identity is the one `new Child{salt: s}(args)` builds from the same arguments, so [`Neo.predictChildAddress`](../solidity/feature-support/h-evm-specific-features.md) predicts this deployment too.

The generated helper checks the image hash, records the factory, image and salt identity in storage and calls Neo ContractManagement. The embedded child receives the factory hash for constructor calls to `msg.sender`. A modified image or a repeated salt for the same factory and image returns the zero address. A reverting constructor can fault the entire Neo invocation. The compiler emits `W_NEO_CREATE2` to flag this difference.

The child's manifest name includes a digest of the deployment identity. Neo also uses the transaction sender and the NEF checksum to derive its contract hash. Use the returned hash or the factory registry. Ethereum CREATE2 address prediction and init-code hashes do not apply. Embedding the NEF and manifest increases the factory's size. Check the generated deployment script against the platform limit.

## Local functions

The following contract returns 72. It calls a function before its definition and assigns both results in a single operation.

```solidity
// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

contract Pair {
    function run() external pure returns (uint256 n) {
        assembly {
            let a, b := flip(2, 7)
            function flip(x, y) -> first, second {
                first := y
                second := x
            }
            n := add(mul(10, a), b)
        }
    }
}
```

The compiler emits each reachable local function as a private NeoVM routine. Its name stays out of the manifest ABI. Calls can be recursive or mutually recursive and remain subject to NeoVM execution limits.

- Arguments evaluate from right to left. A tuple assignment evaluates the call once.
- Each invocation has separate parameters, locals and zero-initialized result variables. A function can call visible functions and use supported constants. Pass caller variables as arguments.
- `leave` returns the current result variables to the caller. A Yul `return(offset, size)` exits the enclosing Solidity routine, even when used inside a nested call. `revert` faults the invocation.
- The caller and its helpers share the same assembly memory buffer. The ordinary 256-byte scratch buffer starts with the free memory pointer at `0x80`. Recognized byte-array and cursor patterns have separate lowering paths. General EVM memory growth and sharing scratch addresses across independent assembly blocks are unsupported.

## Calldata cursors and slices

A cursor such as `let p := add(data.offset, 32)` tracks a byte position in the original calldata argument. You can copy the cursor to another Yul local, advance it in a loop, pass it to `calldataload` or use it as the source of `calldatacopy`. Reads past the input are padded with zeros. Subtraction and comparisons between cursors require the same input. Neo receives separate arguments, so absolute Ethereum offsets and distances between different arguments are unavailable. The compiler warns when it cannot lower such a block.

Assigning a calldata slice's `.offset` and `.length` together in either order lets the decoder use the resulting bounds in the same block. The compiler delays extracting the bytes until after the block's own validation. For example, Uniswap V4's `decodeActionsRouterParams` and `toBytes` can still raise their own `SliceOutOfBounds()` error before an invalid range reaches a NeoVM substring operation. The [router fixture](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.34.0/tests/fixtures/solidity_compat/RouterWords.sol) exercises both routines and nested `bytes[]` reads.

## Signed words

`sdiv` truncates toward zero and `smod` takes the sign of the dividend. Both return zero for a zero divisor. Dividing the most negative signed word by minus one returns the same word. These rules apply to inline Yul. High-level Solidity arithmetic keeps its own checks. `signextend(b, x)` extends the low `8 * (b + 1)` bits when the unsigned index is below 31. Larger indices preserve the input word.

## Contract code and deployment

`address()` returns the executing script hash. On Neo N3, `extcodesize(account)` and `account.code.length` measure the serialized NEF exposed by ContractManagement. An absent contract returns zero. During first deployment, queries to the executing contract itself return an empty image, including through local aliases and internal calls. Updates do not enter the constructor path. This enables constructor detection in initializers. A size from Neo cannot be used as an offset into EVM bytecode.

## Checked interface calls

The compiler recognizes a free-memory pointer loaded from `0x40`, followed by a declared interface selector and up to three contiguous address or uint256 ABI words. For the zero-value CALL pattern used by GPv2SafeERC20, the output buffer is empty and the failure branch copies and reverts with the full return data. The next internal helper can inspect the actual result, including a false word or an empty response. The declared interface must match the receiver. Arbitrary payloads, memory layouts and partial error forwarding are outside this pattern.

## Trimming dynamic memory arrays

Solidity libraries sometimes allocate space for every candidate, write the retained items to the front, then shrink the result in assembly. For a typed dynamic memory array, `mload(items)` reads its current element count and `mstore(items, used)` removes trailing elements in place. References to the same array see the new length.

```solidity
function prefix(uint256[] memory items, uint256 used) internal pure returns (uint256[] memory) {
    require(used <= items.length);
    assembly { mstore(items, used) }
    return items;
}
```

The new length must be between zero and the current length. Expansion faults, including an attempt to restore discarded elements. Removing elements costs work proportional to the number removed. This behavior applies to dynamic memory arrays, excluding fixed arrays, bytes, storage pointers and calldata views.

## Fixed memory arrays and modular exponentiation

A named return such as `returns (uint256[2] memory point)` starts with two zeroes, so assembly helpers and Solidity assignments can write either coordinate. Nested fixed arrays of static primitive elements allocate a separate array for each row.

The compiler recognizes a single assignment from `staticcall(not(0), 5, input, 192, output, 32)` or the equivalent form with `gas()` when the local memory arrays have types `uint256[6]` and `uint256[1]`. The first three input words declare the byte lengths of the base, exponent and modulus. When all three lengths equal 32, the compiler reads the last three words directly. Other headers use the EIP-198 byte implementation. A short response replaces only its prefix in `output[0]`. The return buffer retains the full response for `returndatasize()` and `returndatacopy`.

NeoVM integers are signed. When a word has its top bit set, modular exponentiation uses unsigned square-and-multiply. For a modulus at least 2^255, the compiler computes the full product in 85-bit limbs and reduces it in four steps. See the [Chainlink field tests](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.34.0/third_party/famous-contracts/README.md) for examples and limits.

## Token transfers and return data

The [Safe fixture](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.34.0/tests/fixtures/solidity_compat/SafeWords.sol) uses a literal four-byte selector in `abi.encodeWithSelector`. The [Uniswap V4 fixture](https://github.com/r3e-network/neo-devpack-solidity/blob/v0.34.0/tests/fixtures/solidity_compat/CurrencyWords.sol) builds a selector and contiguous words at the free memory pointer. The compiler resolves compatible declarations and recognizes the ERC-20 selector `0xa9059cbb` for `transfer(address,uint256)`. This invokes the two-argument method on the target. A native NEP-17 token expects four arguments and needs a separate adapter.

For the recognized scratch layout, the compiler performs the right-hand CALL once before testing the new return data on the left of `and`. A scalar Yul return of exactly 32 bytes can be decoded as a word. Empty, short and longer slices retain their byte length. Blocks that copy a previous response get extra scratch space for that response and its ABI wrapper. The Uniswap probe compares the complete `WrappedError(address,bytes4,bytes,bytes)` encoding.

The pattern `call(gas(), to, amount, 0, 0, 0, 0)` with address and uint256 parameters sends native GAS in its smallest units. It can trigger Neo payment callbacks. The compiler warns about this change of units and about Safe's gas reserve, since subtracting a constant from EVM gas has no equivalent in a Neo contract call. Test the funding and callback behavior on a local chain before using this path.

## Mapping words and packed liquidity

For integer-keyed mappings to 256-bit integers the compiler recognizes a terminal sequence that writes the key at scratch offset 0 and the mapping slot at 32, computes `keccak256(0, 64)` into a local and immediately reads or updates that slot. It derives the same Neo storage key as typed Solidity access, including the enclosing mapping and struct path. The computed key must stay opaque. This does not implement arbitrary EVM slot arithmetic.

A first struct slot occupied exactly by multiple integer fields can be read or written as one word with `sload(item.slot)` and `sstore(item.slot, word)`. Reads combine the fields from low to high. Writes evaluate the word once, truncate each field and sign-extend signed fields. Later fields retain their own Neo storage keys. Partial slots and arbitrary offsets are outside this translation.

A whole flat memory struct of scalar fields can be hashed with `keccak256(key, size)` when the literal size equals 32 times its field count. Each field contributes its ABI word, including address padding and sign extension. The upstream V4 pool ID uses five words. Bitwise assignments to `bytes32` preserve the full big-endian word across storage writes, and shifts interpret these bytes in Solidity order.

## Typed callbacks

For a declared interface receiver, a zero-value call with input `add(data, 32), mload(data)` and output `0, 0` can dispatch by selector and keep full return data. The decoder accepts flat static tuples alongside scalar arguments, bytes and strings. It checks signed padding, bool values, dynamic offsets and lengths before building the Neo argument arrays. Nested tuples, dynamic tuple fields and arrays are outside this path. The V4 hook probe also exercises the padded free-memory update and the subsequent copy of all return bytes.

## Transient state during callbacks

Typed `transient` fields and assembly `tstore` / `tload` use separate maps. Each map survives internal calls. Contracts that combine transient state with outgoing calls also synchronize both maps across synchronous reentry through `System.Contract.Call`. A view callback can read the published snapshot. A successful writable callback returns its updated state to the suspended caller. A reverted child rolls back its writes.

This synchronization requires storage reads and, on writable calls, serialization and temporary storage writes. The compiler reserves the byte key `0xff` followed by the ASCII string `neo-solidity:callback:v1`. It has a different length from ordinary 32-byte Solidity storage keys. Keep custom raw storage away from this key. The outer invocation deletes the record on successful return. Neo rolls back a faulted invocation.

Allow for extra GAS, call depth and the Neo serialization and storage size limits. Separate top-level invocations start fresh even in the same transaction. Typed fields and raw Yul slots do not alias. The compiler reports `W_TRANSIENT_INVOCATION` for typed fields.

## Checking a port

Use `--json-warnings` to inspect compiler diagnostics. A warning containing `inline assembly block compiled as no-op` means the entire block was skipped, including any supported operations it contained. An unsupported operation inside a reachable helper also triggers this fallback. Uncalled helper bodies are omitted.

To fail the build on validation warnings, including skipped assembly blocks, run the following command. This flag also promotes unrelated validation warnings.

```bash
neo-solc Pair.sol -O2 --Werror VALIDATION_WARNING -o Pair
```

Generating a NEF does not establish equivalence with Ethereum. In particular, the BN254 precompiles used by the bundled Plonk and Semaphore verifiers remain unsupported. Check the [Solidity support matrix](/solidity/feature-support) and compare representative calls on Neo Express with the original Solidity implementation.

The regression fixture in `tests/fixtures/solidity_compat/YulFunctions.sol` shares expected results across EthereumJS, the Rust runtime and Neo Express.
