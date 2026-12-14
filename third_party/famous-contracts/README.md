# Famous Solidity Contracts (Vendored Upstream Sources)

This directory stores upstream Solidity contract sources used by the Neo DevPack for Solidity compatibility audit.

What lives here:

- `sources/` — byte-identical vendored upstream package sources, **deps-stripped**:
  full dependency trees are not vendored, so many files here do not compile
  stand-alone. This tree exists for source-integrity tracking and auditing;
  compile results against it are NOT the compiler-capability signal.
- `samples/` — **33 self-contained famous contracts** (defi / nft / gamefi /
  zkp / infra-dao / patterns) that compile hermetically (no include paths, no
  external dependencies). See [`samples/README.md`](samples/README.md). All 33
  are asserted to compile by `cargo test --release --test famous_samples_compile`.

## Reproducing the 92-entry dependency check

Run these commands from the repository root with Python 3.9+, npm and Rust.
Use a new directory for the first run. Omit `--prepare` to reuse it offline.

```sh
cargo build --release --locked --bin neo-solc
python scripts/check_famous_dependencies.py target/release/neo-solc target/famous-cache --prepare --min-passed 91 --min-nef-fit 91 --min-tx-fit 91 --min-script-fit 91 --max-skipped-assembly 17 --max-skipped-functions 29 --fail-on-runtime-trap > target/famous-check.json
```

The script checks the SHA-256 digests of the package tarballs listed in
[`famous-sources.lock.json`](../../scripts/famous-sources.lock.json).
It extracts Solidity files into the cache, verifies the 92 upstream files
against the vendored entries after normalizing line endings, and resolves
the imports across 470 source paths. Each compilation uses a separate output
directory. The checks cover NEF3 framing, checksums and ABI offsets. Add
`--baseline /path/to/older/neo-solc` to report gained and regressed entries
and fail on regressions. The JSON also lists skipped assembly by function.

Each entry must produce a manifest with the requested contract name. The
report records script size and SHA-256 separately from the NEF source header.
The 0.33.0 binary passed 81 entries with this dependency tree. The current
compiler passes 91, including Aave Pool and L2Pool, Uniswap V4 PoolManager
and Chainlink FunctionsCoordinator, ZKSyncFunctionsRouter and VRFCoordinatorV2_5.
The remaining entry, Uniswap V4 ProtocolFees, is an abstract base. Its
storage accessor is implemented by PoolManager. Compiling an unrelated
import such as Owned does not count as producing ProtocolFees.

The dependency check does not deploy these contracts. `withinNefLimit` counts
images up to 131,070 bytes. `belowTransactionLimit` counts images smaller
than 102,400 bytes before manifest, arguments, framing and witnesses.
The separate `withinDeploymentScriptLimit` count measures a direct invocation
with a compact manifest and no constructor arguments against 65,535 bytes.
Both default and `--callt` builds produce 91 in-limit NEFs and 91 direct
scripts within this bound. Constructor data increases the direct script size.
The `--fail-on-runtime-trap` gate covers unresolved overloads. Check each
entry for separate `lowLevelTrap`, `unavailableCall` and `skippedAssembly`
warnings. These report unsupported call paths or assembly in the compilation
including imported sources, even when the path is never executed.
Keep its results separate from the vendored-only smoke test.

The two compilation modes currently report skipped assembly in 17 entries (29 entry/function pairs) and low-level call traps in 17 entries. Five entries appear in both groups. The check covers imported code too. Use `--max-skipped-assembly 17` to enforce the entry count. The `--max-skipped-functions 29` limit counts each distinct function name once per entry, so adding another skipped function to an already affected contract also counts. Use `--baseline PATH --fail-on-new-skipped-assembly` to detect new skipped functions in entries that both compilers produced.

### Why each remaining block is skipped

The no-op warning names the construct that blocked a block, so the count can be
explained rather than guessed. Run `scripts/classify_skipped_assembly.py` with
the same compiler and cache to regenerate the breakdown from compiler output:

```bash
python scripts/classify_skipped_assembly.py target/debug/neo-solc.exe target/famous-cache \
    --scan target/famous_scan.json
```

The 17 entries contain 30 skipped blocks — one more than the 29 pairs, because
`SafeProxyFactory.deployProxy` holds both a `create2` and a `call` block. Every
one of them falls into one of two classes, and none is a lowering gap:

