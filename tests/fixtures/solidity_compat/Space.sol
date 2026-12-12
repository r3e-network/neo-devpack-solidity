// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;
contract Space {
    struct Layout { uint[] arr; mapping(uint=>uint) data; }
    bytes32 constant A = 0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa00;
    bytes32 constant B = 0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb00;
    function a() private pure returns(Layout storage $) { assembly { $.slot := A } }
    function b() private pure returns(Layout storage $) { assembly { $.slot := B } }
    function run() external returns (uint) {
        Layout storage $ = a();
        $.arr.push(7);
        $.arr.push(8);
        b().arr.push(3);
        $.arr.pop();
        $.data[5] = 6;
        b().data[5] = 9;
        return a().arr[0]*10000 + b().arr[0]*1000 + a().data[5]*100 + b().data[5]*10 + $.arr.length;
    }
}
