//! Real-node differential test harness (audit gap #1, AUDIT_REPORT_v0.21.md §5).
//!
//! The audit's #1 finding: compiler-emitted bytecode is exercised only through
//! the in-tree NeoVM simulator. A bug that emits valid-looking bytecode which
//! the simulator accepts but a real Neo N3 node rejects (or evaluates
//! differently) is invisible to the existing test suite. This harness closes
//! that gap by running the SAME compiled contract in BOTH the embedded
//! `NeoRuntime` AND a real Neo-Express node, then diffing the integer results.
//!
//! ## What it covers
//!
//! Pure methods exercising opcodes not already covered by the encoding
//! smoke suite (`examples/test_neoxp_encoding_smoke.sh`): POW (`**`), XOR (`^`),
//! SHL (`<<`), nested arithmetic + MOD, a complex bitwise expression
//! (`(a & b) | (a ^ b)`), and integer DIV (`/`), plus library dispatch and denominated literals.
//!
//! ## Why it is opt-in
//!
//! Running requires the .NET SDK + Neo-Express (`neoxp`) plus a pre-built
//! `neo-solc` release binary — none of which are available in a default
//! `cargo test` invocation. The whole file is gated behind
//! `#![cfg(feature = "neoxp-diff")]` and every test is `#[ignore]`, so:
//!
//!   - `cargo test`                                   → file is compiled out
//!   - `cargo test --features neoxp-diff`             → compiled, tests skipped
//!   - `cargo test --features neoxp-diff -- --ignored`→ compiled + RUN (CI only)
//!
//! The dedicated `neoxp-diff` CI job (`ci.yml`) installs dotnet + Neo.Express,
//! builds `neo-solc`, and runs the ignored tests.

#![cfg(feature = "neoxp-diff")]

use neo_devpack_solidity::cli::compile_contracts;
use neo_devpack_solidity::runtime::types::StackItem;
use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

/// The differential Solidity contract. All methods are `pure` and return a
/// single `uint256`, so both the simulator and the real node surface the
/// result as a bare integer (no ABI-decoded tuple wrapper). Methods are
/// intentionally chosen to cover opcodes NOT in the smoke suite.
const DIFF_SOURCE: &str = r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;
library Comparators {
    function lt(uint256 a, uint256 b) internal pure returns (bool) { return a < b; }
}
library Bytes {
    function classify(uint256) internal pure returns (uint256) { return 1; }
    function classify(bytes memory value) internal pure returns (uint256) { return value.length; }
}
contract DiffTest {
    using Bytes for bytes;
    function library_overloads() public pure returns (uint256) {
        bytes memory x = hex"abcd";
        return Bytes.classify(x) * 10 + x.classify();
    }
    function compare(function(uint256, uint256) internal pure returns (bool) cmp, uint256 a, uint256 b)
        internal pure returns (uint256) { return cmp(a, b) ? 1 : 0; }
    function library_pointer(uint256 a, uint256 b) public pure returns (uint256) {
        return compare(Comparators.lt, a, b);
    }
    function unit_scale() public pure returns (uint256) {
        return 1e-3 ether + .5 gwei + 1e-1 minutes;
    }
    function pow_test(uint256 base, uint256 exp) public pure returns (uint256) {
        return base ** exp;
    }
    function xor_test(uint256 a, uint256 b) public pure returns (uint256) {
        return a ^ b;
    }
    function shl_test(uint256 a, uint8 n) public pure returns (uint256) {
        return a << n;
    }
    function nested_mod(uint256 a, uint256 b, uint256 c) public pure returns (uint256) {
        return (a + b) % c;
    }
    function bitwise_complex(uint256 a, uint256 b) public pure returns (uint256) {
        return (a & b) | (a ^ b);
    }
    function fn_div(uint256 a, uint256 b) public pure returns (uint256) {
        return a / b;
    }
    // ---- Wide-value probes (large but < 2^255, so representable) ----
    function pow_wide() public pure returns (uint256) { return uint256(3) ** 100; }
    function mul_wide() public pure returns (uint256) {
        return (uint256(1) << 100) * (uint256(3) << 100);
    }
}"#;

/// One differential probe: invoke `method` with `args` and expect `expected`.
/// Values fit comfortably in `i64` so they round-trip through both the
/// simulator's `StackItem::Integer` and neoxp's JSON integer arguments. The
/// `expected` is a `BigUint` so boundary probes (values ≥ 2^255) can express
/// the full uint256 range.
struct Case {
    method: &'static str,
    args: &'static [i64],
    expected: BigUint,
}

/// Build the probe set at runtime (`BigUint` is not const-constructible).
/// `&[...]` arg literals get static-promoted, satisfying `&'static [i64]`.
fn cases() -> Vec<Case> {
    vec![
        Case {
            method: "library_overloads",
            args: &[],
            expected: BigUint::from(22u8),
        },
        Case {
            method: "library_pointer",
            args: &[3, 7],
            expected: BigUint::from(1u8),
        },
        Case {
            method: "library_pointer",
            args: &[7, 3],
            expected: BigUint::from(0u8),
        },
        Case {
            method: "unit_scale",
            args: &[],
            expected: BigUint::from(1_000_000_500_000_006u64),
        },
        // POW (base ** exp)
        Case {
            method: "pow_test",
            args: &[2, 10],
            expected: BigUint::from(1024u64),
        },
        Case {
            method: "pow_test",
            args: &[3, 4],
            expected: BigUint::from(81u64),
        },
        // XOR (a ^ b)
        Case {
            method: "xor_test",
            args: &[0xFF, 0x0F],
            expected: BigUint::from(0xF0u64),
        },
        Case {
            method: "xor_test",
            args: &[0xAA, 0x55],
            expected: BigUint::from(0xFFu64),
        },
        // SHL (a << n)
        Case {
            method: "shl_test",
            args: &[1, 8],
            expected: BigUint::from(256u64),
        },
        Case {
            method: "shl_test",
            args: &[7, 3],
            expected: BigUint::from(56u64),
        },
        // Nested arithmetic + MOD ((a + b) % c)
        Case {
            method: "nested_mod",
            args: &[100, 23, 50],
            expected: BigUint::from(23u64),
        },
        Case {
            method: "nested_mod",
            args: &[10, 20, 7],
            expected: BigUint::from(2u64),
        },
        // Complex bitwise ((a & b) | (a ^ b)) == (a | b)
        Case {
            method: "bitwise_complex",
            args: &[0xF0, 0x3C],
            expected: BigUint::from(0xFCu64),
        },
        Case {
            method: "bitwise_complex",
            args: &[0xAA, 0x0F],
            expected: BigUint::from(0xAFu64),
        },
        // DIV (a / b)
        Case {
            method: "fn_div",
            args: &[100, 7],
            expected: BigUint::from(14u64),
        },
        Case {
            method: "fn_div",
            args: &[255, 16],
            expected: BigUint::from(15u64),
        },
        // ---- Wide-value probes (large but < 2^255, so representable) ----
        // These exercise the multi-limb / BigInt code paths for values well
        // beyond i64 but still inside the signed-32-byte range, catching
        // truncation / encoding divergences a small-value probe can't see.
        // Values >= 2^255 ([2^255, 2^256-1]) are a KNOWN representation
        // limitation — they need a 33-byte signed form NeoVM rejects, and the
        // compiler emits a validation warning for them — so they are
        // intentionally excluded here (the harness would FAULT on both sides
        // only if the simulator were also strict; today the simulator is
        // lenient, so such probes surface as simulator/node divergences that
        // track the open [2^255, 2^256-1] lowering gap, not new regressions).
        Case {
            method: "pow_wide",
            args: &[],
            expected: BigUint::from(3u8).pow(100u32),
        },
        Case {
            method: "mul_wide",
            args: &[],
            expected: (BigUint::from(1u8) << 100u32) * (BigUint::from(3u8) << 100u32),
        },
    ]
}

