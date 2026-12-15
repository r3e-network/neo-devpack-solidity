# Neo DevPack Solidity — Project Conventions

## Architecture
- Solidity-to-NeoVM compiler: Parsing → IR → Optimization → Bytecode → NEF + Manifest
- 503 Rust source files + 115 test files (~90.5K LOC)
- 965 tests across 54 targets, ~87% famous-contract compilation coverage
- 11 Neo N3 native contracts supported, all syscall surfaces verified
- 196/196 opcodes implemented, 35/35 syscalls handled, 101/107 native methods (6 intentional stubs)
- `foundry-solang-parser` v0.3.9 for Solidity parsing (latest available, published May 2025)

## Module Layout (post-refactoring)
- `src/frontend/` — Solidity parsing, pragma validation, contract IR extraction
- `src/solidity/` — Solidity analysis (inheritance, modifiers, sibling merge)
- `src/ir/` — Intermediate representation construction, lowering, expressions, statements
- `src/codegen/` — NeoVM bytecode generation (extracted from cli in v0.29.0)
- `src/optimizer/` — IR optimization passes (extracted from cli in v0.29.0)
- `src/manifest/` — Manifest generation, permissions inference, standards detection (extracted from cli in v0.29.1)
- `src/runtime/` — Embedded NeoVM runtime simulator (167 files, deep nesting, high coupling)
- `src/cli/` — Command-line interface, standard JSON, tests (106 files, down from 151)
- `src/neo/` — NEF/manifest building and parsing utilities
- `devpack/contracts/` — Solidity library contracts: Framework, Syscalls, NativeCalls

## Key Conventions
- No `#[path = "..."]` anti-pattern — all modules use standard Rust layout (0 remaining)
- Maximum directory depth target: ≤4 levels (was 10, currently at 5 in some runtime paths)
- Files >800 lines: 10 remaining. Monolithic pipelines (assembly, solidity_analyse) resist mechanical splitting
- Files >800 lines: 13 remaining. Monolithic pipelines (assembly, solidity_analyse) resist mechanical splitting
- Test files follow Rust conventions: `tests/mod.rs` for integration tests, `#[cfg(test)] mod tests;` for unit tests
- Solidity contracts use `^0.8.19` pragma (minimum) or `>=0.8.19 <0.8.28` for compiler-supported range
- Native contract hashes defined in both Rust (`NATIVE_CONTRACTS` array) and Solidity (`NativeContracts.sol`)

## File Splitting Best Practices
- ✅ Files with clear domain boundaries + independent pub functions: safe to mechanically split
- ❌ Single monolithic function (match/if-let chain): do NOT mechanically split — use surgical refactoring
- ❌ Deeply nested modules (>3 levels): import complexity can cause cascading visibility issues
- `opcode.rs` and `member_nativecalls.rs` are good examples of successful splits

