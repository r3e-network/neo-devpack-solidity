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

## Reproducing the checks

Run the simulator and compile tests with Cargo. For the node tests,
install Neo Express, make `neoxp` available on the path and set
`NEO_SOLC` to the absolute path of the built compiler.

```sh
cargo test --locked --all-features --test version_semantics --test famous_samples_compile
cargo test --locked --all-features --test neoxp_differential -- --ignored version_arithmetic_on_neoxp legacy_samples_on_neoxp
```

To independently check the reference results in
`tests/fixtures/solidity_compat/version_cases.json`, install the pinned
Solidity compilers and EthereumJS in a disposable directory.

```sh
npm install --prefix target/version-ref --ignore-scripts --no-save @ethereumjs/evm@10.1.3 @ethereumjs/util@10.1.3 solc@0.8.30 solc516@npm:solc@0.5.16 solc5@npm:solc@0.5.17 solc6@npm:solc@0.6.12 solc7@npm:solc@0.7.6 solc812@npm:solc@0.8.12
node scripts/check_version_evm.mjs target/version-ref
```