| Class | Blocks | What it means |
| --- | --- | --- |
| No Neo N3 counterpart | 22 | The block calls `delegatecall`, `callcode`, `create` or `create2`. A foreign implementation cannot run against this contract's storage, and Neo deploys a NEF plus manifest rather than EVM init code. |
| No referenced ABI frame | 8 | The block forwards a payload this contract never encodes with `abi.encodeCall`, so the forwarding plan is empty and no selector can be dispatched. This is deliberate: dispatching the whole declared method table would let a raw payload reach a method the contract never intended to call. |

The second class is the reason `AutomationForwarder.forward` and
`VRFCoordinatorV2_5._callWithExactGas` stay skipped even though their call
shape lowers: neither contract constructs an ABI frame anywhere. Lowering
`calldatacopy` or `calldataload` would not move the count either — in every
block those precede, the next blocker is one of the two classes above.


## Reference checks for library behavior

With the same cache and the solc and EthereumJS packages used by the differential CI job, run these commands from the repository root.

```sh
npm install --prefix target/evm --no-save --ignore-scripts solc@0.8.30 solc826@npm:solc@0.8.26 solc516@npm:solc@0.5.16 @ethereumjs/evm@10.1.3 @ethereumjs/util@10.1.3 @ethereumjs/common@10.1.3
node scripts/check_famous_math.mjs target/evm target/famous-cache target/routes.json
NEO_SOLC="$PWD/target/release/neo-solc" NEO_SOL_FAMOUS_INSTALL_DIR="$PWD/target/famous-cache/node_modules" \
  cargo test --locked --features neoxp-diff --test neoxp_differential pinned_library_semantics_on_neoxp -- --ignored
```

The probes import the original Uniswap V4 tick routines and periphery calldata decoder, Aave initializer and GPv2 token library. The two engines check the same signed arithmetic vectors, constructor-only repeated initialization, and token responses including false, revert and empty data. Each engine measures its own deployed image length.

The eight rows of `token_cases.json` check the original Safe `SecuredTokenTransfer` and Uniswap V4 `CurrencyLibrary` against the same token responses. Safe accepts an empty result or one nonzero 32-byte word. Uniswap also accepts empty data, but otherwise requires a first word equal to one and permits trailing data. The test compares the complete ERC-7751 wrapped error, substituting each VM's deployed address. The Neo Express run also checks unfunded and funded native GAS calls and measures the recipient's balance change. `NativeWords.sol` separately checks the argument order of two-, three- and four-argument StdLib calls with `--callt`.

To repeat the transfer, NFT callback and StdLib checks at all four optimization levels with and without CALLT, run the following from the repository root with Neo Express on the path. The script creates eight temporary chains and performs 168 read-only invocations. Two self-call fixtures check NEP-26 metadata and round-trip the text ID `xyz` and binary ID `0xff0080` without an NFT issuer. Its JSON output lists the number of checks by contract and compiler setting.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --transfer-matrix
```

### Uniswap V2 factory and liquidity

The [V2 sequence](../../tests/fixtures/solidity_compat/pair_flow.json) uses the original factory, pair and LP token, plus two faucet tokens and [a client](../../tests/fixtures/solidity_compat/PairProbe.sol). EthereumJS deploys the factory compiled by solc 0.5.16. Neo Express deploys the same source at every optimization level with CALLT off and on.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --factory-matrix
```

Each chain creates two pairs, rejects four invalid factory or initialization calls, mints LP tokens, rejects excess output, swaps in both directions, exercises a flash swap, skims, syncs and burns. Each row compares the return value or the Keccak hash of the full revert payload. The snapshot records both reserves, total LP supply and the client's LP balance. Neo Express also checks notification order. [FactoryWords](../../tests/fixtures/solidity_compat/FactoryWords.sol) separately checks a modified image, integer and bytes32 salt equivalence, reuse across transactions and a failing constructor. See the [native deployment limits](../../docs/additional-material/yul.md#linked-child-contracts).

### Solidity child deployment

The factory matrix also runs [NativeFactory](../../tests/fixtures/solidity_compat/NativeFactory.sol) against [nine shared steps](../../tests/fixtures/solidity_compat/native_factory.json). EthereumJS, the Rust runtime and Neo Express check repeated creation with identical parameters, a shared salt with different inputs, isolated writes, a child-to-parent callback and a reverted deployment followed by a successful retry. Neo Express checks the child hashes and deployment notifications.

The OpenZeppelin 5.4.0 constructor test deploys `TransparentUpgradeableProxy` with empty initialization data. It verifies the independent `ProxyAdmin` deployment, ownership event, owner and upgrade interface version. The test covers construction only. It does not check delegated calls or upgrades. OpenZeppelin 5.6.1 rejects empty initialization data.

```sh
npm install --prefix target/oz54 --ignore-scripts --no-save @openzeppelin/contracts@5.4.0
python scripts/check_famous_deployments.py target/release/neo-solc target/oz54 --proxy-matrix
```

