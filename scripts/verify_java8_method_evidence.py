#!/usr/bin/env python3
"""Fail-closed checks for Java 8 JDBC method evidence and precise negative claims."""

from __future__ import annotations

import argparse
import csv
import hashlib
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
FIELDS = (
    "identity", "owner", "name", "parameters", "rust_type_entry", "rust_method_entry",
    "spec_scenario", "batch", "backend", "declaration", "contract", "adapter",
    "logical_proxy", "real_db", "capability", "rust_source", "rust_source_sha256",
    "positive_evidence", "positive_evidence_sha256", "unsupported_evidence",
    "unsupported_evidence_sha256", "unsupported_result", "not_run_reason",
)
LAYERS = ("declaration", "contract", "adapter", "logical_proxy", "real_db")
VALID_STATES = {"UNASSESSED", "PASS", "FAIL", "NOT_RUN", "NOT_APPLICABLE"}
# MC-08 收窄分支（openspec change rowset-client-only-realdb-disposition）的判定测试
# 引用格式：not_run_reason 中必须出现 "real_db covered by <file>#<symbol>"。
DISPOSITION_REFERENCE_PATTERN = re.compile(r"real_db covered by (\S+)")
# 该分支是收窄白名单：仅 javax.sql.RowSet 家族可用（Statement/Connection/ResultSet
# 与执行配置 setMaxRows/setMaxFieldSize/setQueryTimeout 必须维持真实 real_db 证据）。
DISPOSITION_ALLOWED_OWNER = "javax.sql.RowSet"
# real_db PASS 的证据必须 rooted 于真实数据库：被引用函数体直接出现连接/执行标记，
# 或经同文件 helper 调用闭包传递到这样的函数。该门禁来自 2026-11-12 审计事故——
# 当时 647/944 条 real_db PASS 引用的纯内存契约测试完全不造成任何数据库交互。
REAL_DB_MARK_PATTERN = re.compile(
    r"SqlxConnectionFactory|sqlite::memory:|jdbc_agent|JdbcAgentConnectionFactory|"
    r"DRUID_JDBC_AGENT_JAR|DRUID_JDBC_DRIVER_JAR|postgres://|mysql://|"
    r"\bh2\b|\bH2\b|connection_factory|SqlitePool"
)
_FUNCTION_BODY_CACHE: dict[str, dict[str, str]] = {}
_ROOTED_CACHE: dict[str, set[str]] = {}


class EvidenceError(ValueError):
    """Invalid or unsupported evidence claim."""


def disposition_reference(reason: str) -> str:
    """Extract the ``file#symbol`` disposition test reference from a not_run_reason note.

    参考 ledger 既有惯例（apply 脚本写 ``real_db covered by <ref>.``），末尾的
    ``.`` / ``;`` 标点属于句子结构，不属于引用本身。
    """
    match = DISPOSITION_REFERENCE_PATTERN.search(reason)
    if not match:
        return ""
    return match.group(1).rstrip(".;")


def read_rows(path: Path) -> list[dict[str, str]]:
    with path.open(encoding="utf-8", newline="") as source:
        return list(csv.DictReader((line for line in source if not line.startswith("#")), delimiter="\t"))


def evidence_exists(reference: str) -> bool:
    if not reference:
        return False
    file_name, separator, symbol = reference.partition("#")
    path = (ROOT / file_name).resolve()
    if ROOT.resolve() not in path.parents or not path.is_file():
        return False
    if separator:
        text = path.read_text(encoding="utf-8", errors="replace")
        return bool(re.search(rf"\b(?:async\s+)?fn\s+{re.escape(symbol)}\s*\(", text))
    return True


