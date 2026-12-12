// SPDX-License-Identifier: MIT
pragma solidity ^0.8.24;

uint256 constant BOOK_STEP = 3;

library BookOps {
    struct Item { uint256 count; }
    struct Book { mapping(uint256 => Item) entries; uint256 updates; }

    function key(uint256 a, uint256 b) internal pure returns (uint256) {
        return a * 10 + b;
    }

    function entry(mapping(uint256 => Item) storage self, uint256 a, uint256 b)
        internal view returns (Item storage item)
    {
        uint256 k = key(a, b);
        item = self[k];
    }

    function change(Book storage self, Book storage mirror, uint256 value)
        internal returns (uint256 x, uint256 y)
    {
        Item storage target = entry(self.entries, 2, 7);
        target.count += value;
        mirror.updates += BOOK_STEP;
        x = target.count;
        y = mirror.updates;
    }
}

abstract contract BookBase {
    using BookOps for BookOps.Book;
    function book(uint256 id) internal view virtual returns (BookOps.Book storage);

    function applyDelta(uint256 value) external returns (uint256) {
        (uint256 x, uint256 y) = book(1).change(book(2), value);
        return x * 100 + y;
    }
}

contract StorageBooks is BookBase {
    mapping(uint256 => BookOps.Book) private books;

    function book(uint256 id) internal view override returns (BookOps.Book storage) {
        return books[id];
    }

    function readBook(uint256 id) external view returns (uint256) {
        return books[id].entries[27].count * 100 + books[id].updates;
    }

    function wide(uint256 x) external pure returns (uint256) {
        unchecked {
            x = x * x + 3;
            return x * x + 2;
        }
    }
}
