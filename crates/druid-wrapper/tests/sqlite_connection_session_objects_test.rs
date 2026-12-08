//! 真实 SQLite 上的 `java.sql.Connection` 会话状态与驱动值对象契约。
//!
//! 覆盖 `getClientInfo/setClientInfo`、`createSQLXML`、`createStruct` 与
//! `nativeSQL`。连接由 `SqlxConnectionFactory` 打开真实 `sqlite::memory:`，
//! 不使用内存 stub；因此本文件同时作为 real_db 分层证据。
#![cfg(feature = "sqlx")]

use druid_rdbc::connection::Connection;
use druid_rdbc::driver::ConnectionFactory;
use druid_rdbc::resource::RdbcReader;
use druid_rdbc::statement::StatementOptions;
use druid_rdbc::types::{RdbcObject, RdbcString, RdbcTargetType, RdbcTypeMap, Value};
use druid_wrapper::sqlx::SqlxConnectionFactory;
use std::collections::HashMap;

/// 打开真实 SQLite 内存库连接。
async fn real_sqlite() -> Box<dyn Connection> {
    SqlxConnectionFactory::new("sqlite::memory:")
        .create()
        .await
        .expect("真实 SQLite 连接必须打开")
}

fn properties(entries: &[(&str, &str)]) -> HashMap<String, String> {
    entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

#[tokio::test]
async fn sqlite_client_info_supports_single_and_bulk_replacement() {
    let mut connection = real_sqlite().await;
    assert!(connection
        .client_info_properties()
        .await
        .expect("初始 client-info 快照必须可读")
        .is_empty());
    assert_eq!(
        connection
            .client_info("ApplicationName")
            .expect("未设置属性"),
        None
    );

    connection
        .set_client_info("ApplicationName", Some("druid-rust"))
        .await
        .expect("设置单项 client-info");
    connection
        .set_client_info("ClientUser", Some("tester"))
        .await
        .expect("设置第二项 client-info");

    // create_statement 会把 raw adapter 转为 owned actor；client-info 必须保留。
    let _statement = connection
        .create_statement(StatementOptions::default())
        .await
        .expect("创建 statement 触发 actor 化");
    assert_eq!(
        connection
            .client_info("ApplicationName")
            .expect("读取单项 client-info")
            .as_deref(),
        Some("druid-rust")
    );

    // getClientInfo() 返回独立快照，调用者修改不能回写驱动状态。
    let mut snapshot = connection
        .client_info_properties()
        .await
        .expect("读取完整快照");
    snapshot.insert("caller-only".to_owned(), "changed".to_owned());
    assert_eq!(
        connection.client_info("caller-only").expect("快照隔离"),
        None
    );

    connection
        .set_client_info("ClientUser", None)
        .await
        .expect("NULL value 删除属性");
    assert_eq!(
        connection.client_info("ClientUser").expect("属性已删除"),
        None
    );

    // setClientInfo(Properties) 是整组替换，而不是合并。
    let replacement = properties(&[("ApplicationName", "bulk"), ("TraceId", "trace-1")]);
    connection
        .set_client_info_properties(Some(&replacement))
        .await
        .expect("整组替换 client-info");
    assert_eq!(
        connection
            .client_info_properties()
            .await
            .expect("读取替换后的快照"),
        replacement
    );

    connection
        .set_client_info_properties(Some(&HashMap::new()))
        .await
        .expect("空 Properties 清除全部属性");
    assert!(connection
        .client_info_properties()
        .await
        .expect("清除后的快照")
        .is_empty());
    assert!(
        connection.set_client_info_properties(None).await.is_err(),
        "Java NULL Properties 必须明确拒绝"
    );

    connection.close().await.expect("关闭真实连接");
    assert!(
        connection.client_info("ApplicationName").is_err(),
        "关闭后不得读取 client-info"
    );
    assert!(
        connection.create_sql_xml().await.is_err(),
        "关闭后不得创建 SQLXML"
    );
    assert!(
        connection
            .create_struct(Some("PUBLIC.CLOSED"), None)
            .await
            .is_err(),
        "关闭后不得创建 Struct"
    );
}

#[tokio::test]
async fn sqlite_create_struct_preserves_type_name_and_ordered_attributes() {
    let mut connection = real_sqlite().await;
    let attributes = vec![
        RdbcObject::Integer(7),
        RdbcObject::String("alpha".to_owned()),
        RdbcObject::Scalar(Value::Null),
    ];
    let mut value = connection
        .create_struct(Some("PUBLIC.EXAMPLE_STRUCT"), Some(attributes.clone()))
        .await
        .expect("真实连接必须创建驱动 Struct 值对象");
    assert_eq!(
        value.sql_type_name().await.expect("Struct 类型名"),
        "PUBLIC.EXAMPLE_STRUCT"
    );
    assert_eq!(value.attributes().await.expect("Struct 属性"), attributes);
    assert_eq!(
        value
            .attributes_with_type_map(&RdbcTypeMap::new())
            .await
            .expect("空类型映射等价于默认映射"),
        attributes
    );
    let mut unsupported_map = RdbcTypeMap::new();
    unsupported_map.insert("PUBLIC.EXAMPLE_STRUCT", RdbcTargetType::String);
    assert!(
        value
            .attributes_with_type_map(&unsupported_map)
            .await
            .is_err(),
        "无 Java 类注册表时不得伪装支持非空 TYPE_MAP"
    );

    let mut without_attributes = connection
        .create_struct(Some("PUBLIC.EMPTY_STRUCT"), None)
        .await
        .expect("NULL attributes 表示空属性数组");
    assert!(without_attributes
        .attributes()
        .await
        .expect("空属性")
        .is_empty());
    assert!(
        connection.create_struct(None, None).await.is_err(),
        "NULL typeName 必须明确拒绝"
    );
}

#[tokio::test]
async fn sqlite_create_sql_xml_supports_text_stream_and_free_contracts() {
    let mut connection = real_sqlite().await;

    // setString/getString：读写各有一次机会，第二次读取必须失败。
    let mut xml = connection
        .create_sql_xml()
        .await
        .expect("真实连接必须创建驱动 SQLXML");
    xml.set_string(&RdbcString::from("<root>文本</root>"))
        .await
        .expect("写入 XML 文本");
    assert_eq!(
        xml.string()
            .await
            .expect("读取 XML 文本")
            .to_rust_string()
            .expect("UTF-16 转 UTF-8"),
        "<root>文本</root>"
    );
    assert!(xml.string().await.is_err(), "SQLXML 读取机会只能消费一次");
    assert!(
        xml.set_string(&RdbcString::from("<other/>")).await.is_err(),
        "SQLXML 写入机会只能消费一次"
    );
    xml.free().await.expect("释放 SQLXML");
    xml.free().await.expect("重复 free 必须幂等");
    assert!(xml.string().await.is_err(), "free 后禁止读取");

    // setCharacterStream：writer 关闭后内容才可读取。
    let mut character_xml = connection.create_sql_xml().await.expect("字符流 SQLXML");
    let writer = character_xml
        .set_character_stream()
        .await
        .expect("创建字符 writer");
    writer
        .write_str("<character>国</character>")
        .expect("写入 UTF-16 字符");
    assert!(
        character_xml.validate_for_binding().await.is_err(),
        "writer 未关闭时 SQLXML 不得绑定"
    );
    writer.close().expect("关闭字符 writer");
    character_xml
        .validate_for_binding()
        .await
        .expect("writer 关闭后 SQLXML 可以绑定");
    assert_eq!(
        character_xml
            .string()
            .await
            .expect("读取字符流写入结果")
            .to_rust_string()
            .expect("UTF-16 转 UTF-8"),
        "<character>国</character>"
    );

    // setBinaryStream/getBinaryStream：UTF-8 字节与字符视图保持一致。
    let mut binary_xml = connection.create_sql_xml().await.expect("二进制 SQLXML");
    let output = binary_xml
        .set_binary_stream()
        .await
        .expect("创建字节输出流");
    output
        .write("<binary>ok</binary>".as_bytes())
        .expect("写入 XML 字节");
    output.close().expect("关闭字节输出流");
    let input = binary_xml.binary_stream().await.expect("读取 XML 字节流");
    assert_eq!(
        input.read_to_end().expect("读尽 XML 字节"),
        "<binary>ok</binary>".as_bytes()
    );

    // getCharacterStream 直接读取 setString 设置的文本。
    let mut reader_xml = connection.create_sql_xml().await.expect("字符读取 SQLXML");
    reader_xml
        .set_string(&RdbcString::from("<reader>stream</reader>"))
        .await
        .expect("写入待读取文本");
    let reader: RdbcReader = reader_xml
        .character_stream()
        .await
        .expect("创建字符 reader");
    assert_eq!(
        reader.read_to_string().expect("读尽 XML 字符"),
        "<reader>stream</reader>"
    );

    let mut jaxp_xml = connection.create_sql_xml().await.expect("JAXP 探针 SQLXML");
    assert!(
        jaxp_xml.source(None).await.is_err(),
        "无 JAXP Source 实现时必须精确拒绝"
    );
    assert!(
        jaxp_xml.result(None).await.is_err(),
        "无 JAXP Result 实现时必须精确拒绝"
    );
}

#[tokio::test]
async fn sqlite_native_sql_preserves_driver_input_without_rewriting() {
    let mut connection = real_sqlite().await;
    // nativeSQL 由驱动定义；当前 SQLx 适配器不做猜测性方言重写。
    let sql = "{call example_proc(?)} -- JDBC escape must stay unchanged";
    assert_eq!(
        connection
            .native_sql(sql)
            .await
            .expect("nativeSQL 必须可用"),
        sql
    );
}