// ---------------------------------------------------------------------------
// Binary resolvers
// ---------------------------------------------------------------------------

/// Locate the `neo-solc` release binary. Prefers `$NEO_SOLC`, then the
/// workspace `target/release` / `target/debug` dirs. Panics with a actionable
/// message if absent — the harness is `#[ignore]` and only runs in CI where
/// the binary is pre-built (`cargo build --release`).
fn resolve_neo_solc() -> PathBuf {
    if let Ok(p) = std::env::var("NEO_SOLC") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return path;
        }
    }
    let target = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    for sub in ["release", "debug"] {
        let cand = target
            .join(sub)
            .join(format!("neo-solc{}", std::env::consts::EXE_SUFFIX));
        if cand.is_file() {
            return cand;
        }
    }
    panic!(
        "neo-solc binary not found. Build it first with `cargo build --release` \
         or point the NEO_SOLC env var at it."
    )
}

/// Locate the `neoxp` CLI. Mirrors `examples/test_neoxp_encoding_smoke.sh`:
/// `$NEOXP` → workspace `build/dotnet-tools/neoxp` → `PATH`.
fn resolve_neoxp() -> PathBuf {
    if let Ok(p) = std::env::var("NEOXP") {
        let path = PathBuf::from(p);
        if path.is_file() {
            return path;
        }
    }
    let vendored = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("build/dotnet-tools/neoxp");
    if vendored.is_file() {
        return vendored;
    }
    // Fall back to PATH; `which` is resolved by the OS when the arg has no `/`.
    PathBuf::from("neoxp")
}

// ---------------------------------------------------------------------------
// Simulator side (embedded NeoRuntime)
// ---------------------------------------------------------------------------

/// Run `method(args)` under the in-tree simulator and return the result as a
/// `BigUint`. The single-`uint256` return surfaces as minimum-width
/// little-endian bytes (see `differential_abi_encode_uint256_single`), so we
/// decode with `BigUint::from_bytes_le`.
fn run_in_simulator(
    bytecode: &[u8],
    tokens: &[neo_devpack_solidity::neo::MethodToken],
    manifest: &Value,
    method: &str,
    args: &[i64],
) -> BigUint {
    let mut rt = NeoRuntime::new(RuntimeConfig::default())
        .expect("NeoRuntime::new failed in differential harness");
    let stack_args: Vec<StackItem> = args.iter().map(|v| StackItem::Integer(*v)).collect();
    let r = rt
        .call_method(bytecode, tokens, manifest, method, &stack_args)
        .unwrap_or_else(|e| panic!("simulator call_method({method}) errored: {e:?}"));
    assert!(
        r.success,
        "simulator {method}({args:?}) faulted: {}",
        r.exception
            .as_ref()
            .map(|e| e.message.as_str())
            .unwrap_or("(no exception detail)")
    );
    BigUint::from_bytes_le(&r.return_data)
}

// ---------------------------------------------------------------------------
// Real-node side (Neo-Express)
// ---------------------------------------------------------------------------

/// A live Neo-Express chain with the `DiffTest` contract already deployed.
/// Dropping it cleans up the on-disk chain + neoxp home.
struct NeoxpEnv {
    // `home`/`work` tempdirs are kept alive for the struct's lifetime; their
    // paths are cached as plain `PathBuf` so subprocess spawns can borrow them
    // without holding a borrow on the `TempDir`.
    _home: TempDir,
    _work: TempDir,
    home: PathBuf,
    neoxp: PathBuf,
    chain: PathBuf,
    contract_hash: String,
}

impl NeoxpEnv {
    /// Stand up a fresh chain and deploy the compiled `.nef`. Reproduces the
    /// exact `neoxp` command sequence from
    /// `examples/test_neoxp_encoding_smoke.sh`:
    ///
    /// ```text
    /// neoxp create -f -o <chain>
    /// neoxp transfer -i <chain> 100 GAS genesis node1
    /// neoxp contract hash  -i <chain> <nef> node1
    /// neoxp contract deploy -i <chain> <nef> node1
    /// ```
    ///
    /// `HOME` is redirected into a throwaway dir because neoxp stashes
    /// per-user state there (same trick the smoke script uses).
    fn deploy(nef_path: &Path) -> NeoxpEnv {
        let home = tempfile::tempdir().expect("neoxp home tempdir");
        let home_path = home.path().to_path_buf();
        let work = tempfile::tempdir().expect("neoxp work tempdir");
        let neoxp = resolve_neoxp();
        let chain = work.path().join("chain.neo-express");

        // 1. Create a fresh single-blockchain node config.
        Self::run(
            &neoxp,
            home.path(),
            &["create", "-f", "-o", chain_str(&chain)],
        );

        // 2. Fund the deployer account so deploy + invoke have GAS.
        Self::run(
            &neoxp,
            home.path(),
            &[
                "transfer",
                "-i",
                chain_str(&chain),
                "1000",
                "GAS",
                "genesis",
                "node1",
            ],
        );

        // 3. Compute the contract hash from the .nef BEFORE deploy (neoxp
        //    derives the hash deterministically from the script bytes).
        let hash_out = Self::run(
            &neoxp,
            home.path(),
            &[
                "contract",
                "hash",
                "-i",
                chain_str(&chain),
                nef_str(nef_path),
                "node1",
            ],
        );
        let contract_hash = hash_out.trim().replace('\r', "");
        assert!(
            !contract_hash.is_empty(),
            "neoxp contract hash returned empty output"
        );

        // 4. Deploy.
        Self::run(
            &neoxp,
            home.path(),
            &[
                "contract",
                "deploy",
                "-i",
                chain_str(&chain),
                nef_str(nef_path),
                "node1",
            ],
        );

        NeoxpEnv {
            _home: home,
            _work: work,
            home: home_path,
            neoxp,
            chain,
            contract_hash,
        }
    }

    /// Deploy a second contract to the same private chain and direct the
    /// next invocations to it. Keep the existing contract accessible as a peer.
    fn deploy_peer(&mut self, nef: &Path) {
        self.deploy_peer_with_data(nef, None);
    }

