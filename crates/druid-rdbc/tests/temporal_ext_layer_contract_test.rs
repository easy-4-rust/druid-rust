//! `java.sql.Date` / `java.sql.Time` / `java.sql.Timestamp` 家族的
//! logical_proxy 与 adapter 分层证据。
//!
//! 分层语义严格按 OpenSpec `rdbc-jdbc-method-conformance` 的事实源：
//!
//! - **logical_proxy**：Java 方法由 canonical 扩展 trait
//!   `druid_rdbc::types::DateExt` / `TimeExt` / `TimestampExt` 代理暴露。
//!   这三个 trait 对具体载体类型（chrono `NaiveDate` / `NaiveTime` / `NaiveDateTime`）
//!   有 blanket impl。本文件的 logical_proxy 驱动函数全部使用 **impl Trait 约束**
//!   （`value: &mut impl DateExt` 等）的泛型函数：实例方法经 canonical trait
//!   约束解析真实调用并断言；静态构造入口经 canonical trait 的 UFCS 路径
//!   （`<NaiveDate as DateExt>::new_date` 等）真实调用并断言。
//! - **adapter**：同一方法在**具体值类型**上真实执行并被驱动断言。
//!   本文件直接对 chrono `NaiveDateTime` / `NaiveDate` / `NaiveTime` 值调用同一套
//!   扩展方法，断言精确返回值。
//!
//! 每个被登记的 identity 的 Java 方法都在被引用的测试函数里被真实调用并断言；
//! 没有真实调用/断言的方法不会被登记为 PASS。

use std::cmp::Ordering;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use druid_rdbc::types::{DateExt, TimeExt, TimestampExt};

/// 构造 2024-01-02 的本地日期时间载体。
fn timestamp(hour: u32, minute: u32, second: u32, nanos: u32) -> NaiveDateTime {
    NaiveDate::from_ymd_opt(2024, 1, 2)
        .unwrap()
        .and_hms_nano_opt(hour, minute, second, nanos)
        .unwrap()
}

