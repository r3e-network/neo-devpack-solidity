// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/// @title YulAssemblyShowcase
/// @notice Exercises the extended Yul subset: mstore8, caller, callvalue,
///         calldatasize, keccak256, sload, revert, log0.
contract YulAssemblyShowcase {
    function mstore8RoundTrip() external pure returns (bytes1) {
        bytes1 result;
        assembly {
            mstore8(0x00, 0xab)
            result := mload(0x00)
        }
        return result;
    }

    function callerAddress() external view returns (address) {
        address a;
        assembly {
            a := caller()
        }
        return a;
    }

    function callvalueZero() external pure returns (uint256) {
        uint256 v;
        assembly {
            v := callvalue()
        }
        return v;
    }

    function calldatasizeZero() external pure returns (uint256) {
        uint256 s;
        assembly {
            s := calldatasize()
        }
        return s;
    }

    function keccakOfMemory() external pure returns (bytes32) {
        bytes32 h;
        assembly {
            mstore(0x00, 0x1234)
            h := keccak256(0x00, 0x20)
        }
        return h;
    }

    function storeAndLoad(uint256 v) external returns (uint256) {
        uint256 r;
        assembly {
            sstore(0x01, v)
            r := sload(0x01)
        }
        return r;
    }

    function revertWithMessage() external pure {
        assembly {
            mstore(0x00, 0xdeadbeef)
            revert(0x00, 0x20)
        }
    }

    function emitLog0() external {
        assembly {
            mstore(0x00, 0xcafebabe)
            log0(0x00, 0x20)
        }
    }
}
