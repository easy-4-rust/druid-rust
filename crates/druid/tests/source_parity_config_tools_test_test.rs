#![allow(deprecated)]
//! Java `ConfigToolsTest`（ConfigTools 加密/解密往返）的来源语义对照测试。
//!
//! 对应 Java: core/src/test/java/com/alibaba/druid/bvt/filter/config/ConfigToolsTest.java
//!
//! Java 断言 `ConfigTools.encrypt(plainText)` 后 `decrypt` 还原原文，以及
//! `genKeyPair(512/1024)` 产生私钥加密 + 公钥解密的往返。Java 的 plainText
//! 来自 `new Random().nextLong()`（非确定性），契约是"任意明文可还原"，
//! Rust 取同一固定代表性明文逐字符保留。密钥对生成按 Java 同一 512/1024
//! 位参数。明文字符串逐字符照抄 Java 源码。

use druid::core::ConfigTools;

/// 对应 Java: ConfigToolsTest#test_0
#[test]
fn config_tools_test_test_0() {
    let plain_text = "abcdef";
    let cipher_text =
        ConfigTools::encrypt(plain_text).expect("Java ConfigTools.encrypt must not throw");
    let decipher_text = ConfigTools::decrypt(Some(&cipher_text))
        .expect("Java ConfigTools.decrypt must not throw")
        .expect("Java decrypt returns the plain text");
    assert_eq!(plain_text, decipher_text, "encrypt/decrypt must round-trip");
}

/// 对应 Java: ConfigToolsTest#test_genKeys
#[test]
fn config_tools_test_test_gen_keys() {
    let plain_text = "abcdef";
    let keys =
        ConfigTools::gen_key_pair(512).expect("Java ConfigTools.genKeyPair(512) must not throw");
    let [private_key, public_key] = keys;
    let cipher_text = ConfigTools::encrypt_with_key_text(Some(private_key.as_str()), plain_text)
        .expect("Java ConfigTools.encrypt(privateKey, plainText) must not throw");
    let decipher_text = ConfigTools::decrypt_with_public_key_text(
        Some(public_key.as_str()),
        Some(cipher_text.as_str()),
    )
    .expect("Java ConfigTools.decrypt(publicKey, cipherText) must not throw")
    .expect("Java decrypt returns the plain text");
    assert_eq!(plain_text, decipher_text, "genKeyPair(512) must round-trip");
}

/// 对应 Java: ConfigToolsTest#test_genKeys1024
#[test]
fn config_tools_test_test_gen_keys1024() {
    let plain_text = "abcdef";
    let keys =
        ConfigTools::gen_key_pair(1024).expect("Java ConfigTools.genKeyPair(1024) must not throw");
    let [private_key, public_key] = keys;
    let cipher_text = ConfigTools::encrypt_with_key_text(Some(private_key.as_str()), plain_text)
        .expect("Java ConfigTools.encrypt(privateKey, plainText) must not throw");
    let decipher_text = ConfigTools::decrypt_with_public_key_text(
        Some(public_key.as_str()),
        Some(cipher_text.as_str()),
    )
    .expect("Java ConfigTools.decrypt(publicKey, cipherText) must not throw")
    .expect("Java decrypt returns the plain text");
    assert_eq!(
        plain_text, decipher_text,
        "genKeyPair(1024) must round-trip"
    );
}