## Testing
- `cargo check` must pass clean (0 warnings, 0 errors) before any commit
- `cargo test --no-run` to verify all test binaries compile
- Famous contract compilation test: `cargo test -p neo-devpack-solidity` (55 targets)
- Fuzz tests in `tests/fuzz_tests/` — now using standard `mod.rs` layout (no #[path])

## v1.0 Remaining Roadmap
- Phase 1: COMPLETE (v0.29.0 + v0.29.1) — CLI decomposition done (codegen + optimizer + manifest extracted)
- Phase 2 (v0.30.x): Runtime isolation — decouple 4 subsystems via port interface (MEDIUM RISK)
- Phase 3 (v0.31.x): Extension points — trait plugins (LOW RISK, parallel with Phase 2)
- Phase 4 (v0.32.x): File refactoring — break 13 files >800 lines (MEDIUM RISK)
- Phase 5 (v1.0, optional): Crate split — workspace (HIGH RISK, only if needed)
- Solidity 0.8.29+ feature additions (function types, fixed/ufixed) — feature work

## Version History
- **Unreleased** (2026-12-15): Struct fields declared `T[N]` are static ABI types
  - `struct_fixed_array_bounds` stores full outer-first `Vec<usize>` dims (new
    `parse_fixed_array_dim_string_with_leaf`); `struct_fixed_array_bound` still returns
    the outermost bound for storage bounds guards.
  - New ctx-aware ABI predicates in `abi_predicates.rs`; `abi_encode*.rs`,
    `abi_decode*.rs`, `return_lower`/`return_tuple`, `revert_lower` use them. A struct
    with a `T[N]` field (including nested structs, arrays of static structs and arrays of
    such structs) is inline/static when all fields are; beside a dynamic field the fixed
    field stays inline in the head.
  - `emit_abi_fixed_array_flat_slots` supports static-struct leaves (multi-slot words).
  - `push_default_for_value_type` now allocates fixed-array struct fields as nested
    default arrays of the declared shape (an empty NEWARRAY 0 faulted on `s.b[0] = x`).
  - Decode helpers rebuild the nested Array shape for fixed-array struct fields.
  - Follow-ups: custom-error canonical selector renders declared struct fields
    `T[N]` (`Mixed(((uint256,uint256[2]),uint256),string)`); flatten path counts
    static multi-slot fields via `emit_abi_struct_field_static_slots_ctx`;
    externally-callable implicit multi-value returns expand static structs inline
    (shared `emit_external_multi_return` used by `lower_implicit_return` and the
    function fall-off epilogue); `infer_type_from_expression` recognizes
    user-defined array type names (`S[2] memory arr;` now records `Array(Struct)`,
    so `arr[0].field` reads/writes work); head+tail fixed array leaf slot count
    uses the ctx-aware predicate.
  - Verified: `scripts/abi_ref/Enc.sol` 31 layouts, `scripts/check_abi_encode.py`
    31/31 byte-for-byte vs solc 0.8.30 on Neo Express (incl. `abi.decode` round-trips);
    new IR runtime tests (encode/decode round-trip, custom-error selector+payload,
    implicit multi-return, fixed struct array head count); full `cargo test --locked`
    2283 passed; docs synced.
- **Unreleased** (2026-12-14): Fixed-size arrays encode as STATIC ABI types
  - `abi.encode(uint256[2])` used to emit the dynamic `offset || length || elements`
    wrapper, because `ValueType::Array` collapses `T[N]` and `T[]` and
    `abi_value_type_is_dynamic` classified both as dynamic. solc emits inline words.
  - Fix keeps the declared bounds in `LoweringContext`: `param_fixed_dims` (from the
    parameter type string) + `local_fixed_dims` (from the declaration AST), resolved by
    `fixed_array_dims_for_name` (local shadows parameter). Shared emitter
    `emit_abi_fixed_array_flat_slots` (row-major leaves, 65_536 cap) is also used by the
    fixed-array RETURN path. `abi.encode` treats bounded args as static in all three
    paths (all-static, head+tail, mixed with dynamic).
  - Head+tail and `emit_abi_tuple_locals` now truncate their own emission on every
    failure, so a declined lowering can't leave evaluated args for the fallback to
    lower a second time (same class as the earlier encodePacked fix).
  - Verified: `scripts/abi_ref/enc.js` gained 5 probes → enc.json 23 layouts;
    `scripts/check_abi_encode.py` 23/23 byte-for-byte against solc 0.8.30 on Neo Express.
    Full `cargo test --locked` 2279 passed. Docs registry/matrix/pages synced.
  - RESOLVED (2026-12-15): struct fields declared `T[N]` now encode/decode as static ABI
    types (see below); the earlier KNOWN GAP is closed.
- **Unreleased** (2026-12-14): Support docs were out of sync (commit a208358f)
  - `e088e0d7` flipped `abi.encode` / `address.call` / `address.staticcall` to ✅ in
    `docs/SOLIDITY_SUPPORT_MATRIX.md` but not in the canonical
    `docs/data/solidity_support_matrix.json`. The generator only renders the Summary
    block + README checklist; per-row status icons are hand-written. docs:check failed
    with 14 issues that the pre-push baseline (742a0d95) did not have.
  - Rule: when asking "is this a pre-existing failure?", run the check on BOTH trees
    (e.g. `git worktree add --detach /tmp/x <baseline>`); don't reason about it.
- **Unreleased** (2026-12-14): Self-delegating `delegatecall` / `callcode`
  - New `src/ir/ir_expressions/calls/self_delegate.rs` — runtime self-check; self target →
    same-frame internal dispatch (preserves `msg.sender` + storage context); non-self still
    `ABORTMSG`; view/pure keeps the trap (`ctx.is_safe` guard)
  - Fixed `revert(add(32, ptr), mload(ptr))` (OZ `Address._revert`) — threw on EVM pointer
    arithmetic over a NeoVM ByteString; `buffers::whole_payload` now throws the payload
  - Known deviation: a caught reverting sub-call does NOT roll back its own storage writes
  - Validation: `scripts/check_self_delegate.py` on Neo Express; 4 new IR tests; 3 fuzz tests
    updated to the new warning surface. Full `cargo test --locked` green.
  - Array arguments (`T[]`): own frame decoder `decode_frame` (validate whole region, then
    materialise branch-free). Address arguments are NOT byte-reversed. Famous-scan
    low-level call traps 24 → 17 entries (both compilation modes agree).
- **v0.30.1** (2026-07-04): Code quality fixes from team capability improvement plan
  - Eliminated 7 `eprintln!` in manifest/build.rs → warnings collector pattern
  - Fixed 3 risky `unwrap()` in runtime (empty-bytes guard, documented invariants)
  - Added `# Safety` comment to undocumented `unsafe` block
  - Team capability improvement plan, code review checklist, CONTRIBUTING.md created
- **v0.30.0** (2026-07-04): Architecture Phase 4 — file refactoring
  - Split 3 largest files: assembly.rs (1440→5 files), frontend_parse.rs (1037→5 files), lower_assignment.rs (1140→2 files)
  - Files >800 lines reduced from 13 to 10
  - Remaining 10 are monolithic match chains requiring surgical refactoring
- **v0.29.1** (2026-07-04): Architecture Phase 1 complete — manifest extraction
  - Extracted `src/manifest/` (11 files) from `src/cli/cli_parts/cli_manifest/`
  - Broke bidirectional dependency (moved `solidity_to_manifest_type` to manifest)
  - Broke CompileError ownership (created `ManifestError` type)
  - CLI reduced from 117 to 106 files. Phase 1 total: 45 files extracted
- **v0.29.0** (2026-07-04): Architecture Phase 1 — CLI decomposition
  - Extracted `src/codegen/` (29 files) from `src/cli/bytecode/`
  - Extracted `src/optimizer/` (5 files) from `src/cli/ir_optimize/`
  - CLI reduced from 151 to 117 files
  - Manifest extraction deferred (2 blocking couplings identified)
  - Architecture design docs: `docs/architecture-design.md`, `docs/adr/adr-001-to-006.md`
- **v0.28.1** (2026-07-03): Audit-driven patch — fixed all P2/P3 issues from v0.28.0 audit
  - P2-1: Nested EQUAL type-strictness (recursive Array/Map comparison)
  - P2-2: NativeTypes.ContractState field types corrected
  - P2-3: 20 missing runtime handlers implemented (NEO 5, ContractMgmt 4, StdLib 10, CryptoLib 1)
  - P2-4/P2-5: Dead code removed
  - P3-1 through P3-5: Clippy, imports, using directives, pragma, 14 missing Solidity wrappers
  - New deps: bs58 (base58), ed25519-dalek (Ed25519 verification)
- **v0.28.0** (2026-07-03): Precision & correctness release (ByteString/Buffer distinction, gas scaling, streaming iterator, Oracle enrichment)