/// logical_proxy：经 impl Trait 约束驱动全部 `java.sql.Timestamp` 方法。
///
/// 被引用为本家族 Timestamp 各 identity 的 logical_proxy 证据：实例方法
/// （`get_nanos` / `set_nanos` / `to_jdbc_string` / `to_local_date_time` /
/// `to_instant` / `after` / `before` / `compare_to` / `compare_to_date` /
/// `equals_timestamp` / `equals_object` / `hash_code` / `set_time` / `get_time`）
/// 经 `impl TimestampExt` 的 canonical trait 约束解析；静态入口
/// （`new_timestamp` / `new_timestamp_from_millis` / `value_of` /
/// `value_of_local_date_time` / `from_instant`）经 canonical trait 的 UFCS 路径
/// `<NaiveDateTime as TimestampExt>::…` 真实调用。
/// 由 [`timestamp_ext_canonical_trait_bound_drives_all_methods`] 真实执行。
fn drive_timestamp_ext_through_canonical_trait(value: &mut impl TimestampExt) {
    // Timestamp#<init>(int,int,int,int,int,int,int)：year-1900、month-1 约定。
    let constructed =
        <NaiveDateTime as TimestampExt>::new_timestamp(124, 0, 2, 3, 4, 5, 123_456_789).unwrap();
    assert_eq!(constructed, timestamp(3, 4, 5, 123_456_789));

    // Timestamp#<init>(long)：epoch 毫秒构造，精度截断到毫秒。
    let from_millis =
        <NaiveDateTime as TimestampExt>::new_timestamp_from_millis(1_704_135_845_100).unwrap();
    assert_eq!(from_millis.get_time().unwrap(), 1_704_135_845_100);

    // getNanos / setNanos：纳秒往返与越界拒绝。
    assert_eq!(value.get_nanos(), 123_456_789);
    value.set_nanos(1).unwrap();
    assert_eq!(value.get_nanos(), 1);
    assert!(value.set_nanos(1_000_000_000).is_err());
    assert!(value.set_nanos(-1).is_err());
    value.set_nanos(123_456_789).unwrap();

    // toString：纳秒左补零九位后裁掉末尾零。
    assert_eq!(value.to_jdbc_string(), "2024-01-02 03:04:05.123456789");

    // valueOf(String)：宽松格式解析、小数右补零、非法格式拒绝。
    assert_eq!(
        <NaiveDateTime as TimestampExt>::value_of("2024-1-2 3:4:5.12")
            .unwrap()
            .get_nanos(),
        120_000_000
    );
    assert_eq!(
        <NaiveDateTime as TimestampExt>::value_of("2024-01-02 03:04:05")
            .unwrap()
            .to_jdbc_string(),
        "2024-01-02 03:04:05.0"
    );
    assert!(<NaiveDateTime as TimestampExt>::value_of("2024-01-02").is_err());

    // valueOf(LocalDateTime)：恒等构造。
    assert_eq!(
        <NaiveDateTime as TimestampExt>::value_of_local_date_time(timestamp(3, 4, 5, 123_456_789)),
        timestamp(3, 4, 5, 123_456_789)
    );

    // toLocalDateTime：恒等本地视图。
    assert_eq!(value.to_local_date_time(), timestamp(3, 4, 5, 123_456_789));

    // toInstant / from(Instant)：瞬时值往返。
    let instant = value.to_instant().unwrap();
    assert_eq!(instant.timestamp_subsec_nanos(), 123_456_789);
    assert_eq!(
        <NaiveDateTime as TimestampExt>::from_instant(instant).unwrap(),
        timestamp(3, 4, 5, 123_456_789)
    );

    // after / before / compareTo(Timestamp)：先毫秒后纳秒。
    let smaller = timestamp(3, 4, 5, 100_000_000);
    let larger = timestamp(3, 4, 5, 200_000_000);
    assert!(!value.before(&smaller).unwrap());
    assert!(value.after(&smaller).unwrap());
    assert!(!value.after(&larger).unwrap());
    assert!(value.before(&larger).unwrap());
    assert_eq!(value.compare_to(&smaller).unwrap(), Ordering::Greater);
    assert_eq!(value.compare_to(&larger).unwrap(), Ordering::Less);
    let same_millis = timestamp(3, 4, 5, 100_000_999);
    assert_eq!(
        smaller.compare_to(&same_millis).unwrap(),
        Ordering::Less,
        "同一秒内毫秒相同、只有纳秒不同的两个值按纳秒继续排序"
    );
    assert_eq!(
        value.compare_to(&timestamp(3, 4, 5, 123_456_000)).unwrap(),
        Ordering::Greater,
        "毫秒相同后按纳秒继续比较"
    );

    // compareTo(java.util.Date)：只保留毫秒精度。
    assert_eq!(
        smaller.compare_to_date(&same_millis).unwrap(),
        Ordering::Equal
    );
    assert_eq!(smaller.compare_to_date(&larger).unwrap(), Ordering::Less);
    assert_eq!(larger.compare_to_date(&smaller).unwrap(), Ordering::Greater);

    // equals(Timestamp) / equals(Object)：同一毫秒同一纳秒才相等。
    let same = timestamp(3, 4, 5, 100_000_000);
    assert!(smaller.equals_timestamp(&same).unwrap());
    assert!(smaller.equals_object(&same).unwrap());
    assert!(!smaller.equals_timestamp(&same_millis).unwrap());
    assert!(!smaller.equals_timestamp(&larger).unwrap());

    // hashCode：只由毫秒决定，纳秒不参与。
    assert_eq!(smaller.hash_code().unwrap(), same.hash_code().unwrap());
    assert_eq!(
        smaller.hash_code().unwrap(),
        same_millis.hash_code().unwrap()
    );
    assert_ne!(smaller.hash_code().unwrap(), larger.hash_code().unwrap());
    assert_eq!(
        value.hash_code().unwrap(),
        timestamp(3, 4, 5, 123_456_000).hash_code().unwrap()
    );

    // setTime(long)：重置毫秒并把毫秒余数放进纳秒字段。
    value.set_time(1_704_135_845_100).unwrap();
    assert_eq!(value.get_time().unwrap(), 1_704_135_845_100);
    value.set_time(1_234).unwrap();
    assert_eq!(value.get_time().unwrap(), 1_234);
    assert_eq!(value.get_nanos(), 234_000_000);
    value.set_time(-1).unwrap();
    assert_eq!(value.get_time().unwrap(), -1);
}

