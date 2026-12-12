// SPDX-License-Identifier: MIT
pragma solidity ^0.8.28;
contract Ephemeral {
    uint transient a;
    uint transient b;
    function write(uint n) public { a = n; b = n + 1; assembly { tstore(17, n) } }
    function read() internal view returns (uint v) { assembly { v := tload(17) } }
    function run() external returns(uint) {
        if (a!=0 || b!=0 || read()!=0) return 999;
        write(4);
        a += 2;
        return a*100 + b*10 + read();
    }
}
