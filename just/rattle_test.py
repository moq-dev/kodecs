"""Focused tests for the Rattle materialization workaround."""

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path


SPEC = importlib.util.spec_from_file_location("rattle", Path(__file__).with_name("rattle.py"))
rattle = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rattle)


class RestoreNonExhaustive(unittest.TestCase):
    def test_restores_enums_and_generic_structs(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            crate = Path("kodecs-test")
            source = root / crate / "src"
            generated = root / "generated"
            source.mkdir(parents=True)
            generated.mkdir()
            (source / "types.rt").write_text(
                "#[non_exhaustive]\n#[derive(Clone)]\npub enum Error { Eof }\n"
                "#[non_exhaustive]\n#[derive(Clone)]\npub struct Nalu<'a> { raw: &'a [u8] }\n",
                encoding="utf-8",
            )
            (generated / "api.rs").write_text(
                "/// `kodecs_test::types::Error`.\npub enum Error { Eof }\n"
                "/// `kodecs_test::types::Nalu`.\npub struct Nalu<'a> { raw: &'a [u8] }\n",
                encoding="utf-8",
            )

            previous = Path.cwd()
            os.chdir(root)
            try:
                rattle.restore_non_exhaustive(crate, generated)
            finally:
                os.chdir(previous)

            self.assertEqual(
                (generated / "api.rs").read_text(encoding="utf-8"),
                "/// `kodecs_test::types::Error`.\n#[non_exhaustive]\npub enum Error { Eof }\n"
                "/// `kodecs_test::types::Nalu`.\n#[non_exhaustive]\npub struct Nalu<'a> { raw: &'a [u8] }\n",
            )


if __name__ == "__main__":
    unittest.main()