### Uniswap V4 PoolManager

The upstream PoolManager pins solc 0.8.26. The reference job uses the `solc826` npm alias for this source and keeps solc 0.8.30 for the other probes. The default deployment check and EthereumJS both exercise [nine price inputs](../../tests/fixtures/solidity_compat/pool_init.json), including both excluded bounds and the tick immediately below one. They initialize a pool with no hook, compare the pool ID, topics and data in the Initialize event, reject a duplicate, and retry with changed fee and spacing. Neo Express checks the committed event and the VM state for the duplicate. It does not compare the raw revert payload for this transaction.

Use `-O2` or `-O3` for this pinned PoolManager. At `-O0` and `-O1` its NEF exceeds the VM item limit in both CALLT modes. The following check creates four independent Neo Express chains and repeats the initialization tests with the two higher optimization levels, with CALLT disabled and enabled.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --manager-matrix
```

The same matrix runs [14 callback cases](../../tests/fixtures/solidity_compat/pool_flow.json) against the unmodified manager. The [test caller](../../tests/fixtures/solidity_compat/CallbackProbe.sol) supplies two test currencies with unrestricted faucets. The cases cover unlock, claim mint and burn, sync, settle, take, liquidity addition and removal, donation, exact input and output in both directions, and a swap crossing the lower tick. Each row gives a mode and either a scalar, two signed 128-bit balance changes, or `null` and a custom error selector. EthereumJS checks the exact revert bytes for unsettled currency and nested unlock. Neo Express checks the caught selectors.

Each chain also commits an initialization, liquidity addition and swap of 100 for 98, checks the three event names in order, verifies the four token balances and checks for leftover temporary storage. A second transaction closes the same position and pays out 3094 and 2896. EthereumJS and Neo Express check all four balances again. A separate [transient probe](../../tests/fixtures/solidity_compat/TransientCalls.sol) checks read-only reentry, child rollback and a fresh invocation. This first pool uses no hook.

The matrix then deploys a separate `SwapHook` using `--deployer` and `--hook-flags 0x3fff`. Neo Express checks the address before deployment. A second pool with the same currencies exercises all ten callbacks. [The shared vectors](../../tests/fixtures/solidity_compat/pool_hooks.json) record each caller delta, callback phase, manager and caller balances, hook balances and Neo event names. A swap of 100 now yields 90 after the hook takes 5 and 3. Donation and withdrawal complete the sequence. Two earlier attempts return an invalid selector or revert after taking tokens. The tests commit the outer catch and verify that token balances, notifications, hook phase and temporary storage are unchanged. No native currency is used. These tests do not establish production readiness or transaction-wide EIP-1153 equivalence.

A third pool uses [dynamic fees](../../tests/fixtures/solidity_compat/pool_fees.json). `FeeHook` sets only `afterInitialize` and `beforeSwap` (mask `0x1080`). It stores a 3% fee during initialization and overrides it for individual swaps at 5% and 0%. The manager rejects a fee above 100%. The tests check each Swap event's fee field, confirm the cached rate after overrides and compare token balances.

If you already have a compiled manager, place `PoolManager.nef` and its matching `PoolManager.deploy.hex` in one folder. The standalone replay needs Neo Express, Python 3.10 or later, the compiler and the five fixtures in this repository or in the same folder. It compiles the test currencies, hooks and caller with `-O3 --callt`, creates a temporary chain and prints the verified balances.

```bash
python3 scripts/check_pool_callbacks.py target/release/neo-solc path/to/manager-folder
```

The [tick probe](../../tests/fixtures/solidity_compat/TickWords.sol) imports the original V4 bitmap and pool libraries. Its 26 cases cover signed tick indexes, adjacent words, nested storage, fee growth, liquidity changes and misalignment errors. The [hook probe](../../tests/fixtures/solidity_compat/HookWords.sol) exercises the original hook dispatch with three callbacks on the test contract. The 10 cases check selectors, signed and boolean fields, empty and nonempty data, 32/64/96-byte results and rejection paths. For the wrapped error containing a chain-specific address, the probe compares the length only.

Use a fresh state for every row of `tick_cases.json` and `hook_cases.json`. Each row contains a method, arguments and a decimal result. The matrix runs 288 read-only invocations across all four optimization levels with CALLT off and on. The pinned PoolManager compiles without skipped assembly.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --pool-matrix
```

