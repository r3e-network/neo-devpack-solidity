// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
import {Arrays} from "@openzeppelin/contracts/utils/Arrays.sol";
import {Comparators} from "@openzeppelin/contracts/utils/Comparators.sol";

contract Order {
    using Arrays for uint256[];

    function run() external pure returns (uint256) {
        uint256[] memory a = new uint256[](5);
        a[0] = 5;
        a[1] = 2;
        a[2] = 8;
        a[3] = 4;
        a[4] = 2;
        uint256[] memory aliasOfA = a;
        a.sort();
        if (aliasOfA[0] != 2 || aliasOfA[1] != 2 || aliasOfA[2] != 4 ||
            aliasOfA[3] != 5 || aliasOfA[4] != 8) return 101;
        uint256[] memory b = new uint256[](2);
        b[0] = 3;
        b[1] = 9;
        Arrays.sort(b, Comparators.gt);
        if (b[0] != 9 || b[1] != 3) return 102;
        Arrays.sort(new uint256[](0));
        Arrays.sort(a, Comparators.gt);
        return a[0]*10000 + a[1]*1000 + a[2]*100 + a[3]*10 + a[4];
    }
}
