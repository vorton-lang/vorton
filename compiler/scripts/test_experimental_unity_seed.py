from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

from experimental_unity_seed import (
    UnitySeedError,
    render_unity_source,
    write_unity_source,
)


REPO_ROOT = Path(__file__).resolve().parents[2]
TEST_TMP_ROOT = REPO_ROOT / "tmp-unity-seed-probe" / "unit-tests"


class ExperimentalUnitySeedTests(unittest.TestCase):
    def setUp(self) -> None:
        TEST_TMP_ROOT.mkdir(parents=True, exist_ok=True)
        self._tmp = tempfile.TemporaryDirectory(dir=TEST_TMP_ROOT)
        self.root = Path(self._tmp.name)
        self.source_dir = self.root / "source"
        self.source_dir.mkdir()

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def write_source(self, name: str, text: str) -> Path:
        path = self.source_dir / name
        path.write_bytes(text.encode("utf-8"))
        return path

    def test_default_wraps_every_sibling_in_canonical_order_and_lf(self) -> None:
        self.write_source("main.ring", "use zebra\r\nuse alpha\r\n\r\nfn main() { print(7) }\r\n")
        self.write_source("zebra.ring", "use alpha::{Thing}\r\npub fn z() -> Int { 7 }\r\n")
        self.write_source("alpha.ring", "pub struct Thing {}\r\n")

        rendered = render_unity_source(self.source_dir, "main.ring")

        self.assertEqual(
            rendered,
            "pub mod alpha {\n"
            "pub struct Thing {}\n"
            "}\n\n"
            "pub mod zebra {\n"
            "use super::alpha::{Thing}\n"
            "pub fn z() -> Int { 7 }\n"
            "}\n\n"
            "use zebra\n"
            "use alpha\n\n"
            "fn main() { print(7) }\n",
        )
        self.assertNotIn("\r", rendered)

    def test_explicit_include_is_canonical_and_does_not_retarget_omitted_file(self) -> None:
        self.write_source("main.ring", "use zed\nuse alpha\n")
        self.write_source("alpha.ring", "pub fn alpha() -> Int { 1 }\n")
        self.write_source("omitted.ring", "pub fn omitted() -> Int { 2 }\n")
        self.write_source("zed.ring", "use omitted\nuse alpha\n")

        forward = render_unity_source(
            self.source_dir,
            "main.ring",
            includes=["zed.ring", "alpha.ring"],
        )
        reverse = render_unity_source(
            self.source_dir,
            "main.ring",
            includes=["alpha.ring", "zed.ring"],
        )

        self.assertEqual(forward, reverse)
        self.assertLess(forward.index("pub mod alpha"), forward.index("pub mod zed"))
        self.assertIn("use omitted\nuse super::alpha\n", forward)
        self.assertNotIn("pub mod omitted", forward)

    def test_only_zero_indent_semantic_top_level_sibling_uses_are_rewritten(self) -> None:
        self.write_source("main.ring", "fn main() { print(7) }\n")
        self.write_source("peer.ring", "pub fn value() -> Int { 7 }\n")
        self.write_source(
            "consumer.ring",
            "// use peer\n"
            "let text = \"first\n"
            "use peer\n"
            "last\"\n"
            "let raw = r#\"first\n"
            "pub use peer\n"
            "last\"#\n"
            "mod nested {\n"
            "use peer\n"
            "}\n"
            "  use peer\n"
            "use super::peer\n"
            "use std::collections\n"
            "use peer::{value}\n"
            "pub use peer as exported_peer\n",
        )

        rendered = render_unity_source(self.source_dir, "main.ring")
        consumer = rendered[
            rendered.index("pub mod consumer {") : rendered.index("pub mod peer {")
        ]

        self.assertIn("// use peer\n", consumer)
        self.assertIn('"first\nuse peer\nlast"', consumer)
        self.assertIn('r#"first\npub use peer\nlast"#', consumer)
        self.assertIn("mod nested {\nuse peer\n}\n", consumer)
        self.assertIn("  use peer\n", consumer)
        self.assertIn("use super::peer\n", consumer)
        self.assertIn("use std::collections\n", consumer)
        self.assertIn("use super::peer::{value}\n", consumer)
        self.assertIn("pub use super::peer as exported_peer\n", consumer)

    def test_rejects_invalid_or_reserved_module_names(self) -> None:
        self.write_source("main.ring", "fn main() {}\n")
        self.write_source("bad-name.ring", "pub fn value() -> Int { 1 }\n")
        with self.assertRaisesRegex(UnitySeedError, "invalid module name"):
            render_unity_source(
                self.source_dir,
                "main.ring",
                includes=["bad-name.ring"],
            )

        self.write_source("fn.ring", "pub fn value() -> Int { 2 }\n")
        with self.assertRaisesRegex(UnitySeedError, "reserved module name"):
            render_unity_source(
                self.source_dir,
                "main.ring",
                includes=["fn.ring"],
            )

    def test_rejects_duplicate_entry_and_missing_includes(self) -> None:
        self.write_source("main.ring", "fn main() {}\n")
        self.write_source("lib.ring", "pub fn value() -> Int { 1 }\n")

        with self.assertRaisesRegex(UnitySeedError, "duplicate include"):
            render_unity_source(
                self.source_dir,
                "main.ring",
                includes=["lib.ring", "lib.ring"],
            )
        with self.assertRaisesRegex(UnitySeedError, "entry file cannot be included"):
            render_unity_source(
                self.source_dir,
                "main.ring",
                includes=["main.ring"],
            )
        with self.assertRaisesRegex(UnitySeedError, "include file does not exist"):
            render_unity_source(
                self.source_dir,
                "main.ring",
                includes=["missing.ring"],
            )

    def test_rejects_missing_source_dir_or_entry(self) -> None:
        with self.assertRaisesRegex(UnitySeedError, "source directory does not exist"):
            render_unity_source(self.root / "missing", "main.ring")

        with self.assertRaisesRegex(UnitySeedError, "entry file does not exist"):
            render_unity_source(self.source_dir, "main.ring")

    def test_rejects_output_that_overlaps_any_physical_source(self) -> None:
        entry = self.write_source("main.ring", "fn main() {}\n")
        sibling = self.write_source("lib.ring", "pub fn value() -> Int { 1 }\n")

        with self.assertRaisesRegex(UnitySeedError, "output overlaps source input"):
            write_unity_source(self.source_dir, "main.ring", entry)
        with self.assertRaisesRegex(UnitySeedError, "output overlaps source input"):
            write_unity_source(
                self.source_dir,
                "main.ring",
                sibling,
                includes=[],
            )

    def test_write_creates_parent_and_emits_exact_utf8_lf_bytes(self) -> None:
        self.write_source("main.ring", "fn main() {\r\n  print(7)\r\n}\r\n")
        output = self.root / "evidence" / "unity.ring"

        write_unity_source(self.source_dir, "main.ring", output, includes=[])

        self.assertEqual(output.read_bytes(), b"fn main() {\n  print(7)\n}\n")


if __name__ == "__main__":
    unittest.main()
