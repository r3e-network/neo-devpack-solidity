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

#[test]
fn reused_abi_fields_preserve_signedness_alignment_and_byte_order() {
    let src = r#"
    pragma solidity ^0.8.20;
    contract Host {
        function words(int8 s,uint16 n,bytes3 b,address a) external pure returns(bytes memory) {
            return abi.encode(s,n,b,a,s,n,b,a);
        }
        function packed(int8 s,uint16 n,bytes3 b,address a) external pure returns(bytes memory) {
            return abi.encodePacked(s,n,b,a,s,n,b,a);
        }
    }
    "#;
    let address: Vec<u8> = (0x80..0x94).collect();
    let args = [
        StackItem::Integer(-2),
        StackItem::Integer(0x80fe),
        StackItem::byte_array(vec![0xca, 0xfe, 0x01]),
        StackItem::byte_array(address.clone()),
    ];
    let network: Vec<u8> = address.into_iter().rev().collect();
    let words = [
        vec![0xff; 31],
        vec![0xfe],
        vec![0; 30],
        vec![0x80, 0xfe],
        vec![0xca, 0xfe, 0x01],
        vec![0; 29 + 12],
        network.clone(),
    ]
    .concat()
    .repeat(2);
    let packed = [vec![0xfe, 0x80, 0xfe, 0xca, 0xfe, 0x01], network]
        .concat()
        .repeat(2);
    let mut unoptimized = 0;
    for level in 0..=3 {
        let compiled =
            compile_contracts_with_options(src, false, CompileOptions::new(level, false)).unwrap();
        let host = &compiled[0];
        if level == 0 {
            unoptimized = host.bytecode.len();
        }
        if level >= 2 {
            assert!(host.bytecode.len() < unoptimized);
        }
        let mut rt = NeoRuntime::new(Default::default()).unwrap();
        for (name, expected) in [("words", &words), ("packed", &packed)] {
            let result = rt
                .call_method(&host.bytecode, &host.tokens, &host.manifest, name, &args)
                .unwrap();
            assert!(result.success, "{name} O{level} {:?}", result.exception);
            assert_eq!(&result.return_data, expected, "{name} O{level}");
        }
    }
}

#[test]
fn yul_switch_and_eq_compare_boolean_status_as_words() {
    let src = r#"
    pragma solidity ^0.8.20;
    contract Host {
        function check(bool ok) external pure returns (uint status) {
            assembly {
                switch ok
                case 0 { status := add(10, eq(ok, 0)) }
                case 1 { status := add(20, eq(ok, 1)) }
                default { revert(0, 0) }
            }
        }
    }
    "#;
    for level in 0..=3 {
        let compiled =
            compile_contracts_with_options(src, false, CompileOptions::new(level, false)).unwrap();
        let host = &compiled[0];
        let mut rt = NeoRuntime::new(Default::default()).unwrap();
        for (ok, expected) in [(false, 11_i64), (true, 21)] {
            let result = rt
                .call_method(
                    &host.bytecode,
                    &host.tokens,
                    &host.manifest,
                    "check",
                    &[StackItem::Boolean(ok)],
                )
                .unwrap();
            assert!(result.success, "O{level} {:?}", result.exception);
            assert_eq!(result.return_data, expected.to_le_bytes(), "O{level}");
        }
    }
}