/// 执行 logical_proxy 驱动：blanket impl 让 `NaiveDateTime` 满足约束。
#[test]
fn timestamp_ext_canonical_trait_bound_drives_all_methods() {
    let mut value = timestamp(3, 4, 5, 123_456_789);
    drive_timestamp_ext_through_canonical_trait(&mut value);
}

/// adapter：同一套 `java.sql.Timestamp` 语义在具体 `NaiveDateTime` 值上真实执行。
#[test]
fn timestamp_ext_adapter_executes_on_concrete_naive_date_time() {
    // Timestamp#<init>(int,...)。
    let mut value = NaiveDateTime::new_timestamp(124, 0, 2, 3, 4, 5, 123_456_789).unwrap();
    assert_eq!(value, timestamp(3, 4, 5, 123_456_789));
    // Timestamp#<init>(long)。
    let from_millis = NaiveDateTime::new_timestamp_from_millis(1_704_135_845_100).unwrap();
    assert_eq!(from_millis.get_time().unwrap(), 1_704_135_845_100);

    // getNanos / setNanos。
    assert_eq!(value.get_nanos(), 123_456_789);
    value.set_nanos(1).unwrap();
    assert_eq!(value.get_nanos(), 1);
    assert!(value.set_nanos(1_000_000_000).is_err());
    value.set_nanos(123_456_789).unwrap();

    // toString。
    assert_eq!(value.to_jdbc_string(), "2024-01-02 03:04:05.123456789");

    // valueOf(String)。
    assert_eq!(
        NaiveDateTime::value_of("2024-1-2 3:4:5.12")
            .unwrap()
            .get_nanos(),
        120_000_000
    );
    assert_eq!(
        NaiveDateTime::value_of("2024-01-02 03:04:05")
            .unwrap()
            .to_jdbc_string(),
        "2024-01-02 03:04:05.0"
    );
    assert!(NaiveDateTime::value_of("2024-01-02").is_err());

    // valueOf(LocalDateTime) / toLocalDateTime。
    assert_eq!(NaiveDateTime::value_of_local_date_time(value), value);
    assert_eq!(value.to_local_date_time(), value);

    // toInstant / from(Instant)。
    let instant = value.to_instant().unwrap();
    assert_eq!(instant.timestamp_subsec_nanos(), 123_456_789);
    assert_eq!(NaiveDateTime::from_instant(instant).unwrap(), value);

    // after / before / compareTo(Timestamp) / compareTo(java.util.Date)。
    let smaller = timestamp(3, 4, 5, 100_000_000);
    let larger = timestamp(3, 4, 5, 200_000_000);
    assert!(smaller.before(&larger).unwrap());
    assert!(larger.after(&smaller).unwrap());
    assert_eq!(smaller.compare_to(&larger).unwrap(), Ordering::Less);
    assert_eq!(larger.compare_to(&smaller).unwrap(), Ordering::Greater);
    let same_millis = timestamp(3, 4, 5, 100_000_999);
    assert_eq!(
        smaller.compare_to_date(&same_millis).unwrap(),
        Ordering::Equal
    );
    assert_eq!(smaller.compare_to_date(&larger).unwrap(), Ordering::Less);

    // equals(Timestamp) / equals(Object) / hashCode。
    let same = timestamp(3, 4, 5, 100_000_000);
    assert!(smaller.equals_timestamp(&same).unwrap());
    assert!(smaller.equals_object(&same).unwrap());
    assert!(!smaller.equals_timestamp(&same_millis).unwrap());
    assert_eq!(smaller.hash_code().unwrap(), same.hash_code().unwrap());
    assert_ne!(smaller.hash_code().unwrap(), larger.hash_code().unwrap());

    // setTime(long)。
    let mut reset = timestamp(3, 4, 5, 999_999_999);
    reset.set_time(1_704_135_845_100).unwrap();
    assert_eq!(reset.get_time().unwrap(), 1_704_135_845_100);
    reset.set_time(1_234).unwrap();
    assert_eq!(reset.get_time().unwrap(), 1_234);
    assert_eq!(reset.get_nanos(), 234_000_000);
}

