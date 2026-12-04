// SPDX-License-Identifier: MIT
pragma solidity ^0.8.19;

/**
 * @title NEP-10 Digital Identity Standard
 * @dev Neo N3 NEP-10 digital identity / DID standard for Solidity.
 *
 * NEP-10 defines a minimal interface for on-chain digital identities
 * (Decentralized Identifiers, DIDs). An identity is identified by a
 * `bytes32 id` (typically `keccak256(publicKey)` or a transaction hash)
 * and carries an arbitrary `bytes` document (JSON-LD, public key, etc.).
 *
 * This devpack provides:
 *   - `INEP10`       — the interface (identity resolution + events)
 *   - `NEP10Base`    — a minimal reference implementation with storage
 *
 * The standard is intentionally small: `resolve(bytes32)` returns the
 * document, and `IdentityRegistered` / `IdentityUpdated` /
 * `IdentityRemoved` events track the lifecycle.
 *
 * @author Jimmy <jimmy@r3e.network>
 */
import "../contracts/FrameworkBase.sol";
import "../libraries/Neo.sol";
import "../libraries/Runtime.sol";
import "../libraries/Storage.sol";

/**
 * @title INEP10
 * @dev Interface for the NEP-10 digital identity standard.
 */
interface INEP10 {
    /// @notice Returns the identity document for `id`, or empty bytes if
    ///         the identity does not exist.
    function resolve(bytes32 id) external view returns (bytes memory);

    /// @notice Returns true if `id` has a registered identity.
    function exists(bytes32 id) external view returns (bool);

    // Events
    event IdentityRegistered(bytes32 indexed id);
    event IdentityUpdated(bytes32 indexed id);
    event IdentityRemoved(bytes32 indexed id);
}

/**
 * @title NEP10Base
 * @dev Minimal reference implementation of NEP-10. Contracts inheriting
 *      from this base get a working identity registry; override
 *      `_setDocument` / `_remove` to add access control.
 */
contract NEP10Base is INEP10, FrameworkBase {
    using Neo for *;
    using Runtime for *;

    // Storage prefix for identity documents. The key is `PREFIX || id`.
    bytes private constant IDENTITY_PREFIX = "NEP10#";

    /**
     * @notice Returns the identity document for `id`.
     * @param id The 32-byte identity identifier.
     * @return The document bytes, or empty bytes if not found.
     */
    function resolve(bytes32 id) external view returns (bytes memory) {
        return _loadDocument(id);
    }

    /**
     * @notice Returns true if `id` has a registered identity.
     * @param id The 32-byte identity identifier.
     */
    function exists(bytes32 id) external view returns (bool) {
        bytes memory doc = _loadDocument(id);
        return doc.length > 0;
    }

    /**
     * @notice Register or update the document for `id`.
     * @dev Internal hook — override to add access control.
     * @param id The identity identifier.
     * @param document The document bytes.
     */
    function _setDocument(bytes32 id, bytes memory document) internal {
        bytes memory key = _identityKey(id);
        Storage.put(key, document);
        if (document.length == 0) {
            emit IdentityRemoved(id);
        } else {
            emit IdentityRegistered(id);
        }
    }

    /**
     * @notice Remove the identity `id`.
     * @dev Internal hook — override to add access control.
     * @param id The identity identifier.
     */
    function _remove(bytes32 id) internal {
        bytes memory key = _identityKey(id);
        Storage.remove(key);
        emit IdentityRemoved(id);
    }

    /// @dev Build the storage key `PREFIX || id`.
    function _identityKey(bytes32 id) internal pure returns (bytes memory) {
        bytes memory prefixBytes = bytes(IDENTITY_PREFIX);
        bytes memory key = new bytes(prefixBytes.length + 32);
        for (uint256 i = 0; i < prefixBytes.length; i++) {
            key[i] = prefixBytes[i];
        }
        for (uint256 i = 0; i < 32; i++) {
            key[prefixBytes.length + i] = id[i];
        }
        return key;
    }

    /// @dev Load the document for `id`, or empty bytes.
    function _loadDocument(bytes32 id) internal view returns (bytes memory) {
        bytes memory key = _identityKey(id);
        return Storage.get(key);
    }
}