    fn deploy_peer_with_data(&mut self, nef: &Path, data: Option<&str>) {
        let chain = chain_str(&self.chain);
        self.contract_hash = Self::run(
            &self.neoxp,
            &self.home,
            &["contract", "hash", "-i", chain, nef_str(nef), "node1"],
        )
        .trim()
        .to_owned();
        let mut args = vec!["contract", "deploy", "-i", chain];
        if let Some(data) = data {
            args.extend(["-d", data]);
        }
        args.extend([nef_str(nef), "node1"]);
        Self::run(&self.neoxp, &self.home, &args);
    }

    /// Invoke `method(args)` on the deployed contract via
    /// `neoxp contract invoke -r -j` and return the integer result.
    /// Mirrors the smoke script's invoke JSON + result parsing
    /// (`.state` == HALT, `.stack[0].value` == decimal string).
    fn invoke(&self, method: &str, args: &[i64]) -> BigUint {
        let value = self.invoke_value(method, args);
        BigUint::parse_bytes(value.as_bytes(), 10)
            .unwrap_or_else(|| panic!("neoxp {method} value `{value}` is not a decimal integer"))
    }

    fn invoke_value(&self, method: &str, args: &[i64]) -> String {
        self.invoke_json(method, json!(args))
    }

    fn write_invocation(&self, method: &str, args: &Value) -> PathBuf {
        let invoke = json!({
            "contract": self.contract_hash,
            "operation": method,
            "args": args,
        });
        let invoke_path = self
            .chain
            .with_file_name(format!("{method}.neo-invoke.json"));
        fs::write(&invoke_path, invoke.to_string()).expect("write invoke json");
        invoke_path
    }

