//! Optimized storage helpers share instructions while preserving each
//! mapping, its captured keys, argument evaluation and tuple results.
use neo_devpack_solidity::cli::{compile_contracts_with_options, CompileOptions};
use neo_devpack_solidity::runtime::{types::StackItem, NeoRuntime, RuntimeConfig};

#[test]
fn storage_specializations_keep_captures_and_caller_state() {
    let src = r#"
pragma solidity ^0.8.20;
library Counter {
    struct Data { uint n; uint total; }
    function update(Data storage d, uint x, uint y) internal returns(uint n, uint total) {
        require(y != 0, "zero");
        d.n += x;
        if (x == 0) return (d.n, d.total);
        d.total += y;
        return (d.n, d.total);
    }
}
contract Host {
    using Counter for Counter.Data;
    mapping(uint => Counter.Data) a;
    mapping(uint => Counter.Data) b;
    uint keys;
    function key(uint k) internal returns(uint) { ++keys; return k; }
    function read() external view returns (uint) { return keys; }
    function run(uint k, uint x) external returns (uint) {
        (uint n, uint t) = a[key(k)].update(x, 2);
        (uint m, uint u) = a[key(k+1)].update(3, 4);
        (uint z, uint w) = b[key(k)].update(5, 6);
        return n*100000 + t*10000 + m*1000 + u*100 + z*10 + w;
    }
}
"#;
    for callt in [false, true] {
        let mut sizes = Vec::new();
        for level in 0..=3 {
            let artifacts =
                compile_contracts_with_options(src, false, CompileOptions::new(level, callt))
                    .unwrap();
            let host = artifacts
                .iter()
                .find(|a| a.metadata.name == "Host")
                .unwrap();
            sizes.push(host.bytecode.len());
            let mut rt = NeoRuntime::new(RuntimeConfig::default()).unwrap();
            for (method, args, expected) in [
                ("run", vec![7, 1], 123456u64),
                ("run", vec![7, 0], 126912),
                ("read", vec![], 6),
            ] {
                let params: Vec<_> = args.into_iter().map(StackItem::Integer).collect();
                let result = rt
                    .call_method(
                        &host.bytecode,
                        &host.tokens,
                        &host.manifest,
                        method,
                        &params,
                    )
                    .unwrap();
                assert!(result.success, "{method} {:?}", result.exception);
                assert_eq!(
                    num_bigint::BigUint::from_bytes_le(&result.return_data),
                    expected.into(),
                    "{method}, level {level}, callt {callt}"
                );
            }
        }
        assert!(sizes[2] < sizes[1] && sizes[3] < sizes[1], "{sizes:?}");
    }
}
