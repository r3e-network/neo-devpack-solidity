use neo_devpack_solidity::cli::compile_contracts;
use std::{fs, process::Command};

#[test]
fn compiler_deployment_is_opt_in_and_uses_exact_nef() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Demo.sol"),
        r#"
        pragma solidity ^0.8.24;
        contract Demo { uint public x; constructor(uint value) { x = value; } }
    "#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_neo-solc"))
            .current_dir(root)
            .args(["Demo.sol", "--nef-source", "Demo.sol", "-o", "Demo"])
            .args(args)
            .output()
            .unwrap()
    };
    for bad in [
        &["--format", "deploy"][..],
        &["--deploy-args", "[1]"],
        &["--format", "deploy", "--deploy-args", "[1,2]"],
        &["--format", "deploy", "--deploy-args", "not-json"],
    ] {
        assert!(!run(bad).status.success());
        assert!(!root.join("Demo.deploy.hex").exists());
    }
    assert!(run(&[]).status.success());
    assert!(!root.join("Demo.deploy.hex").exists());
    let image = fs::read(root.join("Demo.nef")).unwrap();
    let output = run(&["--format", "deploy", "--deploy-args", "[37]"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read(root.join("Demo.nef")).unwrap(), image);
    let script = hex::decode(fs::read(root.join("Demo.deploy.hex")).unwrap()).unwrap();
    assert!(script.windows(image.len()).any(|b| b == image));
}

#[test]
fn optimized_reachability_includes_function_pointers_and_removes_dead_cycles() {
    let src = r#"
    pragma solidity ^0.8.24;
    contract Pointer {
        function never(uint x) private pure returns(uint) { return other(x+1); }
        function other(uint x) private pure returns(uint) { return never(x); }
        function applyFn(function(uint) internal pure returns (uint) f, uint x)
            internal pure returns(uint) { return f(x); }
        function inc(uint x) private pure returns(uint) { return x+1; }
        function run() external pure returns(uint) { return applyFn(inc, 6); }
    }
    "#;
    for level in [0, 2, 3] {
        let art = compile_contracts(src, false, level).unwrap().remove(0);
        let names: Vec<_> = art
            .metadata
            .methods
            .iter()
            .map(|m| m.name.as_str())
            .collect();
        assert!(names.contains(&"inc") && names.contains(&"applyFn"));
        assert_eq!(names.contains(&"never"), level == 0);
        assert_eq!(names.contains(&"other"), level == 0);
        #[cfg(feature = "runtime")]
        {
            use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = rt
                .call_method(&art.bytecode, &art.tokens, &art.manifest, "run", &[])
                .unwrap();
            assert!(result.success, "{:?}", result.exception);
            assert_eq!(
                num_bigint::BigUint::from_bytes_le(&result.return_data),
                7u32.into()
            );
        }
    }
}

