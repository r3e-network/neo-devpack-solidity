#!/usr/bin/env python3
"""Compare standard and packed ABI fields with independent byte vectors on Neo Express."""

import argparse
import base64
import json
import tempfile
from pathlib import Path

from check_pool_callbacks import create_chain


def build_source(name):
    methods = []
    for width in range(1, 33):
        bits = width * 8
        methods.append(
            f"function field{width}(int{bits} s, uint{bits} n, bytes{width} b) "
            "external pure returns (bytes memory) { "
            "return bytes.concat(abi.encode(s, n, b), abi.encodePacked(s, n, b)); }"
        )
    return f"pragma solidity ^0.8.20; contract {name} {{\n" + "\n".join(methods) + "\n}\n"


def check_fields(xp, invocation, address, level, case):
    calls, expected = [], []
    for width in range(1, 33):
        top = 1 << (8 * width - 1)
        signed, unsigned = [(-128, 254), (127, 0), (-top, top), (top - 1, 2 * top - 1)][case]
        data = bytes(range(128, 128 + width))
        # NeoVM carries uint256 values with bit 255 set as signed integers.
        neo_value = unsigned if unsigned < 2**255 else unsigned - 2**256
        calls.append(dict(contract=address, operation=f"field{width}",
                          args=[signed, neo_value, "0x" + data.hex()]))
        standard = (signed.to_bytes(32, "big", signed=True) + unsigned.to_bytes(32, "big")
                    + data.ljust(32, b"\0"))
        packed = signed.to_bytes(width, "big", signed=True) + unsigned.to_bytes(width, "big") + data
        expected.append(standard + packed)

    invocation.write_text(json.dumps(calls), encoding="utf-8")
    log = json.loads(xp("contract", "invoke", "-r", "-j", invocation, "node1"))
    if log["state"] != "HALT" or len(log["stack"]) != len(calls):
        raise ValueError(f"ABI invocation failed at -O{level}, case {case}: {log}")
    for width, (item, reference) in enumerate(zip(log["stack"], expected), 1):
        if item["type"] != "ByteString" or base64.b64decode(item["value"]) != reference:
            raise ValueError(f"-O{level} case {case} width {width}: expected {reference.hex()}, got {item}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    compiler = parser.parse_args().compiler.resolve()
    with tempfile.TemporaryDirectory(prefix="neo-solc-abi-") as tmp:
        work = Path(tmp).resolve()
        run, xp = create_chain(work)
        for level in range(4):
            name = f"Fields{level}"
            source = work / (name + ".sol")
            source.write_text(build_source(name), encoding="utf-8")
            run(compiler, source, "--contract", name, f"-O{level}", "--format", "deploy", "-o", work / name)
            address = xp("contract", "hash", work / (name + ".nef"), "node1")
            xp("execute", "-j", "-a", "node1", work / (name + ".deploy.hex"))
            for case in range(4):
                check_fields(xp, work / "widths.neo-invoke.json", address, level, case)
            print(f"-O{level} matched 128 ABI vectors on Neo Express")


if __name__ == "__main__":
    main()
