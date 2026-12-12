# Older Solidity contracts on Neo N3

Keep the source pragma and compile the entry point directly. For example, from
the repository root run

```sh
cargo build --locked --release --bin neo-solc
target/release/neo-solc third_party/famous-contracts/samples/defi/UniswapV2ERC20.sol -O2 -o target/UniswapV2ERC20
```

## Selecting arithmetic rules

The compiler chooses the highest supported version shared by all Solidity
pragmas in the combined source, including imports. Alternatives within one
pragma use `||`. Disjoint constraints produce an error. No pragma selects
modern behavior. A broad range such as `>=0.5.0 <0.9.0` admits 0.8, so
pin the intended version if the original project relied on wrapping.

| Selected version | Integer arithmetic | Ungrouped `a ** b ** c` |
| --- | --- | --- |
| 0.5.0-0.5.17, 0.6.0-0.6.12, 0.7.0-0.7.6 | Wrapping | `(a ** b) ** c` |
| 0.8.0-0.8.38 | Checked by default | `a ** (b ** c)` |

Division by zero faults in either mode. Parentheses override grouping.
See the [Solidity 0.8 changes](https://docs.soliditylang.org/en/latest/080-breaking-changes.html).
Feature checks such as the introduction of `string.concat` still use the
declared minimum. The TypeScript templates keep 0.8.19 as their default.

Versions below 0.8.19 produce `W_LEGACY_SOLIDITY`. The compiler recognizes
the Solidity 0.5 unnamed fallback, bare environment instructions in 0.5
assembly and the unshadowed `now` alias in 0.5 and 0.6.
Rust callers constructing `ContractIR` or `ContractMetadata` directly should
propagate the parsed `dialect`, or set `dialect: Default::default()` for
modern sources.

## What the checks cover

- The 33 self-contained samples under `third_party/famous-contracts/samples`
  must emit NEF and manifest files with their checked-in source at both
  `-O0` and `-O2`. This set is separate from the larger corpus that needs
  external dependencies.
- Neo Express deploys WETH9, UniswapV2ERC20, Multicall3, Dai,
  ConstantProductAMM, TokenVesting, MasterChef, MerkleTreeWithHistory and
  ETHTornado. Each check reads one value, including constructor state or
  the block number. The test rejects skipped assembly in these nine samples.
- The arithmetic fixture covers unsigned and signed overflow, power
  grouping and division by zero across six pinned compilers. The simulator
  checks both optimization levels. Neo Express checks each result or fault.
  Fault comparisons check failure status only.

These checks do not establish complete contract equivalence. In particular,
Neo contract calls, native asset transfers and fallback dispatch differ from
Ethereum. Review assembly diagnostics before deploying. Word reads from
structs require aligned, constant offsets into integer, Boolean or fixed-byte fields. Dynamic
payloads and arbitrary EVM memory layouts need separate handling.

## ERC721A and inline assembly

The checked-in ERC721ACollection is compiled without changes. The Neo
Express test commits a mint of three tokens, an approval and an owner
transfer of token 2. It reads the transaction logs, checks the cleared
approval, and verifies the owners of tokens 1, 2 and 3, both balances
and total supply. The EthereumJS reference runs the same calls with
Solidity 0.8.30. Account identities and notification formats are
platform-specific. This does not certify the collection as NEP-11.

- A recognized constant event signature in `log1` through `log4` selects
  the declared event. Static native Transfer arguments are decoded from
  indexed topics and non-indexed data. Mint and burn use Neo null addresses.
  Other events keep the 32-byte topics in order, followed by the data.
- Raw logs without a matching signature use `Log0` through `Log4` in
  the manifest, prefixing underscores to avoid declared names. The
  notification contains one byte array per topic and a final data array.
- A storage alias to a single integer, Boolean or address field can expose
  its Neo storage key via `.slot`. Pass this key unchanged to `sload` or
  `sstore`. A literal zero write deletes the entry. The key is opaque,
  so EVM slot arithmetic, multi-field packing and layout compatibility
  with deployed Ethereum storage are outside this mapping.
- The sample test rejects skipped assembly in 31 of 33 sources. The two
  exceptions are PlonkVerifier and SemaphoreVerifier, whose Yul programs
  still need translation. Treat those artifacts as compile samples only.

## Reproducing the checks

Run the simulator and compile tests with Cargo. For the node tests,
install Neo Express, make `neoxp` available on the path and set
`NEO_SOLC` to the absolute path of the built compiler.

```sh
cargo test --locked --all-features --test version_semantics --test famous_samples_compile
cargo test --locked --all-features --test neoxp_differential -- --ignored version_arithmetic_on_neoxp legacy_samples_on_neoxp erc721a_collection_on_neoxp assembly_logs_on_neoxp
```

To independently check the reference results in
`tests/fixtures/solidity_compat/version_cases.json`, install the pinned
Solidity compilers and EthereumJS in a disposable directory.

```sh
npm install --prefix target/version-ref --ignore-scripts --no-save @ethereumjs/evm@10.1.3 @ethereumjs/util@10.1.3 solc@0.8.30 solc516@npm:solc@0.5.16 solc5@npm:solc@0.5.17 solc6@npm:solc@0.6.12 solc7@npm:solc@0.7.6 solc812@npm:solc@0.8.12
node scripts/check_version_evm.mjs target/version-ref
node scripts/check_erc721a_evm.mjs target/version-ref
```
