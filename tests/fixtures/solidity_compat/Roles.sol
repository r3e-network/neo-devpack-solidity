// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {AccessControlEnumerableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/extensions/AccessControlEnumerableUpgradeable.sol";
contract Roles is AccessControlEnumerableUpgradeable {
    function run() external returns (uint) {
        bytes32 a = bytes32(uint256(10));
        bytes32 b = bytes32(uint256(11));
        address x = address(0x1234);
        address y = address(0x5678);
        if (!_grantRole(a,x)) return 101;
        if (_grantRole(a,x)) return 102;
        if (!_grantRole(a,y)) return 103;
        if (!_grantRole(b,x)) return 104;
        if (getRoleMemberCount(a)!=2) return 105;
        if (!_revokeRole(a,x)) return 106;
        if (!hasRole(a,y) || hasRole(a,x) || !hasRole(b,x)) return 107;
        if (getRoleMember(a,0)!=y || getRoleMember(b,0)!=x) return 108;
        return getRoleMemberCount(a)*10 + getRoleMemberCount(b);
    }
}