/// logical_proxy：经 impl Trait 约束驱动全部 `java.sql.Date` 方法。
///
/// 被引用为本家族 Date 各 identity 的 logical_proxy 证据：实例方法
/// （`to_jdbc_string` / `to_local_date` / `to_instant` / `set_time` / `get_hours` /
/// `get_minutes` / `get_seconds` / `set_hours` / `set_minutes` / `set_seconds`）
/// 经 `impl DateExt` 的 canonical trait 约束解析；静态入口（`new_date` /
/// `new_date_from_millis` / `value_of` / `value_of_local_date`）经 canonical trait
/// 的 UFCS 路径 `<NaiveDate as DateExt>::…` 真实调用。
/// 由 [`date_ext_canonical_trait_bound_drives_all_methods`] 真实执行。
#[allow(deprecated)]
fn drive_date_ext_through_canonical_trait(value: &mut impl DateExt) {
    // Date#<init>(int,int,int)：year-1900、month-1 约定与宽松日历进位。
    let constructed = <NaiveDate as DateExt>::new_date(124, 0, 2).unwrap();
    assert_eq!(constructed, NaiveDate::from_ymd_opt(2024, 1, 2).unwrap());
    assert_eq!(
        <NaiveDate as DateExt>::new_date(124, 1, 30).unwrap(),
        NaiveDate::from_ymd_opt(2024, 3, 1).unwrap()
    );

    // Date#<init>(long)：epoch 毫秒取本地日期；setTime 替换本地日期后与同一
    // 毫秒的构造结果一致（同一进程时区，断言与时区无关）。
    let from_millis = <NaiveDate as DateExt>::new_date_from_millis(1_704_135_845_100).unwrap();
    value.set_time(1_704_135_845_100).unwrap();
    assert_eq!(value.to_jdbc_string(), from_millis.to_jdbc_string());

    // toString：yyyy-mm-dd（构造入口直接给定本地字段，与时区无关）。
    assert_eq!(constructed.to_jdbc_string(), "2024-01-02");

    // valueOf(String)：宽松解析与非法格式拒绝。
    assert_eq!(
        <NaiveDate as DateExt>::value_of("2024-1-2").unwrap(),
        NaiveDate::from_ymd_opt(2024, 1, 2).unwrap()
    );
    assert!(<NaiveDate as DateExt>::value_of("2024-13-01").is_err());
    assert!(<NaiveDate as DateExt>::value_of("01-02-03").is_err());

    // valueOf(LocalDate)：恒等构造。
    let local = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
    assert_eq!(<NaiveDate as DateExt>::value_of_local_date(local), local);

    // toLocalDate：恒等本地视图（与同一毫秒的构造结果一致）。
    assert_eq!(value.to_local_date(), from_millis);

    // toInstant：JDK 8 抛 UnsupportedOperationException，返回精确不支持错误。
    let error = value.to_instant().unwrap_err();
    assert!(matches!(
        error,
        druid_rdbc::RdbcError::UnsupportedOperation { operation }
            if operation == "java.sql.Date#toInstant"
    ));

    // getHours / getMinutes / getSeconds：JDK 8 抛 IllegalArgumentException。
    assert!(matches!(
        value.get_hours(),
        Err(druid_rdbc::RdbcError::InvalidArgument(_))
    ));
    assert!(value.get_minutes().is_err());
    assert!(value.get_seconds().is_err());

    // setHours / setMinutes / setSeconds：同样拒绝且不修改原值。
    let before = value.to_jdbc_string();
    assert!(value.set_hours(1).is_err());
    assert!(value.set_minutes(1).is_err());
    assert!(value.set_seconds(1).is_err());
    assert_eq!(value.to_jdbc_string(), before);
}

/// 执行 logical_proxy 驱动：blanket impl 让 `NaiveDate` 满足约束。
#[test]
fn date_ext_canonical_trait_bound_drives_all_methods() {
    let mut value = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
    drive_date_ext_through_canonical_trait(&mut value);
}

