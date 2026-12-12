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
python scripts/check_famous_dependencies.py target/release/neo-solc target/famous-cache --prepare --min-passed 85 > target/famous-check.json
```

The script checks the SHA-256 digests of the package tarballs listed in
[`famous-sources.lock.json`](../../scripts/famous-sources.lock.json).
It extracts Solidity files into the cache, verifies the 92 upstream files
against the vendored entries after normalizing line endings, and resolves
the imports across 470 source paths. Each compilation uses a separate output
directory. The checks cover NEF3 framing, checksums and ABI offsets. Add
`--baseline /path/to/older/neo-solc` to report gained and regressed entries
and fail on regressions. The JSON also lists skipped assembly by function.

The 0.33.0 binary passed 81 entries with this dependency tree. The current
compiler passes 85, including all three Uniswap V2 entries and Chainlink
AutomationRegistry2_3. Of the 85, 25 still report skipped assembly.
The remaining failures are Aave Pool and L2Pool, Chainlink FunctionsCoordinator,
ZKSyncFunctionsRouter and VRFCoordinatorV2_5, and Uniswap V4 PoolManager
and ProtocolFees. The dependency check does not deploy the contracts.
Keep its results separate from the vendored-only smoke test.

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