#[test]
fn hook_address_flags_preserve_the_program_and_use_the_final_nef() {
    use neo_devpack_solidity::neo::{
        build_nef_with_tokens, compute_contract_hash, format_uint160_hex_be, parse_nef,
        parse_uint160_hex_be,
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sender = "0x0102030405060708090a0b0c0d0e0f1011121314";
    fs::write(
        root.join("Demo.sol"),
        r#"// SPDX-License-Identifier: MIT
        pragma solidity ^0.8.26;
        /// @custom:neo.manifest.name HookDemo
        contract Demo {
            function digest(bytes memory data) external pure returns(bytes32) { return keccak256(data); }
        }"#,
    ).unwrap();
    let run = |source: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_neo-solc"))
            .current_dir(root)
            .args(["Demo.sol", "--callt", "--nef-source", source, "-o", "Demo"])
            .args(args)
            .output()
            .unwrap()
    };
    for invalid in ["-1", "0x4000", "65536", "xyz", "8", "4", "2", "1"] {
        assert!(
            !run("Demo.sol", &["--hook-flags", invalid, "--deployer", sender])
                .status
                .success()
        );
    }
    assert!(!run("Demo.sol", &["--hook-flags", "0x80"]).status.success());
    assert!(!run(
        "Demo.sol",
        &[
            "--hook-flags",
            "0x80",
            "--deployer",
            sender,
            "--format",
            "manifest"
        ]
    )
    .status
    .success());
    assert!(!run(
        &"x".repeat(257),
        &["--hook-flags", "0x80", "--deployer", sender]
    )
    .status
    .success());
    let path = root.join("Demo.nef");
    assert!(!path.exists());
    let source = "ipfs://example/Demo.sol#version";
    assert!(run(source, &[]).status.success());
    let original = fs::read(&path).unwrap();
    let manifest = fs::read(root.join("Demo.manifest.json")).unwrap();
    let name = serde_json::from_slice::<serde_json::Value>(&manifest).unwrap()["name"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(name, "HookDemo");
    let hash = |image: &[u8]| {
        let checksum = u32::from_le_bytes(image[image.len() - 4..].try_into().unwrap());
        compute_contract_hash(parse_uint160_hex_be(sender).unwrap(), checksum, &name)
    };
    let low = |image: &[u8]| {
        let h = hash(image);
        u16::from_le_bytes([h[0], h[1]]) & 0x3fff
    };
    let parsed = parse_nef(&original).unwrap();
    assert!(!parsed.tokens.is_empty());
    // Choose a reproducible early candidate so debug builds test the full
    // search without depending on a particular compiler version or checksum.
    let (expected, flags) = (0..1000)
        .find_map(|n| {
            let label = format!("{source}&neo-hook={n:06x}");
            let image =
                build_nef_with_tokens(&parsed.script, &parsed.compiler, &label, &parsed.tokens)
                    .unwrap();
            let bits = low(&image);
            (bits != low(&original) && bits & 15 == 0).then_some((image, bits))
        })
        .unwrap();
    let output = run(
        source,
        &[
            "--hook-flags",
            &format!("{flags:#x}"),
            "--deployer",
            sender,
            "--format",
            "deploy",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let image = fs::read(&path).unwrap();
    assert_eq!(image, expected);
    assert_eq!(fs::read(root.join("Demo.manifest.json")).unwrap(), manifest);
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format_uint160_hex_be(&hash(&image))));
    let deploy = hex::decode(fs::read(root.join("Demo.deploy.hex")).unwrap()).unwrap();
    assert!(deploy.windows(image.len()).any(|bytes| bytes == image));
    let label = parse_nef(&image).unwrap().source;
    for input in [source, &label] {
        assert!(run(
            input,
            &[
                "--hook-flags",
                &flags.to_string(),
                "--deployer",
                sender,
                "--format",
                "json"
            ]
        )
        .status
        .success());
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("Demo.json")).unwrap()).unwrap();
        assert_eq!(json["nef"]["source"], label);
        assert_eq!(json["nef"]["image"], hex::encode(&image));
    }
}

#[cfg(feature = "runtime")]
#[test]
fn linked_image_and_runtime_match_the_compiled_child() {
    use neo_devpack_solidity::neo::parse_nef;
    use neo_devpack_solidity::runtime::{NeoRuntime, RuntimeConfig};
    let source = r#"
    pragma solidity ^0.8.24;
    contract Parent {
        function image() external pure returns (bytes memory) { return type(Child).creationCode; }
        function script() external pure returns (bytes memory) { return type(Child).runtimeCode; }
        function values() public pure returns (uint112, uint112, uint32) { return (1000000, 990129, 7); }
        function read() external pure returns (uint) {
            (uint112 a, uint112 b,) = values();
            return a - b;
        }
    }
    contract Child { function answer() external pure returns (uint) { return 42; } }
    "#;
    for level in 0..=3 {
        let artifacts = compile_contracts(source, false, level).unwrap();
        let parent = &artifacts[0];
        let child = &artifacts[1];
        let invoke = |name| {
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            let result = rt
                .call_method(
                    &parent.bytecode,
                    &parent.tokens,
                    &parent.manifest,
                    name,
                    &[],
                )
                .unwrap();
            assert!(result.success, "{name} at -O{level}");
            result.return_data
        };
        let image = parse_nef(&invoke("image")).unwrap();
        assert_eq!(image.source, "creationCode:Child");
        assert_eq!(image.script, child.bytecode);
        let rebuilt = neo_devpack_solidity::neo::build_nef_with_tokens(
            &child.bytecode,
            &image.compiler,
            &image.source,
            &child.tokens,
        )
        .unwrap();
        assert_eq!(invoke("image"), rebuilt);
        assert_eq!(invoke("script"), child.bytecode);
        assert_eq!(
            num_bigint::BigUint::from_bytes_le(&invoke("read")),
            9871u32.into()
        );
    }
}