/// adapter：同一套 `java.sql.Date` 语义在具体 `NaiveDate` 值上真实执行。
#[test]
#[allow(deprecated)]
fn date_ext_adapter_executes_on_concrete_naive_date() {
    // Date#<init>(int,int,int)。
    let value = NaiveDate::new_date(124, 0, 2).unwrap();
    assert_eq!(value, NaiveDate::from_ymd_opt(2024, 1, 2).unwrap());
    assert_eq!(
        NaiveDate::new_date(124, 1, 30).unwrap(),
        NaiveDate::from_ymd_opt(2024, 3, 1).unwrap()
    );

    // Date#<init>(long) 与 setTime(long)。
    let mut reset = NaiveDate::new_date(120, 5, 15).unwrap();
    reset.set_time(1_704_135_845_100).unwrap();
    assert_eq!(
        reset,
        NaiveDate::new_date_from_millis(1_704_135_845_100).unwrap()
    );

    // toString。
    assert_eq!(value.to_jdbc_string(), "2024-01-02");

    // valueOf(String)。
    assert_eq!(
        NaiveDate::value_of("2024-1-2").unwrap(),
        NaiveDate::from_ymd_opt(2024, 1, 2).unwrap()
    );
    assert!(NaiveDate::value_of("2024-13-01").is_err());
    assert!(NaiveDate::value_of("01-02-03").is_err());

    // valueOf(LocalDate) / toLocalDate。
    let local = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
    assert_eq!(NaiveDate::value_of_local_date(local), local);
    assert_eq!(value.to_local_date(), local);

    // toInstant。
    let error = value.to_instant().unwrap_err();
    assert!(matches!(
        error,
        druid_rdbc::RdbcError::UnsupportedOperation { operation }
            if operation == "java.sql.Date#toInstant"
    ));

    // 废弃时刻访问器与修改器。
    let mut mutable = NaiveDate::new_date(124, 0, 2).unwrap();
    assert!(mutable.get_hours().is_err());
    assert!(mutable.get_minutes().is_err());
    assert!(mutable.get_seconds().is_err());
    let before = mutable;
    assert!(mutable.set_hours(1).is_err());
    assert!(mutable.set_minutes(1).is_err());
    assert!(mutable.set_seconds(1).is_err());
    assert_eq!(mutable, before);
}

/// logical_proxy：经 impl Trait 约束驱动全部 `java.sql.Time` 方法。
///
/// 被引用为本家族 Time 各 identity 的 logical_proxy 证据：实例方法
/// （`to_jdbc_string` / `to_local_time` / `to_instant` / `set_time` / `get_year` /
/// `get_month` / `get_day` / `get_date` / `set_year` / `set_month` / `set_date`）
/// 经 `impl TimeExt` 的 canonical trait 约束解析；静态入口（`new_time` /
/// `new_time_from_millis` / `value_of` / `value_of_local_time`）经 canonical trait
/// 的 UFCS 路径 `<NaiveTime as TimeExt>::…` 真实调用。
/// 由 [`time_ext_canonical_trait_bound_drives_all_methods`] 真实执行。
#[allow(deprecated)]
fn drive_time_ext_through_canonical_trait(value: &mut impl TimeExt) {
    // Time#<init>(int,int,int)：字段构造与宽松日历进位。
    let constructed = <NaiveTime as TimeExt>::new_time(3, 4, 5).unwrap();
    assert_eq!(constructed, NaiveTime::from_hms_opt(3, 4, 5).unwrap());
    assert_eq!(
        <NaiveTime as TimeExt>::new_time(25, 0, 0).unwrap(),
        NaiveTime::from_hms_opt(1, 0, 0).unwrap()
    );

    // Time#<init>(long)：epoch 毫秒取本地时刻；setTime 替换本地时刻后与同一
    // 毫秒的构造结果一致（同一进程时区，断言与时区无关）。
    let from_millis = <NaiveTime as TimeExt>::new_time_from_millis(1_704_135_845_100).unwrap();
    value.set_time(1_704_135_845_100).unwrap();
    assert_eq!(value.to_jdbc_string(), from_millis.to_jdbc_string());

    // toString：hh:mm:ss（构造入口直接给定本地字段，与时区无关）。
    assert_eq!(constructed.to_jdbc_string(), "03:04:05");

    // setTime(long) 后与同一毫秒的构造结果文本一致。
    let millis = 3 * 3_600_000 + 4 * 60_000 + 5_000;
    value.set_time(millis).unwrap();
    let same_millis_view = <NaiveTime as TimeExt>::new_time_from_millis(millis).unwrap();
    assert_eq!(value.to_jdbc_string(), same_millis_view.to_jdbc_string());

    // valueOf(String)：宽松解析与非法格式拒绝。
    assert_eq!(
        <NaiveTime as TimeExt>::value_of("3:4:5").unwrap(),
        NaiveTime::from_hms_opt(3, 4, 5).unwrap()
    );
    assert!(<NaiveTime as TimeExt>::value_of("12:34").is_err());
    assert!(<NaiveTime as TimeExt>::value_of("12:34:5a").is_err());

    // valueOf(LocalTime)：恒等构造。
    let local = NaiveTime::from_hms_opt(3, 4, 5).unwrap();
    assert_eq!(<NaiveTime as TimeExt>::value_of_local_time(local), local);

    // toLocalTime：恒等本地视图（上面 setTime 后的本地时刻视图）。
    assert_eq!(value.to_local_time(), same_millis_view);

    // toInstant：JDK 8 抛 UnsupportedOperationException。
    let error = value.to_instant().unwrap_err();
    assert!(matches!(
        error,
        druid_rdbc::RdbcError::UnsupportedOperation { operation }
            if operation == "java.sql.Time#toInstant"
    ));

    // getYear / getMonth / getDay / getDate：JDK 8 抛 IllegalArgumentException。
    assert!(matches!(
        value.get_year(),
        Err(druid_rdbc::RdbcError::InvalidArgument(_))
    ));
    assert!(value.get_month().is_err());
    assert!(value.get_day().is_err());
    assert!(value.get_date().is_err());

    // setYear / setMonth / setDate：同样拒绝且不修改原值。
    let before = value.to_jdbc_string();
    assert!(value.set_year(2024).is_err());
    assert!(value.set_month(1).is_err());
    assert!(value.set_date(2).is_err());
    assert_eq!(value.to_jdbc_string(), before);
}