The [field probe](../../tests/fixtures/solidity_compat/FieldWords.sol) inherits the pinned Chainlink VRF implementation. Its 24 cases exercise modular exponentiation, field square roots, candidate points and hash-to-curve with the secp256k1 generator. Seed zero takes three candidates, while seed one succeeds on the first. Each expected decimal value is checked with solc and EthereumJS. Run the following command for 192 calls on Neo Express covering `-O0` through `-O3`, with and without CALLT.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --field-matrix
```

`VRFCoordinatorV2_5` now lowers `_bigModExp`. Its `_callWithExactGas` assembly is still skipped. The field checks do not cover proof verification, request handling or callback execution.

The 21 cases in `router_cases.json` cover action and parameter lengths, nested byte slices, cursor loops, padded copies and malformed encodings. Each row gives a method, hex input and expected integer. A null result expects a revert with selector `0x3b99b53d`. The Neo test catches the payload in Solidity to compare the raw bytes. `V4Router` now has no skipped assembly in the scan. `PositionManager` now lowers `transfer` but still has a low-level call trap elsewhere. These probes exercise the decoder independently of a full swap.

The self-contained `LibraryScopes.sol` probe checks six results from two libraries and a host that use the same constant names. It includes Yul reads, derived constants, shadowing by parameters and locals, and indexing fixed bytes in both Solidity and Yul. The Rust tests also reverse the order of the two libraries at optimization levels 0 through 3.

## Neo engine smoke tests

Use the same verified dependency cache, .NET 10 and a release compiler.
The smoke project pins Neo.SmartContract.Testing 3.10.1 and compiles the
five entry points from their original npm paths using `-O2 --callt`.

```sh
dotnet run --project scripts/FamousNeoSmoke -- target/release/neo-solc target/famous-cache target/routes.json
```

The optional final path enables a second comparison with 272 EthereumJS results generated by `check_famous_math.mjs`. The generator varies input lengths around 0, 32, 64, 96, 128 and 256 bytes. For each length it exercises both complete and truncated encodings. The Neo engine compares the returned integers or raw error selectors at all four optimization levels (1,088 comparisons). Omit the path to run only the five deployment probes.

Each deployment runs in an isolated engine with synthetic constructor
arguments. Both JSON and native Neo arrays must work. The checks cover
PoolManager ownership, VRFCoordinatorV2_5's word limit, the distinct
FunctionsCoordinator versions in v1_0_0 and v1_3_0, and the ZKSync router's
admin fee and persisted callback gas limits. They do not test transaction
admission, oracle connectivity, token transfers or the complete protocols.

## Neo Express deployment checks

With Neo Express on PATH and the verified dependency cache, run the following.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache
```

This creates a temporary local chain, funds a test account and executes the
scripts produced by `-O2 --callt --format deploy`. It checks HALT and the
return value of a getter at each expected contract hash. In addition to
the five entries above it covers Aave Pool and L2Pool, Chainlink AutomationRegistry2_3
and its upstream LogicC implementation. The constructor values are synthetic. A local
test feed supplies decimals and LogicC supplies configuration directly.
The production LogicA to LogicB to LogicC delegatecall path is outside this test.

### Safe MultiSendCallOnly

Run `python scripts/check_safe_batches.py target/release/neo-solc target/famous-cache` with Neo Express on PATH. The replay compiles the upstream Safe 1.4.1-2 source at `-O2` and `-O3` with CALLT on and off. Each build runs once with the original source alone and once with an extra interface. The [15 cases](../../tests/fixtures/solidity_compat/batch_flow.json) compare execution order, call status and persistent writes across two independent target contracts. The caller catches a failed batch and reads its state in the same transaction to verify rollback. A callee that returns `false` without reverting still counts as a successful low-level call.

The standalone build supports zero-value `transfer(address,uint256)`, `approve(address,uint256)` and `transferFrom(address,address,uint256)` calls to contracts with matching Solidity methods on Neo. These are ERC-20 signatures. Native NEP-17 transfers have a different argument layout. For additional selectors, compile a source file like the following with `--contract MultiSendCallOnly` and `-I target/famous-cache/node_modules`. The imported Safe contract stays unchanged.

```solidity
pragma solidity ^0.8.20;
import "@safe-global/safe-contracts/contracts/libraries/MultiSendCallOnly.sol";
interface IRecord {
    function record(uint256 n, bytes calldata data) external;
}
```

The compiler resolves supported, unambiguous signatures from other declarations in the compilation unit. The manifest lists allowed method names with a wildcard contract because targets come from the batch. Check the generated permissions when adding interfaces. Unknown selectors, nonzero value and delegate operations fail the batch. Without `IRecord`, the replay explicitly checks that the extra method is rejected. The separate delegate-based `MultiSend` contract remains unsupported.

### ABI field widths

