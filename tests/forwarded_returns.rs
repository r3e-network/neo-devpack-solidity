//! Qualified type conversions and ABI boundaries for forwarded results.
use neo_devpack_solidity::cli::{compile_contracts_with_options, CompileOptions};
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime};

fn word(n: u8) -> Vec<u8> {
    let mut value = vec![0; 32];
    value[31] = n;
    value
}

#[test]
fn enum_conversions_use_the_declaring_namespace() {
    let src = r#"
    pragma solidity ^0.8.20;
    library Small { enum Mode { Off, On } }
    library Large { enum Mode { Off, Other, On } }
    contract Host {
        enum Local { A, B }
        function small(uint x) external pure returns(bool) { return Small.Mode(x) == Small.Mode.On; }
        function large(uint x) external pure returns(bool) { return Large.Mode(x) == Large.Mode.On; }
        function local(uint x) external pure returns(bool) { return Local(x) == Local.B; }
        function edge() external pure returns(uint8) { return uint8(Large.Mode(type(uint256).max)); }
    }
    "#;
    for level in 0..=3 {
        let compiled =
            compile_contracts_with_options(src, false, CompileOptions::new(level, false)).unwrap();
        let host = compiled.iter().find(|a| a.metadata.name == "Host").unwrap();
        let mut rt = NeoRuntime::new(Default::default()).unwrap();
        for (name, limit) in [("small", 2), ("large", 3), ("local", 2), ("edge", 0)] {
            for value in 0..=limit {
                let args = if name == "edge" {
                    vec![]
                } else {
                    vec![StackItem::Integer(value)]
                };
                let result = rt
                    .call_method(&host.bytecode, &host.tokens, &host.manifest, name, &args)
                    .unwrap();
                if value == limit {
                    assert!(!result.success);
                    assert_eq!(
                        result.return_data,
                        [vec![0x4e, 0x48, 0x7b, 0x71], word(0x21)].concat(),
                        "{name} O{level}"
                    );
                } else {
                    assert!(result.success, "{name} O{level}: {:?}", result.exception);
                    assert_eq!(
                        result.return_data,
                        vec![u8::from(value + 1 == limit)],
                        "{name} O{level}"
                    );
                }
            }
        }
    }
}

#[test]
fn internal_tuples_encode_once_at_external_boundary() {
    let src = r#"
    pragma solidity ^0.8.20;
    contract Host {
        uint calls;
        function bump() internal returns(uint,int256,bytes2) {
            calls++;
            return (calls, -2, bytes2(0xabcd));
        }
        function expose() public returns(uint,int256,bytes2) { return bump(); }
        function relay() external returns(uint,int256,bytes2) { return expose(); }
        function dynamic() internal pure returns(string memory,uint,bytes memory) {
            return ("Hi", 17, hex"012345");
        }
        function mixed() external pure returns(string memory,uint,bytes memory) { return dynamic(); }
        function count() external view returns(uint) { return calls; }
    }
    "#;
    for callt in [false, true] {
        for level in 0..=3 {
            let compiled =
                compile_contracts_with_options(src, false, CompileOptions::new(level, callt))
                    .unwrap();
            let host = &compiled[0];
            let mut rt = NeoRuntime::new(Default::default()).unwrap();
            let mut invoke = |name: &str| {
                let result = rt
                    .call_method(&host.bytecode, &host.tokens, &host.manifest, name, &[])
                    .unwrap();
                assert!(
                    result.success,
                    "{name} O{level} {callt}: {:?}",
                    result.exception
                );
                result.return_data
            };
            let mut negative = vec![0xff; 32];
            negative[31] = 0xfe;
            let mut fixed = word(0);
            fixed[..2].copy_from_slice(&[0xab, 0xcd]);
            for (method, n) in [("expose", 1), ("relay", 2)] {
                assert_eq!(
                    invoke(method),
                    [word(n), negative.clone(), fixed.clone()].concat(),
                    "{method} O{level}"
                );
            }
            assert_eq!(invoke("count"), 2u64.to_le_bytes());
            let mut text = word(0);
            text[..2].copy_from_slice(b"Hi");
            let mut raw = word(0);
            raw[..3].copy_from_slice(&[1, 0x23, 0x45]);
            assert_eq!(
                invoke("mixed"),
                [word(96), word(17), word(160), word(2), text, word(3), raw].concat()
            );
        }
    }
}