    /// Commit the transaction and inspect the application log, including
    /// manifest-validated notifications. A successful submission alone
    /// says nothing about the execution state.
    fn submit(&self, method: &str, args: Value) -> Vec<Value> {
        let path = self.write_invocation(method, &args);
        let chain = chain_str(&self.chain);
        let receipt = Self::run(
            &self.neoxp,
            &self.home,
            &[
                "contract",
                "invoke",
                "-i",
                chain,
                path.to_str().unwrap(),
                "node1",
            ],
        );
        let tx = receipt
            .split_whitespace()
            .find(|part| part.starts_with("0x") && part.len() == 66)
            .unwrap_or_else(|| panic!("no transaction hash: {receipt}"));
        let report = Self::run(
            &self.neoxp,
            &self.home,
            &["show", "transaction", "-i", chain, tx],
        );
        let report: Value = serde_json::from_str(&report).expect("transaction report");
        let exec = &report["application-log"]["executions"][0];
        assert_eq!(exec["vmstate"], "HALT", "{method}: {exec}");
        exec["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|ev| ev["contract"] == self.contract_hash)
            .cloned()
            .collect()
    }

    fn invoke_result(&self, method: &str, args: &Value) -> Value {
        let invoke_path = self.write_invocation(method, args);

        let out = Self::run(
            &self.neoxp,
            &self.home,
            &[
                "contract",
                "invoke",
                "-r",
                "-j",
                "-i",
                chain_str(&self.chain),
                invoke_path.to_str().unwrap(),
                "node1",
            ],
        );

        serde_json::from_str(out.trim())
            .unwrap_or_else(|e| panic!("neoxp invoke({method}) returned non-JSON: {e}\nraw: {out}"))
    }

    fn invoke_json(&self, method: &str, args: Value) -> String {
        let v = self.invoke_result(method, &args);
        let state = v["state"].as_str().unwrap_or("");
        assert_eq!(
            state, "HALT",
            "neoxp {method}({args:?}) did not HALT (state={state}); full: {v}"
        );
        v["stack"][0]["value"]
            .as_str()
            .unwrap_or_else(|| panic!("neoxp {method} result has no stack[0].value: {v}"))
            .to_owned()
    }

    /// Run `neoxp` with `HOME` redirected and return stdout. Panics on
    /// non-zero exit, printing combined stdout+stderr for diagnosis.
    fn run(bin: &Path, home: &Path, args: &[&str]) -> String {
        let output = Command::new(bin)
            .args(args)
            .env("HOME", home)
            .output()
            .unwrap_or_else(|e| panic!("failed to spawn neoxp {args:?}: {e}"));
        if !output.status.success() {
            panic!(
                "neoxp {args:?} exited {:?}\nstdout:\n{}\nstderr:\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

fn chain_str(chain: &Path) -> &str {
    chain.to_str().expect("chain path is not valid UTF-8")
}

fn nef_str(nef: &Path) -> &str {
    nef.to_str().expect("nef path is not valid UTF-8")
}

/// Independent arbitrary-precision evaluation of the source's field
/// arithmetic gives these three values. Use array arguments on a real node
/// to exercise both input words, nested mulmod, and the high bit.
#[test]
#[ignore = "requires neo-solc and neoxp"]
fn poseidon_fixed_array_on_neoxp() {
    let work = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/famous-contracts/samples/zkp/PoseidonT3.sol");
    let prefix = work.path().join("PoseidonT3");
    let status = Command::new(resolve_neo_solc())
        .arg(source)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .status()
        .unwrap();
    assert!(status.success());
    let nef = prefix.with_extension("nef");
    assert!(
        fs::metadata(&nef).unwrap().len() < 65536,
        "wide arithmetic must be shared"
    );
    let node = NeoxpEnv::deploy(&nef);
    for (inputs, expected) in [
        (
            [1, 2],
            "7853200120776062878684798364095072458815029376092732009249414926327459813530",
        ),
        (
            [0, 0],
            "14744269619966411208579211824598458697587494354926760081771325075741142829156",
        ),
        (
            [33, 450],
            "3491189112807565141237950623207719952790613318316247801000511256355500443434",
        ),
    ] {
        assert_eq!(node.invoke_json("hash", json!([inputs])), expected);
    }
}

/// Exercise unchanged npm sources through ordinary Solidity imports. Use the
/// same optional node_modules root as tests/famous_contracts_compile.rs.
#[test]
#[ignore = "requires Neo-Express and NEO_SOL_OZ_INSTALL_DIR with OpenZeppelin"]
fn openzeppelin_imports_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(modules) = std::env::var_os("NEO_SOL_OZ_INSTALL_DIR") else {
        eprintln!("skip OpenZeppelin smoke test: NEO_SOL_OZ_INSTALL_DIR is unset");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let compile = |name: &str, source: &str| {
        let path = work.path().join(format!("{name}.sol"));
        fs::write(&path, source).unwrap();
        let status = Command::new(resolve_neo_solc())
            .arg(path)
            .arg("-I")
            .arg(&modules)
            .args(["-O2", "-o"])
            .arg(work.path().join(name))
            .status()
            .unwrap();
        assert!(status.success(), "could not compile {name}");
    };
    compile(
        "UseMath",
        r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";
contract UseMath {
    using Math for uint256;
    function mean(uint256 a, uint256 b) external pure returns (uint256) { return a.average(b); }
    function rounds(uint256 a, uint256 b) external pure returns (uint256) { return Math.ceilDiv(a,b); }
    function larger(uint256 a, uint256 b) external pure returns (uint256) { return Math.max(a,b); }
}"#,
    );
    let math = NeoxpEnv::deploy(&work.path().join("UseMath.nef"));
    assert_eq!(math.invoke("mean", &[5, 10]), BigUint::from(7u8));
    assert_eq!(math.invoke("rounds", &[20, 3]), BigUint::from(7u8));
    assert_eq!(math.invoke("larger", &[17, 8]), BigUint::from(17u8));
    compile(
        "Items",
        r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {ERC1155} from "@openzeppelin/contracts/token/ERC1155/ERC1155.sol";
contract Items is ERC1155 {
    constructor() ERC1155("ipfs://items/{id}") {}
    function emptyBalance() external view returns(uint256) { return balanceOf(address(1), 9); }
}"#,
    );
    let items = NeoxpEnv::deploy(&work.path().join("Items-Items.nef"));
    assert_eq!(items.invoke("emptyBalance", &[]), BigUint::from(0u8));
    assert_eq!(
        STANDARD.decode(items.invoke_value("uri", &[9])).unwrap(),
        b"ipfs://items/{id}"
    );

    // Exercise complete state transitions in one invocation, including
    // read-back from the actual NeoVM storage keys.
    // These expected values are shared with the Solidity EVM reference run.
    let cases: std::collections::BTreeMap<String, u64> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/evm_cases.json")).unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/solidity_compat");
    let checkpoints =
        Path::new(&modules).join("@openzeppelin/contracts/utils/structs/Checkpoints.sol");
    let has_wide = fs::read_to_string(checkpoints)
        .unwrap()
        .contains("struct Trace256");
    let has_calldata = fs::read_to_string(
        Path::new(&modules).join("@openzeppelin/contracts/utils/cryptography/SignatureChecker.sol"),
    )
    .unwrap()
    .contains("function isValidERC1271SignatureNowCalldata(");
    let has_decode =
        fs::read_to_string(Path::new(&modules).join("@openzeppelin/contracts/utils/Base64.sol"))
            .unwrap()
            .contains("function decode(");
    let forwarding = Path::new(&modules)
        .join("@openzeppelin/contracts/utils/LowLevelCall.sol")
        .exists();
    for (name, expected) in cases {
        if (name == "DecodedText" && !has_decode)
            || (name == "ForwardCalls" && !forwarding)
            || (name == "WideHistory" && !has_wide)
            || (name == "SignatureCalldata" && !has_calldata)
        {
            continue;
        }
        let source = fs::read_to_string(fixtures.join(format!("{name}.sol"))).unwrap();
        compile(&name, &source);
        let artifact = if name == "Coins" {
            "Coins-Coins"
        } else {
            &name
        };
        let mut chain = NeoxpEnv::deploy(&work.path().join(format!("{artifact}.nef")));
        assert_eq!(chain.invoke("run", &[]), BigUint::from(expected), "{name}");
        if name == "BaseText" {
            let plain = "Solidity Neo N3 ".repeat(33);
            let encoded = STANDARD
                .decode(chain.invoke_json("pack", json!([plain])))
                .unwrap();
            assert_eq!(encoded, STANDARD.encode(plain).as_bytes());
        }
        if name == "DecodedText" {
            let data: Vec<u8> = (0..=255).cycle().take(513).collect();
            let decoded = chain.invoke_json("unpack", json!([STANDARD.encode(&data)]));
            assert_eq!(STANDARD.decode(decoded).unwrap(), data);
            for bad in ["Zg*=", "Zg ="] {
                let result = chain.invoke_result("unpack", &json!([bad]));
                assert_eq!(result["state"], "FAULT", "{bad:?}: {result}");
            }
        }
        let (client, result) = match name.as_str() {
            "SignatureProbe" => ("SignatureClient", 1271u32),
            "Coins" => ("TokenClient", 2309u32),
            _ => continue,
        };
        let caller = fs::read_to_string(fixtures.join(format!("{client}.sol")))
            .unwrap()
            .replace(
                "0x1111111111111111111111111111111111111111",
                &chain.contract_hash,
            );
        compile(client, &caller);
        chain.deploy_peer(&work.path().join(format!("{client}.nef")));
        assert_eq!(chain.invoke("run", &[]), BigUint::from(result), "{client}");
    }
    // Use a non-default asset precision so a skipped metadata call
    // cannot pass by returning the vault's fallback value of 18.
    for (asset, decimals) in [("DecimalsAsset", 6u32), ("FallbackAsset", 18u32)] {
        let source = fs::read_to_string(fixtures.join(format!("{asset}.sol"))).unwrap();
        compile(asset, &source);
        let mut chain = NeoxpEnv::deploy(&work.path().join(format!("{asset}.nef")));
        let vault = include_str!("fixtures/solidity_compat/VaultCheck.sol").replace(
            "0x1111111111111111111111111111111111111111",
            &chain.contract_hash,
        );
        compile("VaultCheck", &vault);
        chain.deploy_peer(&work.path().join("VaultCheck-VaultCheck.nef"));
        assert_eq!(chain.invoke("run", &[]), BigUint::from(decimals), "{asset}");
    }
    for (name, source, artifact, expected) in [
        (
            "Maps",
            include_str!("fixtures/solidity_compat/Maps.sol"),
            "Maps.nef",
            0u64,
        ),
        (
            "Temporary",
            include_str!("fixtures/solidity_compat/Temporary.sol"),
            "Temporary-Temporary.nef",
            6u64,
        ),
        (
            "Cards",
            include_str!("fixtures/solidity_compat/Cards.sol"),
            "Cards-Cards.nef",
            77u64,
        ),
        (
            "Many",
            include_str!("fixtures/solidity_compat/Many.sol"),
            "Many-Many.nef",
            30u64,
        ),
        (
            "Space",
            include_str!("fixtures/solidity_compat/Space.sol"),
            "Space.nef",
            73691u64,
        ),
        (
            "Roles",
            include_str!("fixtures/solidity_compat/Roles.sol"),
            "Roles-Roles.nef",
            11u64,
        ),
        (
            "Slots",
            include_str!("fixtures/solidity_compat/Slots.sol"),
            "Slots.nef",
            79u64,
        ),
        (
            "Ephemeral",
            include_str!("fixtures/solidity_compat/Ephemeral.sol"),
            "Ephemeral.nef",
            654u64,
        ),
        (
            "Digits",
            include_str!("fixtures/solidity_compat/Digits.sol"),
            "Digits.nef",
            9876543210u64,
        ),
        (
            "Order",
            include_str!("fixtures/solidity_compat/Order.sol"),
            "Order.nef",
            85422u64,
        ),
        (
            "Setup",
            include_str!("fixtures/solidity_compat/Setup.sol"),
            "Setup-Setup.nef",
            23u64,
        ),
        (
            "Hashes",
            include_str!("fixtures/solidity_compat/Hashes.sol"),
            "Hashes.nef",
            712u64,
        ),
        (
            "Snapshot",
            include_str!("fixtures/solidity_compat/Snapshot.sol"),
            "Snapshot.nef",
            4293u64,
        ),
        (
            "Sets",
            include_str!("fixtures/solidity_compat/Sets.sol"),
            "Sets.nef",
            0u64,
        ),
    ] {
        compile(name, source);
        let chain = NeoxpEnv::deploy(&work.path().join(artifact));
        assert_eq!(chain.invoke("run", &[]), BigUint::from(expected), "{name}");
    }
}

// ---------------------------------------------------------------------------
// The differential test
// ---------------------------------------------------------------------------

/// For every case: run the compiled bytecode in the simulator AND on a real
/// Neo-Express node, then assert both agree with the Rust-computed expected
/// value. A divergence here means the compiler emitted bytecode that the
/// in-tree simulator and a real Neo N3 node evaluate differently — exactly
/// the audit gap this harness exists to close.
#[test]
#[ignore = "requires dotnet + Neo.Express; run with --ignored under the neoxp-diff feature"]
fn differential_simulator_matches_real_node() {
    // --- Compile once via the shipped binary (produces the .nef the real
    //     node will run), and once via the Rust API (gives the in-memory
    //     artifacts the simulator needs). Both compile the same source. ---
    let neo_solc = resolve_neo_solc();

    let work = tempfile::tempdir().expect("compile work tempdir");
    let sol_path = work.path().join("DiffTest.sol");
    fs::write(&sol_path, DIFF_SOURCE).expect("write DiffTest.sol");

    let out_prefix = work.path().join("DiffTest");
    let status = Command::new(&neo_solc)
        .arg(&sol_path)
        .arg("-o")
        .arg(&out_prefix)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn neo-solc: {e}"));
    assert!(status.success(), "neo-solc failed to compile DiffTest.sol");

    let nef_path = work.path().join("DiffTest.nef");
    let manifest_path = work.path().join("DiffTest.manifest.json");
    assert!(
        nef_path.is_file(),
        "neo-solc did not emit {}",
        nef_path.display()
    );
    assert!(
        manifest_path.is_file(),
        "neo-solc did not emit {}",
        manifest_path.display()
    );

    // In-memory artifacts for the simulator side.
    let arts =
        compile_contracts(DIFF_SOURCE, false, 2).expect("compile_contracts(DiffTest) failed");
    let art = &arts[0];

    // --- Stand up the real node + deploy once for all cases. ---
    let env = NeoxpEnv::deploy(&nef_path);

    for case in cases() {
        let sim = run_in_simulator(
            &art.bytecode,
            &art.tokens,
            &art.manifest,
            case.method,
            case.args,
        );
        let node = env.invoke(case.method, case.args);

        assert_eq!(
            sim, node,
            "DIVERGENCE for {}({:?}): simulator={} node={}",
            case.method, case.args, sim, node
        );
        assert_eq!(
            sim, case.expected,
            "WRONG RESULT for {}({:?}): got {} expected {} \
             (simulator and node agree but both disagree with the oracle — \
             likely a bad test fixture, not a compiler bug)",
            case.method, case.args, sim, case.expected
        );
    }
}

/// Compare the original Solidity versions with independent NeoVM invocations.
#[test]
#[ignore = "requires neo-solc and neoxp"]
fn version_arithmetic_on_neoxp() {
    let cases: std::collections::BTreeMap<String, std::collections::BTreeMap<String, Option<u64>>> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/version_cases.json")).unwrap();
    let body = include_str!("fixtures/solidity_compat/VersionMath.sol");
    let work = tempfile::tempdir().unwrap();
    let path = work.path().join("VersionMath.sol");
    let prefix = work.path().join("VersionMath");
    for (version, methods) in cases {
        fs::write(&path, format!("pragma solidity {version};\n{body}")).unwrap();
        let status = Command::new(resolve_neo_solc())
            .arg(&path)
            .args(["-O2", "-o"])
            .arg(&prefix)
            .status()
            .unwrap();
        assert!(status.success(), "{version}");
        let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
        for (name, expected) in methods {
            let v = node.invoke_result(&name, &json!([]));
            if let Some(n) = expected {
                assert_eq!(v["state"], "HALT", "{version} {name}: {v}");
                assert_eq!(
                    v["stack"][0]["value"],
                    n.to_string(),
                    "{version} {name}: {v}"
                );
            } else {
                assert_eq!(v["state"], "FAULT", "{version} {name}: {v}");
            }
            eprintln!("{version} {name} {}", v["state"]);
        }
    }
}

/// Compile the vendored files verbatim. Dummy contract addresses are
/// sufficient for initialization and getters, not for external calls.
#[test]
#[ignore = "requires neo-solc and neoxp"]
fn legacy_samples_on_neoxp() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("third_party/famous-contracts/samples");
    let work = tempfile::tempdir().unwrap();
    let a = "0x1111111111111111111111111111111111111111";
    let b = "0x2222222222222222222222222222222222222222";
    let mut node: Option<NeoxpEnv> = None;
    for (file, data, method, expected) in [
        ("defi/WETH9", json!([]), "decimals", Some(18u32)),
        ("defi/UniswapV2ERC20", json!([]), "decimals", Some(18)),
        ("infra-dao/Multicall3", json!([]), "getBlockNumber", None),
        ("defi/Dai", json!([123]), "decimals", Some(18)),
        (
            "defi/ConstantProductAMM",
            json!([a, b]),
            "MINIMUM_LIQUIDITY",
            Some(1000),
        ),
        (
            "gamefi/TokenVesting",
            json!([a, 4000000000u64, 5, 10, true]),
            "duration",
            Some(10),
        ),
        (
            "gamefi/MasterChef",
            json!([a, b, 100, 50, 1000]),
            "sushiPerBlock",
            Some(100),
        ),
        (
            "zkp/MerkleTreeWithHistory",
            json!([3, a]),
            "levels",
            Some(3),
        ),
        (
            "zkp/ETHTornado",
            json!([a, b, 123, 3]),
            "denomination",
            Some(123),
        ),
    ] {
        let name = file.rsplit('/').next().unwrap();
        let prefix = work.path().join(name);
        let compiled = Command::new(resolve_neo_solc())
            .arg(root.join(file).with_extension("sol"))
            .args(["-O2", "-o"])
            .arg(&prefix)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&compiled.stderr);
        assert!(
            compiled.status.success() && err.contains("W_LEGACY_SOLIDITY"),
            "{name}: {err}"
        );
        assert!(
            !err.contains("assembly block compiled as no-op"),
            "{name}: {err}"
        );
        let mut nef = prefix.with_extension("nef");
        if !nef.is_file() {
            nef = work.path().join(format!("{name}-{name}.nef"));
        }
        if let Some(chain) = node.as_mut() {
            let args = data.to_string();
            chain.deploy_peer_with_data(&nef, (args != "[]").then_some(args.as_str()));
        } else {
            node = Some(NeoxpEnv::deploy(&nef));
        }
        let value = node.as_ref().unwrap().invoke(method, &[]);
        if let Some(expected) = expected {
            assert_eq!(value, BigUint::from(expected), "{name}.{method}");
        } else {
            assert!(value > BigUint::from(0u32));
        }
        eprintln!("{name}.{method} = {value}");
    }
}

#[test]
#[ignore = "requires neo-solc and neoxp"]
fn erc721a_collection_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let work = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("third_party/famous-contracts/samples/nft/ERC721A.sol");
    let prefix = work.path().join("nft");
    let compiled = Command::new(resolve_neo_solc())
        .arg(source)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&compiled.stderr);
    assert!(
        compiled.status.success() && !err.contains("assembly block compiled as no-op"),
        "{err}"
    );
    let node = NeoxpEnv::deploy(&work.path().join("nft-ERC721ACollection.nef"));
    let owner = node.invoke_value("owner", &[]);
    let target = json!({"type":"Hash160","value":format!("0x{}","22".repeat(20))});
    let operator = json!({"type":"Hash160","value":format!("0x{}","ee".repeat(20))});
    let minted = node.submit("mint", json!([3]));
    assert_eq!(minted.len(), 3);
    for (idx, event) in minted.iter().enumerate() {
        assert_eq!(event["eventname"], "Transfer");
        let state = &event["state"]["value"];
        assert_eq!(state[0]["type"], "Any");
        assert_eq!(state[1]["value"], owner);
        assert_eq!(state[2]["value"], (idx + 1).to_string());
    }
    assert_eq!(node.invoke_value("totalSupply", &[]), "3");
    assert_eq!(node.invoke_json("balanceOf", json!(["@node1"])), "3");
    assert_eq!(node.invoke_value("ownerOf", &[2]), owner);
    let zero = STANDARD.encode([0u8; 20]);
    assert_eq!(node.invoke_value("getApproved", &[2]), zero);
    let approved = node.submit("approve", json!([operator, 2]));
    assert_eq!(approved.len(), 1);
    assert_eq!(approved[0]["eventname"], "Approval");
    assert_eq!(
        node.invoke_value("getApproved", &[2]),
        STANDARD.encode([0xeeu8; 20])
    );
    let moved = node.submit("transferFrom", json!(["@node1", target, 2]));
    assert_eq!(moved.len(), 1);
    assert_eq!(moved[0]["eventname"], "Transfer");
    let state = &moved[0]["state"]["value"];
    let to = STANDARD.encode([0x22u8; 20]);
    assert_eq!(state[0]["value"], owner);
    assert_eq!(state[1]["value"], to);
    assert_eq!(state[2]["value"], "2");
    assert_eq!(node.invoke_value("getApproved", &[2]), zero);
    assert_eq!(node.invoke_value("ownerOf", &[1]), owner);
    assert_eq!(node.invoke_value("ownerOf", &[2]), to);
    assert_eq!(node.invoke_value("ownerOf", &[3]), owner);
    assert_eq!(node.invoke_json("balanceOf", json!(["@node1"])), "2");
    assert_eq!(node.invoke_json("balanceOf", json!([target])), "1");
    assert_eq!(node.invoke_value("totalSupply", &[]), "3");
}

