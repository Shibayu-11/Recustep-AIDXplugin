"""Regression tests for the PDF reader. Run from the repo with requirements installed."""

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
TABLE = "| Item | Qty |\n| --- | --- |\n| Pens | 42 |"


def _stream(text):
    return f"<< /Length {len(text)} >>\nstream\n{text}\nendstream"


def invoice_pdf(*, ruled=True):
    """Build a real two-page, ASCII-only document without a PDF writer dependency."""
    page = (
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] "
        "/Resources << /Font << /F1 5 0 R >> >> /Contents %d 0 R >>"
    )
    grid = "40 240 200 80 re S\n140 240 m 140 320 l S\n40 280 m 240 280 l S\n"
    table = (
        "BT /F1 12 Tf 50 295 Td (Item) Tj 100 0 Td (Qty) Tj "
        "-100 -40 Td (Pens) Tj 100 0 Td (42) Tj "
    )
    if not ruled:
        table += "-100 -40 Td (Paper) Tj 100 0 Td (10) Tj -100 -40 Td (Ink) Tj 100 0 Td (12) Tj "
    objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>",
        page % 6,
        page % 7,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        _stream("BT /F1 12 Tf 40 340 Td (Invoice) Tj ET"),
        _stream((grid if ruled else "") + table + "ET"),
    ]
    body = "%PDF-1.4\n"
    xref = [f"xref\n0 {len(objects) + 1}\n", "0000000000 65535 f \n"]
    for index, obj in enumerate(objects, 1):
        xref.append(f"{len(body):010d} 00000 n \n")
        body += f"{index} 0 obj\n{obj}\nendobj\n"
    trailer = f"trailer\n<< /Size {len(xref) - 1} /Root 1 0 R >>\nstartxref\n{len(body)}\n%%EOF\n"
    return (body + "".join(xref) + trailer).encode("ascii")


class PdfReaderTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Exercise document reading in a process without the optional image library.
        cls.enterClassContext(patch.dict(sys.modules, {"PIL": None}))
        spec = importlib.util.spec_from_file_location("pdf_reader", ROOT / "tools/pdf_reader.py")
        cls.reader = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = cls.reader
        spec.loader.exec_module(cls.reader)

    def setUp(self):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        self.invoice = Path(directory) / "sample bill.pdf"
        self.invoice.write_bytes(invoice_pdf())

    def test_fallback_preserves_text_tables_and_helpers_without_pillow(self):
        with patch.object(self.reader, "_HAS_JAVA", False):
            result = self.reader.read_pdf(str(self.invoice))
            self.assertEqual(result["filename"], self.invoice.name)
            self.assertEqual(result["total_pages"], 2)
            self.assertIn("Invoice", result["full_text"])
            self.assertIn("Pens", result["full_text"])
            self.assertIn("## Page 2", result["markdown"])
            self.assertTrue(result["has_tables"])
            self.assertEqual(result["tables"], [
                {"headers": ["Item", "Qty"], "rows": [["Pens", "42"]], "markdown": TABLE}
            ])
            self.assertEqual(self.reader.read_pdf_tables_only(self.invoice), result["tables"])
            self.assertEqual(self.reader.pdf_to_markdown(self.invoice), result["markdown"])
            self.assertIn("fallback", self.reader.get_extraction_engine().lower())

    def test_aligned_table_without_grid_lines(self):
        self.invoice.write_bytes(invoice_pdf(ruled=False))
        with patch.object(self.reader, "_HAS_JAVA", False):
            tables = self.reader.read_pdf_tables_only(self.invoice)
        self.assertEqual(len(tables), 1)
        self.assertEqual(tables[0]["headers"], ["Item", "Qty"])
        self.assertEqual(tables[0]["rows"], [["Pens", "42"], ["Paper", "10"], ["Ink", "12"]])

    def test_page_limit_skips_later_tables_but_keeps_document_page_count(self):
        with patch.object(self.reader, "_HAS_OPENDATALOADER", False):
            result = self.reader.read_pdf(self.invoice, max_pages=1)
        self.assertEqual(result["total_pages"], 2)
        self.assertEqual(result["full_text"].strip(), "Invoice")
        self.assertEqual(result["markdown"].strip(), "## Page 1\n\nInvoice")
        self.assertFalse(result["has_tables"])
        self.assertEqual(result["tables"], [])

    def test_preferred_reader_counts_actual_pages_instead_of_markdown_separators(self):
        def convert(**options):
            self.assertEqual(options["pages"], "1-1")
            (Path(options["output_dir"]) / "sample.md").write_text("Invoice", encoding="utf-8")

        with (
            patch.object(self.reader, "_HAS_JAVA", True),
            patch.object(self.reader, "_HAS_OPENDATALOADER", True),
            patch.object(self.reader, "opendataloader_pdf", create=True) as loader,
        ):
            loader.convert.side_effect = convert
            result = self.reader.read_pdf(self.invoice, max_pages=1)
        self.assertEqual(result["extraction_method"], "opendataloader")
        self.assertEqual(result["total_pages"], 2)
        self.assertEqual(result["markdown"], "Invoice")

    def test_preferred_reader_preserves_markdown_table_structure(self):
        def convert(**options):
            self.assertNotIn("pages", options)
            (Path(options["output_dir"]) / "sample.md").write_text(TABLE, encoding="utf-8")

        with (
            patch.object(self.reader, "_HAS_JAVA", True),
            patch.object(self.reader, "_HAS_OPENDATALOADER", True),
            patch.object(self.reader, "opendataloader_pdf", create=True) as loader,
        ):
            loader.convert.side_effect = convert
            result = self.reader.read_pdf(self.invoice)
            self.assertIn("opendataloader", self.reader.get_extraction_engine().lower())
        self.assertEqual(result["tables"], [
            {"headers": ["Item", "Qty"], "rows": [["Pens", "42"]], "markdown": TABLE}
        ])
        self.assertTrue(result["has_tables"])


class ToolchainTest(unittest.TestCase):
    def test_python_pin_includes_the_security_update(self):
        lines = (ROOT / ".tool-versions").read_text(encoding="utf-8").splitlines()
        version = next(s.split()[1] for s in lines if s.startswith("python "))
        self.assertGreaterEqual(tuple(map(int, version.split("."))), (3, 12, 16))


if __name__ == "__main__":
    unittest.main()
