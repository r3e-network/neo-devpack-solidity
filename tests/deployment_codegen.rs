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
