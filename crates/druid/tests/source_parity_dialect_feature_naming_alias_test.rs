//! Java `DialectFeatureNamingAliasTest`（方言特性废弃别名互通）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/sql/parser/DialectFeatureNamingAliasTest.java
//!
//! Java 的 varargs `unconfigFeature(Feature...)` / `configFeature(Feature...)`
//! 对应 Rust `unconfig_features(&[...])` / `config_features(&[...])`，其余语义
//! 逐条对照。同类的 `DialectFeatureTest`（断言全量 mask 两两不同）在 Java 侧
//! 因 `UDJ/UserDefinedJoin`、`ScanString2PutDoubleBackslash/ScanStringDoubleBackslash`
//! 共享 mask 而恒失败，属 Java 断言破损，manifest 中保持 MISSING。

use druid::sql::{DialectFeature, DialectFeatureValue, LexerFeature, ParserFeature};

/// 对应 Java: com.alibaba.druid.sql.parser.DialectFeatureNamingAliasTest#testParserFeatureAliasCompatibility
///
/// Java 断言：`UDJ` 与废弃别名 `UserDefinedJoin` 共享同一 mask；任一别名
/// config/unconfig 对两个名字同时生效。Java `new DialectFeature()` 应用默认
/// mask（UDJ 默认关闭），与 Rust `DialectFeature::new()` 一致。
#[test]
fn dialect_feature_naming_alias_test_parser_feature_alias_compatibility() {
    let mut feature = DialectFeature::new();
    let udj = DialectFeatureValue::Parser(ParserFeature::Udj);
    let user_defined_join = DialectFeatureValue::Parser(ParserFeature::UserDefinedJoin);

    feature.unconfig_features(&[udj, user_defined_join]);

    assert!(!feature.is_enabled(udj));
    assert!(!feature.is_enabled(user_defined_join));
    assert_eq!(
        ParserFeature::Udj.mask(),
        ParserFeature::UserDefinedJoin.mask()
    );

    feature.config_feature(user_defined_join, true);
    assert!(feature.is_enabled(udj));
    assert!(feature.is_enabled(user_defined_join));

    feature.config_feature(udj, false);
    assert!(!feature.is_enabled(udj));
    assert!(!feature.is_enabled(user_defined_join));
}

/// 对应 Java: com.alibaba.druid.sql.parser.DialectFeatureNamingAliasTest#testLexerFeatureAliasCompatibility
///
/// Java 断言：`ScanString2PutDoubleBackslash` 与废弃别名
/// `ScanStringDoubleBackslash` 共享同一 mask，任一别名开关同时生效。
#[test]
fn dialect_feature_naming_alias_test_lexer_feature_alias_compatibility() {
    let mut feature = DialectFeature::new();
    let scan_string2_put_double_backslash =
        DialectFeatureValue::Lexer(LexerFeature::ScanString2PutDoubleBackslash);
    let scan_string_double_backslash =
        DialectFeatureValue::Lexer(LexerFeature::ScanStringDoubleBackslash);

    feature.unconfig_features(&[
        scan_string2_put_double_backslash,
        scan_string_double_backslash,
    ]);

    assert!(!feature.is_enabled(scan_string2_put_double_backslash));
    assert!(!feature.is_enabled(scan_string_double_backslash));
    assert_eq!(
        LexerFeature::ScanString2PutDoubleBackslash.mask(),
        LexerFeature::ScanStringDoubleBackslash.mask()
    );

    feature.config_feature(scan_string_double_backslash, true);
    assert!(feature.is_enabled(scan_string2_put_double_backslash));
    assert!(feature.is_enabled(scan_string_double_backslash));

    feature.config_feature(scan_string2_put_double_backslash, false);
    assert!(!feature.is_enabled(scan_string2_put_double_backslash));
    assert!(!feature.is_enabled(scan_string_double_backslash));
}