With Neo Express on PATH, run `python scripts/check_abi_widths.py target/release/neo-solc`. The script deploys a generated Solidity contract at each optimization level and compares the results of `abi.encode` and `abi.encodePacked` with Python byte strings. All 32 legal widths are exercised with short and full-width integers, signed and unsigned boundaries, and fixed byte arrays starting with a high bit. This check needs no upstream packages.

### Aave V3 market replay

Run this after preparing the pinned cache. Each build uses a separate local chain for each pool.

```sh
python scripts/check_famous_deployments.py target/release/neo-solc target/famous-cache --market-matrix
```

Each chain runs the unmodified Aave V3 Pool or L2Pool with PoolAddressesProvider, AaveOracle, AToken, StableDebtToken and VariableDebtToken. All eight pool deployments at `-O2` and `-O3`, with and without CALLT, use direct scripts including a provider address. At `-O2` the scripts are 54,689 and 59,023 bytes by default, or 54,195 and 58,529 bytes with CALLT. The test uses the source filename as the pool NEF label. It prefixes the second set of token labels with `quote/` to deploy distinct instances on the same chain.

The [client contracts](../../tests/fixtures/solidity_compat/MarketProbe.sol) supply disposable currencies, a configurator, a zero-rate strategy for the initial scenarios and local prices. The EthereumJS reference in `check_famous_math.mjs` links the original Aave libraries and checks the same operations as the Neo Express replay.

- The [deposit sequence](../../tests/fixtures/solidity_compat/market_flow.json) covers supply, deposit, withdrawal, rejected amounts and packed L2 operations. The replay also checks initialization, fees and reserve slot reuse.
- The [credit sequence](../../tests/fixtures/solidity_compat/credit_flow.json) checks eight balances and the six ABI words of `getUserAccountData` after each operation. It includes variable debt, repayment in underlying or aTokens, L2 full repayment and borrowing limits. A caught withdrawal failure commits the outer transaction and verifies that the inner token movements and notifications were rolled back. An invalid rate mode checks Solidity panic code `0x21`.
- A second participant supplies another asset. With 400 units of collateral and 120 units of debt, the pool rejects liquidation at the original price. The test lowers the collateral quote from 3 to 1, keeps the debt quote at 3 and checks that 378 units of collateral change hands, 22 remain and the debt is cleared. L2Pool receives packed liquidation arguments.

- The final phase installs Aave's original DefaultReserveInterestRateStrategy. The maker supplies 800 units. The borrower draws 100 at a stable rate and 60 at a variable rate. [Reference values](../../tests/fixtures/solidity_compat/interest_flow.json) cover the initial block, day 30 and day 365. Both engines check the exact 27-decimal income and debt indices, individual balances and token supplies. Neo Express reads the first snapshot in the draw transaction and advances the local chain clock for the other two.
- Four strategy calls cover utilization of 20%, 80%, 90% and 100%. Each input lists unbacked amounts, liquidity added and taken, stable and variable debt, average stable rate and reserve factor. The outputs are the liquidity, stable and variable rates. The calls use the actual reserve and aToken addresses from each deployment.
- After one year the maker can redeem 811 units. The borrower repays 11 of the 111 stable debt, switches the remaining 100 to variable and converts the combined 161 back to stable. Repayment of 200 is capped at 161. The replay checks both invalid draws and invalid switches, all three outstanding token supplies returning to zero, and one unit of rounding dust held by the aToken.

These tests use direct implementations and controlled price changes. Proxy upgrades, live price feeds and production asset integrations remain outside this replay.

## Broader evaluations

The famous-contract evaluation compiles ~600 well-known contracts with their
**full dependency trees** supplied (npm/git). Result: **~87%** compile
end-to-end. Per corpus: zero-knowledge 100%, solmate 100%, solady 99%,
Uniswap v3 93%, OpenZeppelin 89%, Aave v3 85% (every deployable
implementation — Pool/PoolConfigurator/AToken — compiles).

Pointers:

- Source root: `third_party/famous-contracts/sources/`
- Hermetic sample corpus: `third_party/famous-contracts/samples/`
- Target list: `docs/data/famous-contracts-targets.json` (entries with `source: "npm"`)
- Vendor sync script: `node scripts/vendor_famous_contracts.js`
- Integrity check script: `node scripts/verify_famous_contract_sources.js`

Rules:

1. Vendored files must remain byte-identical to upstream package sources.
1. Do not hand-edit vendored contract files.
1. Update by re-running the vendor script, then run audit + verify scripts.

Licensing:

- Each vendored file keeps its upstream SPDX/license header.
- Respect upstream package licenses when redistributing.
