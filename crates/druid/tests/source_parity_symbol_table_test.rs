//! Java `SymbolTableTest`（lexer 符号表 hash 缓存语义）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/sql/SymbolTableTest.java
//!
//! 哈希说明：Java 用 `FnvHash.fnv1a_64(String/byte[])`（大小写敏感）。本用例
//! 的全部输入 `"abc0".."abc9"`、`"kkk#abc0#aa"[4..8]` 均为小写 ASCII，此时
//! `fnv1a_64` 与 `fnv1a_64_lower` 数值完全一致，Rust 侧用公开的
//! `Keywords::fnv1a_64_lower`（对应 `FnvHash.fnv1a_64_lower`）计算，输入逐字符
//! 照抄 Java 原文。
//!
//! Java `assertSame` 对应 Rust `Arc::ptr_eq`；测试尾部的 `indexOfTime` println
//! 段无断言，不属于可观察契约，不映射。

use std::sync::Arc;

use druid::core::RdbcString;
use druid::sql::{Keywords, SymbolTable};

/// 对应 Java: com.alibaba.druid.bvt.sql.SymbolTableTest#test_symbols
///
/// Java 断言三段：
/// 1. 空 bucket 上 `addSymbol(str, hash)` 后 `findSymbol(hash)` 返回同一引用；
/// 2. 对已缓存 hash 再次 `addSymbol(byte[], offset, len, hash)`，当子串
///    `"kkk#abc0#aa"[4..8] == "abc0"` 与缓存 hash 相同时返回缓存引用；
/// 3. （无断言 println 段，略）。
#[test]
fn symbol_table_test_symbols() {
    let mut symbols = SymbolTable::new(65_535);

    let mut strings: Vec<Arc<RdbcString>> = Vec::with_capacity(10);
    for i in 0..10 {
        let str = format!("abc{i}");
        // Java: FnvHash.fnv1a_64(str)；小写 ASCII 输入下与 fnv1a_64_lower 等值。
        let hash = Keywords::fnv1a_64_lower(&str);
        let symbol = Arc::new(RdbcString::from_rust_str(&str));
        strings.push(symbols.add_symbol_value(symbol, hash));
    }

    for str in &strings {
        let str_value = str.to_rust_string().expect("test symbols are valid UTF-16");
        let hash = Keywords::fnv1a_64_lower(&str_value);
        let symbol = symbols
            .find_symbol(hash)
            .expect("cached symbol must be found by hash");
        assert!(
            Arc::ptr_eq(str, &symbol),
            "findSymbol must return the same cached reference"
        );
    }

    {
        let bytes = b"kkk#abc0#aa";
        // Java: FnvHash.fnv1a_64(bytes, 4, 8) 对 ASCII 字节 "abc0" 的哈希，
        // 与 fnv1a_64("abc0") 数值一致。
        let hash = Keywords::fnv1a_64_lower("abc0");
        let symbol = symbols.add_symbol_bytes(bytes, 4, 8, hash);
        assert!(
            Arc::ptr_eq(&strings[0], &symbol),
            "same-hash re-add must return the cached abc0 symbol"
        );
    }
}