#[test]
#[ignore = "requires neo-solc and neoxp"]
fn assembly_logs_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha3::{Digest, Keccak256};
    let work = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/solidity_compat/AssemblyLogs.sol");
    let prefix = work.path().join("Events");
    let compiled = Command::new(resolve_neo_solc())
        .arg(source)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&compiled.stderr);
    assert!(
        compiled.status.success() && !err.contains("assembly block compiled as no-op"),
        "{err}"
    );
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    let logs = node.submit("run", json!([]));
    let word = |v| {
        let mut bytes = [0u8; 32];
        bytes[31] = v;
        STANDARD.encode(bytes)
    };
    let expected = [
        (
            "Ping",
            vec![
                STANDARD.encode(Keccak256::digest(b"Ping(uint256,uint256)")),
                word(7),
                word(123),
            ],
        ),
        (
            "_Log2",
            vec![
                word(11),
                STANDARD.encode([255u8; 32]),
                STANDARD.encode([0u8, 123]),
            ],
        ),
        ("Log0", vec![String::new()]),
        ("Log1", vec![word(5), String::new()]),
        (
            "Log4",
            vec![word(1), word(2), word(3), word(4), String::new()],
        ),
    ];
    assert_eq!(logs.len(), expected.len());
    for (log, (name, params)) in logs.iter().zip(expected) {
        assert_eq!(log["eventname"], name);
        let values = log["state"]["value"].as_array().unwrap();
        assert_eq!(values.len(), params.len());
        for (item, expected) in values.iter().zip(params) {
            assert_eq!(item["value"], expected, "{log}");
        }
    }
}

