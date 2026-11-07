//! Java `KeywordsMySqlTest`（默认关键字表可枚举性）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/KeywordsMySqlTest.java
//!
//! Java `test_sort` 只做 `Keywords.DEFAULT_KEYWORDS.getKeywords().keySet()`
//! 排序 println，可观察契约是"默认关键字表暴露完整 keyword -> Token 映射且可
//! 遍历"；Rust `Keywords::get_keywords()` 返回同一映射，保留该契约并追加排序
//! 与非空断言（超集断言，Java 契约不受损）。

use druid::sql::{Token, DEFAULT_KEYWORDS};

/// 对应 Java: com.alibaba.druid.sql.KeywordsMySqlTest#test_sort
#[test]
fn keywords_mysql_test_test_sort() {
    let mut list: Vec<&String> = DEFAULT_KEYWORDS.get_keywords().keys().collect();
    list.sort();

    // Java 遍历排序后的 keySet 打印 map.put(...)；可观察契约：映射非空、
    // 排序可遍历、每个 key 都能解析出 Token 常量。
    assert!(
        !list.is_empty(),
        "DEFAULT_KEYWORDS must expose the default keyword map"
    );
    for (index, item) in list.iter().enumerate() {
        let token = DEFAULT_KEYWORDS
            .get_keyword(item)
            .unwrap_or_else(|| panic!("keyword {item} must resolve to a Token"));
        assert_ne!(Token::Eof, token, "keyword {item} must not resolve to EOF");
        let _ = index; // Java 以 i % 5 控制换行打印，非可观察契约。
    }
}
