"""Mutation checks for precise method evidence and resolved OpenSpec requirements."""
from pathlib import Path
import contextlib
import csv
import io
import hashlib
import re
import shutil
import tempfile
import unittest
from unittest.mock import patch

import verify_java8_method_evidence as verifier
from generate_java8_api_method_inventory import canonical_inventory_payload


class Java8EvidenceTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.directory = Path("docs/verification/rdbc-first")
        self.ledger = self.root / self.directory / "java8-method-evidence.tsv"
        self.inventory = self.root / self.directory / "java8-public-method-inventory.tsv"
        original_rows = verifier.read_rows(verifier.ROOT / self.directory / self.ledger.name)
        files = {str(self.directory / self.ledger.name), str(self.directory / self.inventory.name)}
        for row in original_rows:
            for key in ("rust_source", "positive_evidence", "unsupported_evidence"):
                if row[key]:
                    files.add(row[key].partition("#")[0])
            disposition = verifier.disposition_reference(row["not_run_reason"])
            if disposition:
                files.add(disposition.partition("#")[0])
            if row["capability"] != "UNASSESSED":
                files.add("openspec/specs/" + row["spec_scenario"].partition("#")[0])
        for file in files:
            destination = self.root / file
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(verifier.ROOT / file, destination)
        self.addCleanup(patch.stopall)
        patch.object(verifier, "ROOT", self.root).start()

    def change_linked(self, **changes):
        lines = self.ledger.read_text(encoding="utf-8").splitlines()
        reader = csv.DictReader(lines[1:], delimiter="\t")
        rows = list(reader)
        row = next(row for row in rows if row["capability"] == "PARTIAL")
        row.update(changes)
        self.write_rows(lines[0], reader.fieldnames, rows)

    def change_row(self, identity, **changes):
        """Mutate a specific ledger identity row (used for disposition-branch tests)."""
        lines = self.ledger.read_text(encoding="utf-8").splitlines()
        reader = csv.DictReader(lines[1:], delimiter="\t")
        rows = list(reader)
        row = next(row for row in rows if row["identity"] == identity)
        row.update(changes)
        self.write_rows(lines[0], reader.fieldnames, rows)

    def write_rows(self, header, fieldnames, rows):
        output = io.StringIO()
        output.write(header + "\n")
        writer = csv.DictWriter(output, fieldnames=fieldnames, delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
        self.ledger.write_text(output.getvalue(), encoding="utf-8")

    def verify(self):
        return verifier.verify(self.ledger, self.inventory)

    def test_actual_ledger_keeps_partial_evidence_and_full_denominator(self):
        result = self.verify()
        self.assertEqual((result["inventory"], result["ledger"], result["linked"], result["unassessed"]), (2001, 2001, 2001, 0))
        self.assertEqual(result["incomplete"], 423)

    # ---- real_db PASS 的 rooted 门禁（2026-11-12 审计事故回归）----

    REAL_DB_IDENTITY = "java.sql.Connection#close()"
    NON_DB_EVIDENCE = (
        "crates/druid/tests/resource_owner_cancellation_test.rs"
        "#national_public_methods_delegate_all_inherited_operations"
    )
    ROOTED_EVIDENCE = (
        "crates/druid-wrapper/tests/sqlite_real_db_layer_contract_test.rs"
        "#sqlite_real_db_layer_connection_transaction_and_savepoint"
    )

    def test_real_db_pass_without_reference_is_rejected(self):
        self.change_row(self.REAL_DB_IDENTITY, not_run_reason="真实数据库已验证。")
        with self.assertRaisesRegex(verifier.EvidenceError, "real_db PASS requires a"):
            self.verify()

    def test_real_db_pass_without_database_interaction_is_rejected(self):
        # 引用文件与函数都存在，但完全不连数据库——必须 fail-closed。
        self.change_row(
            self.REAL_DB_IDENTITY,
            not_run_reason=f"real_db covered by {self.NON_DB_EVIDENCE}.",
        )
        with self.assertRaisesRegex(verifier.EvidenceError, "not rooted in a real database"):
            self.verify()

    def test_real_db_pass_with_rooted_reference_passes(self):
        self.change_row(
            self.REAL_DB_IDENTITY,
            not_run_reason=f"real_db covered by {self.ROOTED_EVIDENCE}.",
        )
        self.verify()

    # ---- MC-08 收窄分支：行为方法 real_db NOT_APPLICABLE 的 fail-closed 校验 ----

    DM_NON_DB_IDENTITY = "java.sql.DriverManager#getLoginTimeout()"
    DM_DB_IDENTITY = "java.sql.DriverManager#getConnection(java.lang.String)"
    LP_DISPOSITION_IDENTITY = "java.sql.DriverManager#getDrivers()"
    DISPOSITION_IDENTITY = "javax.sql.RowSet#setDataSourceName(java.lang.String)"
    DISPOSITION_NOTE = (
        "纯客户端配置方法（MC-08 收窄分支）：真实 SQLite reader/writer 数据面判定测试"
        " real_db covered by crates/druid/tests/rowset_family_real_db_contract_test.rs"
        "#real_sqlite_connection_attributes_keep_data_plane_unchanged."
    )

    def test_rowset_disposition_note_with_real_test_reference_passes(self):
        self.change_row(self.DISPOSITION_IDENTITY, not_run_reason=self.DISPOSITION_NOTE)
        self.verify()

    def test_behavioral_not_applicable_without_disposition_reference_is_rejected(self):
        self.change_row(self.DISPOSITION_IDENTITY, not_run_reason="纯客户端配置方法；无判定测试引用。")
        with self.assertRaisesRegex(verifier.EvidenceError, "disposition test reference"):
            self.verify()

    def test_behavioral_not_applicable_with_missing_test_symbol_is_rejected(self):
        self.change_row(
            self.DISPOSITION_IDENTITY,
            not_run_reason=(
                "real_db covered by crates/druid/tests/"
                "rowset_family_real_db_contract_test.rs#missing_disposition_test."
            ),
        )
        with self.assertRaisesRegex(verifier.EvidenceError, "stale or missing real_db disposition"):
            self.verify()

    def test_behavioral_not_applicable_outside_rowset_family_is_rejected(self):
        # 仅改 owner：同一收窄分支引用一旦出现在其他家族即 fail-closed。
        self.change_row(self.DISPOSITION_IDENTITY, owner="java.sql.Statement")
        with self.assertRaisesRegex(verifier.EvidenceError, "restricted to the javax.sql.RowSet family"):
            self.verify()

    def test_static_declaration_not_applicable_keeps_legacy_branch(self):
        # 既有静态分支（adapter 即 NOT_APPLICABLE）不要求判定测试引用。
        self.change_row(self.DISPOSITION_IDENTITY, adapter="NOT_APPLICABLE", capability="SUPPORTED", not_run_reason="静态声明归类。")
        self.verify()

    def test_driver_manager_logical_proxy_not_applicable_is_allowed(self):
        self.change_row(
            self.LP_DISPOSITION_IDENTITY,
            logical_proxy="NOT_APPLICABLE",
            capability="PARTIAL",
            not_run_reason="静态方法类无接口可代理；adapter 已有证据。",
        )
        self.verify()

    def test_logical_proxy_not_applicable_outside_static_class_and_ctor_is_rejected(self):
        self.change_row(
            self.LP_DISPOSITION_IDENTITY,
            owner="java.sql.Statement",
            logical_proxy="NOT_APPLICABLE",
            capability="PARTIAL",
        )
        with self.assertRaisesRegex(
            verifier.EvidenceError,
            "restricted to the static-method class DriverManager and constructor identities",
        ):
            self.verify()

    def test_logical_proxy_not_applicable_without_adapter_evidence_is_rejected(self):
        self.change_row(
            self.LP_DISPOSITION_IDENTITY,
            logical_proxy="NOT_APPLICABLE",
            adapter="UNASSESSED",
            capability="PARTIAL",
        )
        with self.assertRaisesRegex(
            verifier.EvidenceError,
            "logical_proxy NOT_APPLICABLE requires adapter PASS evidence",
        ):
            self.verify()

    def test_driver_manager_non_database_real_db_not_applicable_is_allowed(self):
        self.change_row(
            self.DM_NON_DB_IDENTITY,
            real_db="NOT_APPLICABLE",
            capability="PARTIAL",
            not_run_reason="DriverManager 非数据库入口；adapter 已有真实证据。",
        )
        self.verify()

    def test_driver_manager_database_entry_not_applicable_is_rejected(self):
        self.change_row(
            self.DM_DB_IDENTITY,
            real_db="NOT_APPLICABLE",
            capability="PARTIAL",
            not_run_reason="试图把真实数据库入口归为 NOT_APPLICABLE。",
        )
        with self.assertRaisesRegex(
            verifier.EvidenceError,
            "restricted to the javax.sql.RowSet family",
        ):
            self.verify()

    def test_frozen_inventory_uses_committed_lf_bytes(self):
        payload = self.inventory.read_bytes()
        self.assertNotIn(b"\r\n", payload)
        self.assertEqual(hashlib.sha256(payload).hexdigest(),
                         "1facdc7c75308db0af9b023847b82b96594d75b667d694774439ed474e53a257")

    def test_linked_rust_sources_use_lf_checkout_and_exact_hashes(self):
        references = {}
        for row in verifier.read_rows(self.ledger):
            for field in ("rust_source", "positive_evidence", "unsupported_evidence"):
                if row[field]:
                    references.setdefault(row[field].partition("#")[0], set()).add(row[field + "_sha256"])
        for reference, recorded_hashes in references.items():
            with self.subTest(reference=reference):
                payload = (self.root / reference).read_bytes()
                self.assertNotIn(b"\r\n", payload)
                self.assertEqual(recorded_hashes, {hashlib.sha256(payload).hexdigest().upper()})

    def test_line_ending_only_change_invalidates_positive_evidence(self):
        row = next(row for row in verifier.read_rows(self.ledger) if row["capability"] == "PARTIAL")
        path = self.root / row["positive_evidence"].partition("#")[0]
        payload = path.read_bytes()
        self.assertNotIn(b"\r", payload)
        path.write_bytes(payload.replace(b"\n", b"\r\n"))
        with self.assertRaisesRegex(verifier.EvidenceError, "stale evidence source hash"):
            self.verify()

    def test_content_change_invalidates_positive_evidence(self):
        row = next(row for row in verifier.read_rows(self.ledger) if row["capability"] == "PARTIAL")
        path = self.root / row["positive_evidence"].partition("#")[0]
        with path.open("ab") as stream:
            stream.write(b"\n// Evidence changed after the ledger was captured.\n")
        with self.assertRaisesRegex(verifier.EvidenceError, "stale evidence source hash"):
            self.verify()

    def test_windows_and_linux_doclet_outputs_have_identical_canonical_bytes(self):
        payload = self.inventory.read_bytes()
        windows = payload.replace(b"\n", b"\r\n")
        self.assertEqual(canonical_inventory_payload(windows), payload)
        self.assertEqual(canonical_inventory_payload(payload), payload)
        self.assertEqual(canonical_inventory_payload(canonical_inventory_payload(windows)), payload)

    def test_stale_platform_specific_inventory_hash_is_rejected(self):
        windows = self.inventory.read_bytes().replace(b"\n", b"\r\n")
        wrong_hash = hashlib.sha256(windows).hexdigest().upper()
        text = self.ledger.read_text(encoding="utf-8")
        text = re.sub(r"inventory_sha256=[0-9A-F]{64}", "inventory_sha256=" + wrong_hash, text, count=1)
        self.ledger.write_text(text, encoding="utf-8")
        with self.assertRaisesRegex(verifier.EvidenceError, "inventory hash"):
            self.verify()

    def test_missing_specification_is_rejected(self):
        self.change_linked(spec_scenario="missing/spec.md#DN-01")
        with self.assertRaisesRegex(verifier.EvidenceError, "OpenSpec requirement"):
            self.verify()

    def test_unknown_requirement_is_rejected(self):
        self.change_linked(spec_scenario="rdbc-driver-negotiation/spec.md#DN-999")
        with self.assertRaisesRegex(verifier.EvidenceError, "OpenSpec requirement"):
            self.verify()

    def test_escaping_specification_is_rejected(self):
        self.change_linked(spec_scenario="../spec.md#DN-01")
        with self.assertRaisesRegex(verifier.EvidenceError, "OpenSpec requirement"):
            self.verify()

    def test_duplicate_requirement_is_rejected(self):
        source = self.root / "openspec/specs/rdbc-driver-negotiation/spec.md"
        with source.open("a", encoding="utf-8") as stream:
            stream.write("\n### Requirement: DN-01 duplicate\n")
        with self.assertRaisesRegex(verifier.EvidenceError, "OpenSpec requirement"):
            self.verify()

    def test_partial_without_positive_evidence_is_rejected(self):
        self.change_linked(positive_evidence="", positive_evidence_sha256="")
        with self.assertRaisesRegex(verifier.EvidenceError, "positive test"):
            self.verify()

    def test_partial_without_method_mapping_is_rejected(self):
        self.change_linked(rust_method_entry="UNMAPPED")
        with self.assertRaisesRegex(verifier.EvidenceError, "Rust method mapping"):
            self.verify()

    def test_partial_without_passed_layer_is_rejected(self):
        self.change_linked(**{layer: "UNASSESSED" for layer in verifier.LAYERS})
        with self.assertRaisesRegex(verifier.EvidenceError, "passed evidence layer"):
            self.verify()

    def test_unassessed_capability_cannot_hide_passed_layers(self):
        self.change_linked(capability="UNASSESSED")
        with self.assertRaisesRegex(verifier.EvidenceError, "unassessed capability"):
            self.verify()

    def test_default_integrity_is_not_a_completion_claim(self):
        for strict, expected in ((False, 0), (True, 1)):
            arguments = ["verify", "--ledger", str(self.ledger), "--inventory", str(self.inventory)]
            if strict:
                arguments.append("--require-complete")
            with patch("sys.argv", arguments), contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(verifier.main(), expected)


if __name__ == "__main__":
    unittest.main()