#[test]
#[ignore = "requires neo-solc and neoxp"]
fn yul_functions_on_neoxp() {
    let cases: std::collections::BTreeMap<String, u64> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/yul_cases.json")).unwrap();
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("YulFunctions");
    let status = Command::new(resolve_neo_solc())
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/solidity_compat/YulFunctions.sol"),
        )
        .args(["-O2", "-o"])
        .arg(&prefix)
        .status()
        .unwrap();
    assert!(status.success());
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    for (name, expected) in cases {
        assert_eq!(
            node.invoke_value(&name, &[]),
            expected.to_string(),
            "{name}"
        );
    }
}

#[test]
#[ignore = "requires Neo Express and NEO_SOL_OZ_INSTALL_DIR"]
fn calldata_views_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(modules) = std::env::var_os("NEO_SOL_OZ_INSTALL_DIR") else {
        eprintln!("skip OpenZeppelin calldata fixtures: missing install");
        return;
    };
    let cases: std::collections::BTreeMap<String, Vec<(String, String, Option<u64>)>> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/view_cases.json")).unwrap();
    let work = tempfile::tempdir().unwrap();
    let mut failures = Vec::new();
    for (name, methods) in cases {
        if name == "AuthView"
            && !Path::new(&modules)
                .join("@openzeppelin/contracts/utils/cryptography/WebAuthn.sol")
                .exists()
        {
            continue;
        }
        let prefix = work.path().join(&name);
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/solidity_compat")
            .join(format!("{name}.sol"));
        let output = Command::new(resolve_neo_solc())
            .arg(src)
            .arg("-I")
            .arg(&modules)
            .args(["-O2", "-o"])
            .arg(&prefix)
            .output()
            .unwrap();
        let messages = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && !messages.contains("compiled as no-op"),
            "{name}: {messages}"
        );
        let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
        for (i, (method, raw, expected)) in methods.iter().enumerate() {
            let data = STANDARD.encode(hex::decode(raw).unwrap());
            let v = node.invoke_result(method, &json!([{"type":"ByteArray","value":data}]));
            let ok = match expected {
                Some(n) => {
                    v["state"] == "HALT"
                        && v["stack"][0]["value"]
                            .as_str()
                            .and_then(|s| s.parse::<u64>().ok())
                            == Some(*n)
                }
                None => v["state"] == "FAULT",
            };
            eprintln!(
                "{name} {method} {i} {} {}",
                v["state"], v["stack"][0]["value"]
            );
            if !ok {
                failures.push(format!("{name} {method} {i} expected {expected:?}: {v}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "requires Neo Express and NEO_SOL_OZ_INSTALL_DIR"]
fn p256_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(modules) = std::env::var_os("NEO_SOL_OZ_INSTALL_DIR") else {
        eprintln!("skip OpenZeppelin P256 fixtures: missing install");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("P256Probe");
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/solidity_compat/P256Probe.sol");
    let output = Command::new(resolve_neo_solc())
        .arg(src)
        .arg("-I")
        .arg(&modules)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && !messages.contains("compiled as no-op"),
        "{messages}"
    );
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    type Vector = (String, Vec<String>, bool, bool, bool);
    let cases: Vec<Vector> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/p256_cases.json")).unwrap();
    let mut failures = Vec::new();
    for (name, words, raw, proper, on_curve) in cases {
        let args: Vec<_> = words
            .iter()
            .map(|w| json!({"type":"ByteArray","value":STANDARD.encode(hex::decode(w).unwrap())}))
            .collect();
        for method in ["raw", "direct", "onCurve", "nativeCheck", "verify"] {
            let mut params = args.clone();
            let expected = match method {
                "raw" => {
                    params.extend([json!(160), json!(32)]);
                    json!(if raw { "3201" } else { "99" })
                }
                "direct" => json!(if raw { "32" } else { "0" }),
                "onCurve" => {
                    params.drain(..3);
                    json!(on_curve)
                }
                _ => json!(proper),
            };
            let v = node.invoke_result(method, &json!(params));
            eprintln!("{name} {method}: {v}");
            if v["state"] != "HALT" || v["stack"][0]["value"] != expected {
                failures.push(format!("{name} {method} expected {expected}: {v}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
#[ignore = "requires Neo Express and OpenZeppelin with Blockhash.sol"]
fn block_history_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(modules) = std::env::var_os("NEO_SOL_OZ_INSTALL_DIR") else {
        return;
    };
    if !Path::new(&modules)
        .join("@openzeppelin/contracts/utils/Blockhash.sol")
        .is_file()
    {
        return;
    }
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("HistoryProbe");
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/solidity_compat/HistoryProbe.sol");
    let output = Command::new(resolve_neo_solc())
        .arg(src)
        .arg("-I")
        .arg(&modules)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && !messages.contains("compiled as no-op"),
        "{messages}"
    );
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    let chain = chain_str(&node.chain);
    let exec = |args: &[&str]| NeoxpEnv::run(&node.neoxp, &node.home, args);
    exec(&["fastfwd", "-i", chain, "8200"]);
    let height = node.invoke_value("height", &[]).parse::<i64>().unwrap();
    eprintln!("History height {height}");
    assert!(height >= 8200);
    let zero = STANDARD.encode([0u8; 32]);
    for distance in [-1, 0, 1, 256, 257, 8191, 8192] {
        let n = height - distance;
        let hash = if (1..=8191).contains(&distance) {
            let block = exec(&["show", "block", "-i", chain, &n.to_string()]);
            let obj: Value = serde_json::from_str(block.trim())
                .unwrap_or_else(|_| panic!("invalid block: {block}"));
            let mut bytes =
                hex::decode(obj["hash"].as_str().unwrap().trim_start_matches("0x")).unwrap();
            bytes.reverse();
            STANDARD.encode(bytes)
        } else {
            zero.clone()
        };
        for method in ["recent", "yulHash", "stored", "extended", "query"] {
            let expected = if distance > 256 && matches!(method, "recent" | "yulHash" | "stored") {
                &zero
            } else {
                &hash
            };
            let actual = node.invoke_value(method, &[n]);
            eprintln!("history {distance} {method} {actual}");
            assert_eq!(&actual, expected, "distance {distance} {method}");
        }
        if distance == 257 || distance == 8192 {
            let mut input = vec![0u8; 32];
            input[24..].copy_from_slice(&n.to_be_bytes());
            let data = |b: &[u8]| json!({"type":"ByteArray","value":STANDARD.encode(b)});
            let mut expected = vec![0x55; 32];
            let args = json!([data(&input), data(&expected), 13]);
            if distance == 257 {
                expected[..13].copy_from_slice(&STANDARD.decode(&hash).unwrap()[..13]);
            }
            assert_eq!(
                node.invoke_json("buffered", args),
                STANDARD.encode(expected)
            );
        }
        let expected = if (1..=8191).contains(&distance) {
            "3201"
        } else {
            "77"
        };
        assert_eq!(node.invoke_value("raw", &[n, 32]), expected);
    }
    assert_eq!(node.invoke_value("raw", &[height - 1, 31]), "77");
}

#[test]
#[ignore = "requires Neo Express"]
fn byte_precompiles_on_neoxp() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("ByteCalls");
    let src =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/solidity_compat/ByteCalls.sol");
    let output = Command::new(resolve_neo_solc())
        .arg(src)
        .args(["-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && !messages.contains("compiled as no-op"),
        "{messages}"
    );
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    let cases: Vec<(String, String, Value)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/byte_cases.json")).unwrap();
    for (method, input, expected) in cases {
        let data = STANDARD.encode(hex::decode(&input).unwrap());
        let response = node.invoke_result(&method, &json!([{"type":"ByteArray","value":data}]));
        let value = match expected {
            Value::String(hex) => STANDARD.encode(hex::decode(hex).unwrap()),
            Value::Number(n) => n.to_string(),
            _ => panic!("bad reference"),
        };
        eprintln!("ByteCalls {method} {} {response}", input.len() / 2);
        assert_eq!(response["state"], "HALT");
        assert_eq!(response["stack"][0]["value"], value, "{method} {input}");
    }
}

#[test]
#[ignore = "requires Neo Express"]
fn storage_books_on_neoxp() {
    let work = tempfile::tempdir().unwrap();
    let prefix = work.path().join("StorageBooks");
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/solidity_compat/StorageBooks.sol");
    let output = Command::new(resolve_neo_solc())
        .arg(src)
        .args(["--contract", "StorageBooks", "-O2", "-o"])
        .arg(&prefix)
        .output()
        .unwrap();
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success()
            && !messages.contains("compiled as no-op")
            && !messages.contains("treated as Any"),
        "{messages}"
    );
    let node = NeoxpEnv::deploy(&prefix.with_extension("nef"));
    let cases: Vec<(String, i64, i64)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/book_cases.json")).unwrap();
    for (method, arg, expected) in cases {
        let value = node.invoke_value(&method, &[arg]);
        eprintln!("StorageBooks {method} {arg} {value}");
        assert_eq!(value, expected.to_string());
        if method == "applyDelta" {
            node.submit(&method, json!([arg]));
        }
    }
}

fn check_transfer_words(node: &NeoxpEnv, name: &str) {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    let cases: Vec<(u64, u64, Option<String>)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/token_cases.json")).unwrap();
    let address = node.contract_hash.trim_start_matches("0x");
    for (amount, result, error) in cases {
        let input = json!([amount]);
        if name == "SafeWords" {
            assert_eq!(
                node.invoke_json("run", input),
                result.to_string(),
                "amount {amount}"
            );
        } else if let Some(payload) = error {
            assert_eq!(node.invoke_result("run", &input)["state"], "FAULT");
            let bytes = hex::decode(payload.replace("{address}", address)).unwrap();
            assert_eq!(
                node.invoke_json("wrapped", input),
                STANDARD.encode(bytes),
                "amount {amount}"
            );
        } else {
            assert_eq!(
                node.invoke_json("run", input),
                amount.to_string(),
                "amount {amount}"
            );
        }
    }
    if name == "CurrencyWords" {
        assert_eq!(node.invoke_value("pay", &[0]), "0");
        assert_eq!(node.invoke_result("pay", &json!([1]))["state"], "FAULT");
        // Neo Express transfer accepts a Base58Check account, not a hex hash.
        let mut account = vec![53];
        account.extend(hex::decode(address).unwrap().into_iter().rev());
        let checksum = Sha256::digest(Sha256::digest(&account));
        account.extend_from_slice(&checksum[..4]);
        let recipient = bs58::encode(account).into_string();
        NeoxpEnv::run(
            &node.neoxp,
            &node.home,
            &[
                "transfer",
                "-i",
                chain_str(&node.chain),
                "1",
                "GAS",
                "genesis",
                &recipient,
            ],
        );
        assert_eq!(node.invoke_value("sent", &[53]), "53");
    }
}

#[test]
#[ignore = "requires Neo Express and the pinned Aave, Safe and Uniswap sources"]
fn pinned_library_semantics_on_neoxp() {
    let Some(modules) = std::env::var_os("NEO_SOL_FAMOUS_INSTALL_DIR") else {
        eprintln!("skip pinned library probes: missing NEO_SOL_FAMOUS_INSTALL_DIR");
        return;
    };
    let work = tempfile::tempdir().unwrap();
    for name in [
        "DeploymentProbe",
        "CheckedTransfer",
        "CheckedEmptyTransfer",
        "LibraryScopes",
        "FieldWords",
        "TickWords",
        "HookWords",
        "NativeWords",
        "CurrencyWords",
        "SafeWords",
        "RouterWords",
        "SignedWords",
    ] {
        let prefix = work.path().join(name);
        let src = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/solidity_compat")
            .join(format!("{name}.sol"));
        let output = Command::new(resolve_neo_solc())
            .arg(src)
            .arg("-I")
            .arg(&modules)
            .arg("-I")
            .arg(Path::new(&modules).join("@uniswap/v4-core/lib"))
            .args(["--contract", name, "--callt", "-O2", "-o"])
            .arg(&prefix)
            .output()
            .unwrap();
        let messages = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success()
                && !messages.contains("compiled as no-op")
                && !messages.contains("runtime trap"),
            "{messages}"
        );
        let nef = prefix.with_extension("nef");
        let node = NeoxpEnv::deploy(&nef);
        let vectors = match name {
            "FieldWords" => Some(include_str!("fixtures/solidity_compat/field_cases.json")),
            "TickWords" => Some(include_str!("fixtures/solidity_compat/tick_cases.json")),
            "HookWords" => Some(include_str!("fixtures/solidity_compat/hook_cases.json")),
            _ => None,
        };
        if let Some(vectors) = vectors {
            let cases: Vec<(String, Value, String)> = serde_json::from_str(vectors).unwrap();
            for (method, args, expected) in cases {
                let raw = node.invoke_json(&method, args.clone());
                let mut word: num_bigint::BigInt = raw.parse().unwrap();
                if !expected.starts_with('-') && word.sign() == num_bigint::Sign::Minus {
                    word += num_bigint::BigInt::from(1u8) << 256usize;
                }
                assert_eq!(word.to_string(), expected, "{method}({args:?})");
            }
        } else if name == "NativeWords" {
            for (method, expected) in [("two", "12345"), ("three", "5"), ("four", "5")] {
                assert_eq!(node.invoke_value(method, &[]), expected, "{method}");
            }
        } else if name == "CurrencyWords" || name == "SafeWords" {
            check_transfer_words(&node, name);
        } else if name == "LibraryScopes" {
            let cases: Vec<(String, u64)> =
                serde_json::from_str(include_str!("fixtures/solidity_compat/scope_cases.json"))
                    .unwrap();
            for (method, expected) in cases {
                assert_eq!(
                    node.invoke_value(&method, &[]),
                    expected.to_string(),
                    "{method}"
                );
            }
        } else if name == "RouterWords" {
            use base64::{engine::general_purpose::STANDARD, Engine};
            let cases: Vec<(String, String, Option<u64>)> =
                serde_json::from_str(include_str!("fixtures/solidity_compat/router_cases.json"))
                    .unwrap();
            for (index, (method, bytes, expected)) in cases.into_iter().enumerate() {
                let data = STANDARD.encode(hex::decode(bytes).unwrap());
                let args = json!([{"type":"ByteArray","value":data}]);
                if let Some(number) = expected {
                    assert_eq!(
                        node.invoke_json(&method, args),
                        number.to_string(),
                        "{method} #{index}"
                    );
                } else {
                    let failure = node.invoke_result(&method, &args);
                    assert_eq!(failure["state"], "FAULT", "{method} #{index}: {failure}");
                    // Catch the raw revert payload in Solidity since the
                    // exception text can discard non-UTF8 selector bytes.
                    let catcher = if method == "tail" {
                        "caughtTail"
                    } else {
                        "caught"
                    };
                    assert_eq!(
                        node.invoke_json(catcher, args),
                        STANDARD.encode([0x3b, 0x99, 0xb5, 0x3d]),
                        "{method} #{index}"
                    );
                }
            }
        } else if name == "CheckedTransfer" {
            assert_eq!(node.invoke_value("run", &[3]), "703");
            for (amount, reason) in [(12, "GPv2: failed transfer"), (13, "rejected by token")] {
                let failure = node.invoke_result("run", &json!([amount]));
                assert_eq!(failure["state"], "FAULT", "{failure}");
                assert!(
                    failure["exception"].as_str().unwrap().contains(reason),
                    "{failure}"
                );
            }
        } else if name == "CheckedEmptyTransfer" {
            assert_eq!(node.invoke_value("run", &[5]), "5");
        } else if name == "DeploymentProbe" {
            let size = fs::metadata(&nef).unwrap().len();
            for (method, expected) in [
                ("calls", 2),
                ("initialSize", 0),
                ("initialLength", 0),
                ("ownSize", size),
                ("ownLength", size),
                ("missingSize", 0),
                ("missingLength", 0),
            ] {
                assert_eq!(
                    node.invoke_value(method, &[]),
                    expected.to_string(),
                    "{method}"
                );
            }
            let failure = node.invoke_result("initialize", &json!([]));
            assert_eq!(failure["state"], "FAULT", "{failure}");
            assert!(
                failure
                    .to_string()
                    .contains("Contract instance has already been initialized"),
                "{failure}"
            );
        } else {
            let cases: Vec<(String, Vec<i64>, String)> =
                serde_json::from_str(include_str!("fixtures/solidity_compat/signed_cases.json"))
                    .unwrap();
            for (method, args, expected) in cases {
                let value = node.invoke_value(&method, &args);
                assert_eq!(value, expected, "{method}({args:?})");
            }
        }
    }
}