#[test]
fn contract_code_rejects_cycles_and_incompatible_constructors() {
    for (source, message) in [
        (
            r#"
        contract A { function a() external pure returns (bytes memory) { return type(B).runtimeCode; } }
        contract B { function b() external pure returns (bytes memory) { return type(A).creationCode; } }
        "#,
            "circular contract code reference",
        ),
        (
            r#"
        contract Child { constructor(uint value) {} }
        contract Parent {
            function deploy(bytes32 salt) public returns (address child) {
                bytes memory code = type(Child).creationCode;
                assembly { child := create2(0, add(code, 32), mload(code), salt) }
            }
        }
        "#,
            "zero-argument constructor",
        ),
    ] {
        let err = compile_contracts(&format!("pragma solidity ^0.8.24; {source}"), false, 2)
            .expect_err("invalid link should fail");
        assert!(format!("{err:?}").contains(message), "{err:?}");
    }
}

#[cfg(feature = "runtime")]
#[test]
fn native_children_run_independent_scripts_and_rollback_together() {
    use neo_devpack_solidity::cli::{compile_contracts_with_options, CompileOptions};
    use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};
    let source = include_str!("fixtures/solidity_compat/NativeFactory.sol");
    let cases: Vec<(String, Vec<i64>, u64)> =
        serde_json::from_str(include_str!("fixtures/solidity_compat/native_factory.json")).unwrap();
    for optimizer_level in 0..=3 {
        for use_callt in [false, true] {
            let options = CompileOptions::new(optimizer_level, use_callt);
            let artifacts = compile_contracts_with_options(source, false, options).unwrap();
            let parent = artifacts
                .iter()
                .find(|a| a.metadata.name == "NativeFactory")
                .unwrap();
            assert!(!parent.metadata.methods.iter().any(|m| m.name == "credit"));
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            for (method, args, expected) in &cases {
                let params: Vec<_> = args.iter().copied().map(StackItem::Integer).collect();
                let result = rt
                    .call_method(
                        &parent.bytecode,
                        &parent.tokens,
                        &parent.manifest,
                        method,
                        &params,
                    )
                    .unwrap();
                assert!(
                    result.success,
                    "{method}{args:?} -O{optimizer_level} CALLT={use_callt}: {:?}",
                    result.exception
                );
                assert_eq!(
                    num_bigint::BigUint::from_bytes_le(&result.return_data),
                    (*expected).into(),
                    "{method}{args:?} -O{optimizer_level} CALLT={use_callt}"
                );
            }
        }
    }
}

#[test]
fn deployed_child_owns_its_events_and_conflicting_fields() {
    let source = r#"
    pragma solidity ^0.8.24;
    interface Signals { event Changed(uint value); }
    contract Child is Signals {
        mapping(address => uint) balances;
        function put(uint value) external { balances[msg.sender] = value; emit Changed(value); }
    }
    contract Factory {
        uint public balances;
        function make() external { Child c = new Child(); c.put(7); }
    }
    "#;
    let artifacts = compile_contracts(source, false, 2).unwrap();
    for artifact in &artifacts {
        let declares = artifact.manifest["abi"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "Changed");
        assert_eq!(declares, artifact.metadata.name == "Child");
    }
    for (expr, expected) in [
        ("new Child(7)", "expects 0 arguments"),
        ("new Child{value: 3}()", "zero value"),
        ("new Factory()", "circular contract code reference"),
    ] {
        let err = compile_contracts(&source.replace("new Child()", expr), false, 2)
            .expect_err("invalid creation");
        assert!(format!("{err:?}").contains(expected), "{err:?}");
    }
}