def function_bodies(path: Path) -> dict[str, str]:
    """Parse ``fn_name -> brace body`` for a Rust source file (cached per path)."""
    key = str(path.resolve())
    if key not in _FUNCTION_BODY_CACHE:
        text = path.read_text(encoding="utf-8", errors="replace")
        bodies: dict[str, str] = {}
        for match in re.finditer(r"\b(?:async\s+)?fn\s+([a-z_0-9]+)\s*[(<]", text):
            start = text.find("{", match.end())
            if start < 0:
                continue
            depth = 0
            for index in range(start, len(text)):
                if text[index] == "{":
                    depth += 1
                elif text[index] == "}":
                    depth -= 1
                    if depth == 0:
                        bodies[match.group(1)] = text[start:index + 1]
                        break
        _FUNCTION_BODY_CACHE[key] = bodies
    return _FUNCTION_BODY_CACHE[key]


def rooted_functions(path: Path) -> set[str]:
    """Functions whose body reaches a real-database fixture, directly or via same-file helpers."""
    key = str(path.resolve())
    if key not in _ROOTED_CACHE:
        bodies = function_bodies(path)
        rooted = {name for name, body in bodies.items() if REAL_DB_MARK_PATTERN.search(body)}
        # 文件内调用图闭包：helper 若调用了 rooted 函数，它本身也算 rooted
        # （real_db 证据经常是 test -> open_h2/make_pooled/seed_* -> 连接）。
        # 反图 BFS：先一次性抽出每个函数调用的标识符，再按 rooted 集合向外扩散，
        # 避免 O(N·R²) 的正则重扫（sqlite real_db 文件有数百个函数）。
        callers: dict[str, set[str]] = {}
        for name, body in bodies.items():
            for callee in re.findall(r"\b([a-z_][a-z_0-9]*)\s*\(", body):
                if callee != name:
                    callers.setdefault(callee, set()).add(name)
        queue = list(rooted)
        while queue:
            current = queue.pop()
            for caller in callers.get(current, ()):
                if caller not in rooted:
                    rooted.add(caller)
                    queue.append(caller)
        _ROOTED_CACHE[key] = rooted
    return _ROOTED_CACHE[key]


def real_db_rooted(reference: str) -> tuple[bool, str]:
    """Check that a ``file#symbol`` real_db reference actually reaches a database.

    返回 (是否 rooted, 原因)。原因非空时用于 fail-closed 报错文本。
    """
    file_name, separator, symbol = reference.partition("#")
    if not separator or not symbol:
        return False, "reference lacks a test symbol"
    path = (ROOT / file_name).resolve()
    if ROOT.resolve() not in path.parents or not path.is_file():
        return False, "reference file is missing"
    if symbol not in function_bodies(path):
        return False, "reference symbol is missing"
    if symbol in rooted_functions(path):
        return True, ""
    return False, "cited function and its same-file helpers never touch a real database"


def specification_exists(reference: str) -> bool:
    """Resolve an exact requirement ID inside the repository's OpenSpec fact source."""
    file_name, separator, requirement = reference.partition("#")
    relative = Path(file_name)
    if (not separator or relative.is_absolute() or ".." in relative.parts
            or len(relative.parts) != 2 or relative.name != "spec.md"
            or not re.fullmatch(r"[A-Z]+-\d+", requirement)):
        return False
    directory = (ROOT / "openspec/specs").resolve()
    path = (directory / relative).resolve()
    if directory not in path.parents or not path.is_file():
        return False
    headings = re.findall(r"^### Requirement: " + re.escape(requirement) + r"(?:[ \t].*)?$",
                          path.read_text(encoding="utf-8"), re.MULTILINE)
    return len(headings) == 1


def file_digest(reference: str) -> str:
    """Hash an evidence reference's file, ignoring any #test selector."""
    path = (ROOT / reference.partition("#")[0]).resolve()
    if ROOT.resolve() not in path.parents or not path.is_file():
        return ""
    return hashlib.sha256(path.read_bytes()).hexdigest().upper()


def inventory_metadata(path: Path) -> tuple[str, str]:
    """Read the version marker and source commit from the frozen API denominator."""
    first_line = path.read_text(encoding="utf-8").splitlines()[0]
    match = re.fullmatch(r"# schema=([^\t]+)\tsource_commit=(.+)", first_line)
    if not match:
        raise EvidenceError("Java inventory has no recognized schema/source version header")
    return match.group(1), match.group(2)


