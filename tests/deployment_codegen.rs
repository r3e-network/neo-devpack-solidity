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