/// 执行 logical_proxy 驱动：blanket impl 让 `NaiveTime` 满足约束。
#[test]
fn time_ext_canonical_trait_bound_drives_all_methods() {
    let mut value = NaiveTime::from_hms_opt(3, 4, 5).unwrap();
    drive_time_ext_through_canonical_trait(&mut value);
}

/// adapter：同一套 `java.sql.Time` 语义在具体 `NaiveTime` 值上真实执行。
#[test]
#[allow(deprecated)]
fn time_ext_adapter_executes_on_concrete_naive_time() {
    // Time#<init>(int,int,int)。
    let value = NaiveTime::new_time(3, 4, 5).unwrap();
    assert_eq!(value, NaiveTime::from_hms_opt(3, 4, 5).unwrap());
    assert_eq!(
        NaiveTime::new_time(25, 0, 0).unwrap(),
        NaiveTime::from_hms_opt(1, 0, 0).unwrap()
    );

    // Time#<init>(long) 与 setTime(long)。
    let mut reset = NaiveTime::new_time(12, 0, 0).unwrap();
    reset.set_time(1_704_135_845_100).unwrap();
    assert_eq!(
        reset.to_jdbc_string(),
        NaiveTime::new_time_from_millis(1_704_135_845_100)
            .unwrap()
            .to_jdbc_string()
    );

    // toString。
    assert_eq!(value.to_jdbc_string(), "03:04:05");

    // valueOf(String)。
    assert_eq!(
        NaiveTime::value_of("3:4:5").unwrap(),
        NaiveTime::from_hms_opt(3, 4, 5).unwrap()
    );
    assert!(NaiveTime::value_of("12:34").is_err());
    assert!(NaiveTime::value_of("12:34:5a").is_err());

    // valueOf(LocalTime) / toLocalTime。
    let local = NaiveTime::from_hms_opt(3, 4, 5).unwrap();
    assert_eq!(NaiveTime::value_of_local_time(local), local);
    assert_eq!(value.to_local_time(), local);

    // toInstant。
    let error = value.to_instant().unwrap_err();
    assert!(matches!(
        error,
        druid_rdbc::RdbcError::UnsupportedOperation { operation }
            if operation == "java.sql.Time#toInstant"
    ));

    // 废弃日期访问器与修改器。
    let mut mutable = NaiveTime::new_time(3, 4, 5).unwrap();
    assert!(mutable.get_year().is_err());
    assert!(mutable.get_month().is_err());
    assert!(mutable.get_day().is_err());
    assert!(mutable.get_date().is_err());
    let before = mutable;
    assert!(mutable.set_year(2024).is_err());
    assert!(mutable.set_month(1).is_err());
    assert!(mutable.set_date(2).is_err());
    assert_eq!(mutable, before);
}