def verify(ledger: Path, inventory: Path) -> dict[str, int]:
    ledger_header = ledger.read_text(encoding="utf-8").splitlines()[0]
    schema, source_commit = inventory_metadata(inventory)
    expected_header = (
        f"# schema=java8-method-evidence-v1\tinventory_sha256="
        f"{hashlib.sha256(inventory.read_bytes()).hexdigest().upper()}\tsource_schema={schema}"
        f"\tsource_commit={source_commit}"
    )
    if ledger_header != expected_header:
        raise EvidenceError("ledger inventory hash or source version is stale; regenerate/review evidence links")
    source_rows = read_rows(inventory)
    rows = read_rows(ledger)
    source_ids = {row["identity"] for row in source_rows}
    ledger_ids = [row.get("identity", "") for row in rows]
    if len(source_ids) != len(source_rows):
        raise EvidenceError("Java inventory has duplicate identities")
    if len(ledger_ids) != len(set(ledger_ids)):
        raise EvidenceError("evidence ledger has duplicate Java identities")
    if source_ids != set(ledger_ids):
        raise EvidenceError(f"ledger denominator mismatch: missing={len(source_ids-set(ledger_ids))}, extra={len(set(ledger_ids)-source_ids)}")
    for line, row in enumerate(rows, start=2):
        missing = [field for field in FIELDS if field not in row]
        if missing:
            raise EvidenceError(f"row {line}: missing columns {missing}")
        if any(row[field] not in VALID_STATES for field in LAYERS):
            raise EvidenceError(f"row {line}: invalid evidence layer state")
        if row["capability"] not in {"UNASSESSED", "SUPPORTED", "PARTIAL", "UNSUPPORTED", "NOT_RUN"}:
            raise EvidenceError(f"row {line}: invalid capability state")
        if row["capability"] == "UNASSESSED" and any(row[layer] != "UNASSESSED" for layer in LAYERS):
            raise EvidenceError(f"row {line}: unassessed capability cannot claim an assessed layer")
        if row["capability"] != "UNASSESSED" and not specification_exists(row["spec_scenario"]):
            raise EvidenceError(f"row {line}: missing or ambiguous OpenSpec requirement reference")
        if row["capability"] in {"SUPPORTED", "PARTIAL"}:
            if not row["rust_method_entry"] or row["rust_method_entry"] == "UNMAPPED":
                raise EvidenceError(f"row {line}: linked capability lacks Rust method mapping")
            if not evidence_exists(row["positive_evidence"]):
                raise EvidenceError(f"row {line}: linked capability lacks a positive test/evidence reference")
            if not any(row[layer] == "PASS" for layer in LAYERS):
                raise EvidenceError(f"row {line}: linked capability lacks a passed evidence layer")
        if row["capability"] == "UNSUPPORTED":
            result = row["unsupported_result"]
            if not evidence_exists(row["unsupported_evidence"]):
                raise EvidenceError(f"row {line}: unsupported capability lacks precise negative evidence")
            if not result or result in {"UNSUPPORTED", "ERROR", "0A000"}:
                raise EvidenceError(f"row {line}: unsupported claim requires an exact observable error (SQLState alone is insufficient)")
        # MC-08 收窄分支：logical_proxy=NOT_APPLICABLE 只允许两类身份，
        # 且该身份 adapter 层必须已有真实证据（fail-closed）。
        if row["logical_proxy"] == "NOT_APPLICABLE" and row["adapter"] != "NOT_APPLICABLE":
            owner = row["owner"]
            static_class = owner == "java.sql.DriverManager"
            constructor = "#<init>(" in row["identity"]
            if not (static_class or constructor):
                raise EvidenceError(
                    f"row {line}: logical_proxy NOT_APPLICABLE is restricted to the "
                    f"static-method class DriverManager and constructor identities")
            if row["adapter"] != "PASS":
                raise EvidenceError(
                    f"row {line}: logical_proxy NOT_APPLICABLE requires adapter PASS evidence")
        if row["capability"] == "NOT_RUN" and not row["not_run_reason"]:
            raise EvidenceError(f"row {line}: NOT_RUN requires a reason")
        if row["real_db"] == "NOT_APPLICABLE" and row["adapter"] != "NOT_APPLICABLE":
            # 行为方法的 real_db NOT_APPLICABLE 只允许 MC-08 收窄分支：
            # 静态 DTO/ENUM_KIND/MODULE 声明（adapter 即 NOT_APPLICABLE）之外的
            # 两条收窄分支（MC-08）：
            # 1) javax.sql.RowSet 纯客户端配置方法——not_run_reason 必须引用一条真实存在的
            #    真实执行判定测试（'real_db covered by file#symbol'）。
            # 2) java.sql.DriverManager 的非数据库入口（注册表/日志 sink/登录超时）——
            #    adapter 必须已 PASS（真实数据库无法产生可观察差异）。
            driver_manager_non_db = {
                "getDrivers()", "println(java.lang.String)", "getLogStream()",
                "setLogStream(java.io.PrintStream)", "getLogWriter()",
                "setLogWriter(java.io.PrintWriter)", "getLoginTimeout()",
                "setLoginTimeout(int)",
            }
            identity_name = row["identity"].partition("#")[2]
            driver_manager_entry = (
                row["owner"] == "java.sql.DriverManager"
                and identity_name in driver_manager_non_db
            )
            if driver_manager_entry:
                if row["adapter"] != "PASS":
                    raise EvidenceError(
                        f"row {line}: DriverManager real_db NOT_APPLICABLE requires "
                        f"adapter PASS evidence"
                    )
            else:
                if row["owner"] != DISPOSITION_ALLOWED_OWNER:
                    raise EvidenceError(
                        f"row {line}: behavioral real_db NOT_APPLICABLE is restricted to the "
                        f"{DISPOSITION_ALLOWED_OWNER} family"
                    )
                reference = disposition_reference(row["not_run_reason"])
                if not reference:
                    raise EvidenceError(
                        f"row {line}: behavioral real_db NOT_APPLICABLE requires a disposition "
                        f"test reference ('real_db covered by file#symbol') in not_run_reason"
                    )
                if not evidence_exists(reference):
                    raise EvidenceError(
                        f"row {line}: stale or missing real_db disposition test reference: {reference}"
                    )
        if row["real_db"] == "PASS":
            # 真实数据库层必须逐行可追溯并且真的连库：not_run_reason 内的引用不仅是
            # 格式要求，还必须是 rooted 于真实后端的测试（fail-closed）。
            reference = disposition_reference(row["not_run_reason"])
            if not reference:
                raise EvidenceError(
                    f"row {line}: real_db PASS requires a "
                    f"'real_db covered by file#symbol' reference in not_run_reason"
                )
            if not evidence_exists(reference):
                raise EvidenceError(
                    f"row {line}: stale or missing real_db evidence reference: {reference}"
                )
            rooted, reason = real_db_rooted(reference)
            if not rooted:
                raise EvidenceError(
                    f"row {line}: real_db evidence is not rooted in a real database "
                    f"({reason}): {reference}"
                )
        for reference in (row["positive_evidence"], row["unsupported_evidence"]):
            if reference and not evidence_exists(reference):
                raise EvidenceError(f"row {line}: stale or missing evidence reference: {reference}")
        for reference_field, hash_field in (("positive_evidence", "positive_evidence_sha256"),
                                            ("unsupported_evidence", "unsupported_evidence_sha256")):
            reference = row[reference_field]
            recorded_hash = row[hash_field]
            if reference and (not recorded_hash or file_digest(reference) != recorded_hash.upper()):
                raise EvidenceError(f"row {line}: stale evidence source hash for {reference}")
        if row["rust_source"]:
            rust_reference = row["rust_source"]
            rust_path = (ROOT / rust_reference).resolve()
            if (ROOT.resolve() not in rust_path.parents or not rust_path.is_file()
                    or file_digest(rust_reference) != row["rust_source_sha256"].upper()):
                raise EvidenceError(f"row {line}: stale or missing Rust source hash for {rust_reference}")
            if row["rust_method_entry"] and row["rust_method_entry"] != "UNMAPPED":
                rust_text = rust_path.read_text(encoding="utf-8", errors="replace")
                entry = row["rust_method_entry"]
                if entry.startswith("const:"):
                    # Java 静态常量/枚举常量：Rust 侧必须是同名 const 或枚举变体。
                    name = entry.partition(":")[2]
                    declared = re.search(rf"\bconst\s+{re.escape(name)}\b", rust_text) or re.search(
                        rf"\b{re.escape(name)}\s*,", rust_text) or re.search(
                        rf"\b{re.escape(name)}\s*\}}", rust_text)
                    if not declared:
                        raise EvidenceError(
                            f"row {line}: Rust constant {name} is absent from {rust_reference}")
                elif entry.startswith("type:"):
                    # Java #TYPE 类标记：Rust 侧必须存在同名 trait/struct/enum 类型。
                    name = entry.partition(":")[2]
                    declared = re.search(
                        rf"pub (?:trait|struct|enum)\s+{re.escape(name)}\b", rust_text)
                    if not declared:
                        raise EvidenceError(
                            f"row {line}: Rust type {name} is absent from {rust_reference}")
                elif entry.startswith("kind:"):
                    # Java #TYPE 类标记：Rust 侧由枚举变体承载该 Java 类的身份。
                    spec = entry.partition(":")[2]
                    enum_name, separator, variant_name = spec.partition("::")
                    if not separator or not variant_name:
                        raise EvidenceError(
                            f"row {line}: kind entry must be kind:<Enum>::<Variant>")
                    declared = re.search(
                        rf"pub enum\s+{re.escape(enum_name)}\b", rust_text) and re.search(
                        rf"\b{re.escape(variant_name)}\b", rust_text)
                    if not declared:
                        raise EvidenceError(
                            f"row {line}: Rust kind {enum_name}::{variant_name} is absent "
                            f"from {rust_reference}")
                else:
                    rust_method = entry.rsplit("::", 1)[-1]
                    if not re.search(rf"\bfn\s+{re.escape(rust_method)}\s*(?:<|\()", rust_text):
                        raise EvidenceError(f"row {line}: Rust method entry is absent from {rust_reference}")
        elif row["capability"] in {"SUPPORTED", "PARTIAL"}:
            raise EvidenceError(f"row {line}: linked capability lacks a Rust source file")
    return {"inventory": len(source_rows), "ledger": len(rows),
            "linked": sum(row["capability"] != "UNASSESSED" for row in rows),
            "unassessed": sum(row["capability"] == "UNASSESSED" for row in rows),
            "not_run": sum(row["capability"] == "NOT_RUN" for row in rows),
            "failed_layers": sum(row[layer] == "FAIL" for row in rows for layer in LAYERS),
            "incomplete": sum(row["capability"] not in {"SUPPORTED", "UNSUPPORTED"}
                              or any(row[layer] in {"UNASSESSED", "NOT_RUN", "FAIL"} for layer in LAYERS)
                              for row in rows)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ledger", type=Path, default=ROOT / "docs/verification/rdbc-first/java8-method-evidence.tsv")
    parser.add_argument("--inventory", type=Path, default=ROOT / "docs/verification/rdbc-first/java8-public-method-inventory.tsv")
    parser.add_argument("--require-complete", action="store_true",
                        help="also fail for partial, unassessed, not-run or failed coverage; default checks integrity only")
    args = parser.parse_args()
    try:
        result = verify(args.ledger, args.inventory)
    except (EvidenceError, OSError, KeyError) as error:
        print(f"EVIDENCE_GATE_FAIL: {error}", file=sys.stderr)
        return 1
    print(f"EVIDENCE_INTEGRITY_PASS inventory={result['inventory']} ledger={result['ledger']} linked={result['linked']} "
          f"unassessed={result['unassessed']} not_run={result['not_run']} failed_layers={result['failed_layers']}")
    if args.require_complete and result["incomplete"]:
        print(f"EVIDENCE_COVERAGE_INCOMPLETE identities={result['incomplete']}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