#[test]
fn address_prediction_links_and_validates_its_arguments() {
    let source = r#"
    pragma solidity ^0.8.24;
    contract Child { constructor(address owner, uint256 value) {} }
    contract Factory {
        function predicted(bytes32 salt, address owner, uint256 value)
            external view returns (address)
        {
            return Neo.predictChildAddress(
                type(Child).creationCode, tx.origin, salt, owner, value
            );
        }
    }
    "#;
    let artifacts = compile_contracts(source, false, 2).expect("prediction should link");
    assert!(artifacts.iter().any(|a| a.metadata.name == "Factory"));

    for (replacement, expected) in [
        (
            "type(Child).creationCode, tx.origin, salt, owner",
            "constructor of 'Child' expects 2 argument(s)",
        ),
        (
            "abi.encodePacked(type(Child).creationCode), tx.origin, salt, owner, value",
            "requires `type(Child).creationCode` as its first argument",
        ),
        (
            "type(Missing).creationCode, tx.origin, salt, owner, value",
            "declared in the same compilation unit",
        ),
        (
            "type(Child).creationCode, salt, owner, value",
            "sender address as its second argument",
        ),
    ] {
        let broken = source.replace(
            "type(Child).creationCode, tx.origin, salt, owner, value",
            replacement,
        );
        assert_ne!(broken, source, "replacement did not apply: {replacement}");
        let err = compile_contracts(&broken, false, 2).expect_err("invalid prediction");
        assert!(
            format!("{err:?}").contains(expected),
            "{replacement}: {err:?}"
        );
    }
}

#[test]
fn create2_with_appended_arguments_validates_the_child_constructor() {
    let source = r#"
    pragma solidity ^0.8.24;
    contract Child { uint256 public value; constructor(uint256 v) { value = v; } }
    contract Factory {
        function deploy(bytes32 salt, uint256 v) external returns (address) {
            bytes memory init = abi.encodePacked(type(Child).creationCode, abi.encode(v));
            address deployed;
            assembly {
                deployed := create2(0, add(init, 32), mload(init), salt)
            }
            return deployed;
        }
    }
    "#;
    let artifacts = compile_contracts(source, false, 2).expect("appended arguments should link");
    assert!(artifacts.iter().any(|a| a.metadata.name == "Factory"));

    // A child with no constructor parameters has nothing to decode.
    let empty = source.replace(
        "contract Child { uint256 public value; constructor(uint256 v) { value = v; } }",
        "contract Child { uint256 public value; constructor() { value = 1; } }",
    );
    let err = compile_contracts(&empty, false, 2).expect_err("no constructor parameters");
    assert!(
        format!("{err:?}").contains("its constructor takes none"),
        "{err:?}"
    );

    // A dynamic constructor argument needs head/tail offsets the deployer
    // does not decode.
    let dynamic = source.replace(
        "contract Child { uint256 public value; constructor(uint256 v) { value = v; } }",
        "contract Child { string public value; constructor(string memory v) { value = v; } }",
    );
    let err = compile_contracts(&dynamic, false, 2).expect_err("dynamic constructor argument");
    assert!(
        format!("{err:?}").contains("not a static ABI word"),
        "{err:?}"
    );

    // A bare creation image still requires a zero-argument constructor.
    let plain = source.replace(
        "abi.encodePacked(type(Child).creationCode, abi.encode(v))",
        "type(Child).creationCode",
    );
    let err = compile_contracts(&plain, false, 2).expect_err("bare image with arguments");
    assert!(
        format!("{err:?}").contains("requires a zero-argument constructor"),
        "{err:?}"
    );
}
