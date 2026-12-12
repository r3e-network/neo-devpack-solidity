#!/usr/bin/env python3
"""Check OpenZeppelin Math.modExp output digests and report Neo Express GAS."""

import argparse
import json
import os
from pathlib import Path
from random import Random
import subprocess
from tempfile import TemporaryDirectory


def contract(widths):
    rng = Random(0x5A)
    source = [
        "// SPDX-License-Identifier: MIT",
        "pragma solidity ^0.8.24;",
        'import {Math} from "@openzeppelin/contracts/utils/math/Math.sol";',
        "contract ModExpProbe {",
    ]
    for n in widths:
        base = rng.randbytes(n)
        # Exercise unsigned high bits, including even moduli.
        modulus = b"\xff" + rng.randbytes(n - 2) + b"\xfe"
        expected = pow(
            int.from_bytes(base, "big"), 65537, int.from_bytes(modulus, "big")
        ).to_bytes(n, "big")
        source.extend([
            f"    function wide{n}() external view returns (uint) {{",
            f'        bytes memory out = Math.modExp(bytes(hex"{base.hex()}"), '
            f'hex"010001", hex"{modulus.hex()}");',
            f'        require(keccak256(out) == keccak256(hex"{expected.hex()}"));',
            "        return out.length;",
            "    }",
        ])
    return "\n".join(source + ["}", ""])


def check(compiler, modules, work):
    widths = [32, 33, 64, 128, 256, 384, 512, 768, 1024]
    path = work / "ModExpProbe.sol"
    path.write_text(contract(widths), encoding="utf-8")

    def run(*cmd):
        proc = subprocess.run(
            cmd, cwd=work, env=dict(os.environ, HOME=str(work)),
            capture_output=True, text=True, encoding="utf-8",
            errors="replace", timeout=120,
        )
        if proc.returncode:
            raise RuntimeError(f"{cmd[0]} failed\n{proc.stdout}\n{proc.stderr}")
        return proc.stdout.strip()

    run(compiler, path, "-I", modules, "-O2", "-o", "ModExpProbe")
    chain = work / "local.neo-express"
    run("neoxp", "create", "-o", chain)
    run("neoxp", "transfer", "-i", chain, "1000", "GAS", "genesis", "node1")
    nef = work / "ModExpProbe.nef"
    address = run("neoxp", "contract", "hash", "-i", chain, nef, "node1")
    run("neoxp", "contract", "deploy", "-i", chain, nef, "node1")
    invocation = work / "probe.neo-invoke.json"
    results = []
    for n in widths:
        invocation.write_text(json.dumps({
            "contract": address, "operation": f"wide{n}", "args": [],
        }), encoding="utf-8")
        result = json.loads(run(
            "neoxp", "contract", "invoke", "-r", "-j",
            "-i", chain, invocation, "node1",
        ))
        stack = result.get("stack", [])
        if (result.get("state") != "HALT" or len(stack) != 1
                or stack[0]["type"] != "Integer" or int(stack[0]["value"]) != n):
            raise RuntimeError(f"modExp failed at {n} bytes: {result}")
        whole, fraction = divmod(int(result["gasconsumed"]), 100_000_000)
        results.append({"bytes": n, "gas": f"{whole}.{fraction:08d}"})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("node_modules", type=Path)
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        results = check(
            args.compiler.resolve(strict=True),
            args.node_modules.resolve(strict=True),
            Path(tmp).resolve(),
        )
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
