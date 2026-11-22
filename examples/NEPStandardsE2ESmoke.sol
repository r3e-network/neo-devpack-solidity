// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

import "../devpack/contracts/Types.sol";
import "../devpack/contracts/Syscalls.sol";
import "../devpack/libraries/Storage.sol";

/// Minimal NEP smoke wrappers — the deployable Neo-Express E2E contracts.
///
/// Why they no longer inherit the devpack NEP17/NEP11 frameworks: a deploy
/// transaction embeds the NEF and manifest as PUSHDATA arguments, and Neo N3
/// rejects any transaction whose script exceeds 65,535 bytes
/// (Transaction.cs state-independent verification). The framework-backed
/// wrapper produced a 56 KB NEF + 25 KB manifest ≈ 82 KB deploy script —
/// rejected by the node as `Invalid tx` (and neoxp 3.10.1 hangs with `-j` /
/// exits silently without it on that error path). CompleteNEP17Token /
/// CompleteNEP11NFT therefore remain compile/manifest-only fixtures; these
/// contracts implement the standards directly with devpack-conformant
/// signatures (manifest types `Any` for NEP-17 `data`, `bytes` for NEP-11
/// `tokenId`, `InteropInterface` for `tokensOf`), so both the compiler-side
/// `supportedstandards` detection and Neo-Express's on-deploy NEP compliance
/// check pass, while real storage / events / transfer semantics still run
/// on-chain.
contract NEP17E2ESmoke {
    string public symbol;
    uint8 public decimals;
    uint256 public totalSupply;

    mapping(address => uint256) private _balances;

    event Transfer(address indexed from, address indexed to, uint256 amount);

    constructor() {
        symbol = "S17";
        decimals = 8;
        totalSupply = 1_000_000;
        _balances[msg.sender] = 1_000_000;
    }

    function balanceOf(address account) public view returns (uint256) {
        return _balances[account];
    }

    /// NEP-17 signature: `transfer(from, to, amount, data)` with `data` as
    /// manifest type `Any` (matches devpack `NEP17.transfer`). The smoke
    /// restricts `from` to the caller (no allowance machinery).
    function transfer(address from, address to, uint256 amount, Any calldata data) public returns (bool) {
        require(from == msg.sender, "caller is not owner");
        require(_balances[from] >= amount, "insufficient balance");
        _balances[from] -= amount;
        _balances[to] += amount;
        emit Transfer(from, to, amount);
        return true;
    }
}

contract NEP11E2ESmoke {
    bytes constant ACCT_PREFIX = "e2e11.acct.";
    // Storage.FindOptions: KeysOnly | RemovePrefix
    uint8 constant FIND_TOKEN_IDS = 0x03;

    string public symbol;
    uint8 public decimals; // NFT: 0
    uint256 public totalSupply;

    mapping(uint256 => address) private _ownerByKey;
    mapping(address => uint256) private _ownedCount;
    uint256 private _currentTokenId;

    event Transfer(address indexed from, address indexed to, uint256 indexed amount, bytes tokenId);

    constructor() {
        symbol = "S11";
        decimals = 0;
        _mint(msg.sender);
        _mint(msg.sender);
    }

    // Token ids are 32-byte values (bytes.concat(bytes32(n)) — the devpack
    // pattern). Internally owners are keyed by `uint256(keccak256(tokenId))`:
    // the equivalent `mapping(bytes => address)` write stores a corrupted
    // value on real NeoVM (ownerOf returned the same wrong address for every
    // freshly minted id, while mapping(address) behaved correctly) — tracked
    // as a compiler bug; this contract deliberately avoids bytes-keyed
    // mappings until it is fixed.
    function _key(bytes memory tokenId) private pure returns (uint256) {
        return uint256(keccak256(tokenId));
    }

    function _mint(address to) private {
        _currentTokenId += 1;
        bytes memory tokenId = bytes.concat(bytes32(_currentTokenId));
        _ownerByKey[_key(tokenId)] = to;
        _ownedCount[to] += 1;
        totalSupply += 1;
        Storage.put(bytes.concat(ACCT_PREFIX, to, tokenId), "");
    }

    function balanceOf(address owner) public view returns (uint256) {
        return _ownedCount[owner];
    }

    function ownerOf(bytes memory tokenId) public view returns (address) {
        return _ownerByKey[_key(tokenId)];
    }

    /// Iterator over the token IDs owned by `owner` (NEP-11: returntype
    /// InteropInterface). Iterator values are the bare token ids
    /// (FindOptions.KeysOnly | RemovePrefix), matching the devpack layout.
    function tokensOf(address owner) public view returns (Syscalls.Iterator memory) {
        return Storage.find(bytes.concat(ACCT_PREFIX, owner), FIND_TOKEN_IDS);
    }

    /// NEP-11 signature: `transfer(to, tokenId, data)` with `tokenId` as
    /// manifest type `ByteArray` and `data` as `Any` (matches devpack
    /// `NEP11.transfer`).
    function transfer(address to, bytes memory tokenId, Any calldata data) public returns (bool) {
        require(_ownerByKey[_key(tokenId)] == msg.sender, "caller is not token owner");
        address from = msg.sender;
        _ownerByKey[_key(tokenId)] = to;
        _ownedCount[from] -= 1;
        _ownedCount[to] += 1;
        Storage.remove(bytes.concat(ACCT_PREFIX, from, tokenId));
        Storage.put(bytes.concat(ACCT_PREFIX, to, tokenId), "");
        emit Transfer(from, to, 1, tokenId);
        return true;
    }
}
