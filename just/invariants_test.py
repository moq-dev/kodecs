"""Break each invariant in a scratch checkout, and check that invariants.py names it."""

import pathlib
import subprocess
import tempfile
import unittest

import invariants

ENTRY = "#![total]\n#![never_panics]\n"


class Invariants(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = pathlib.Path(scratch.name)
        subprocess.check_call(["git", "init", "-q", self.root])
        for crate in invariants.UNCERTIFIED | {"kodecs-new"}:
            self.write(f"{crate}/snek.toml", "")
            self.write(f"{crate}/src/main.rt", ENTRY)
        self.write("kodecs-new/specs/Allows.antt", "")
        for path in invariants.UNSAFE:
            self.write(path, "unsafe fn f() {}\n")
        self.assertEqual(invariants.check(self.root), [])

    def write(self, path, text):
        path = self.root / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")

    def fails(self, *expected):
        errors = invariants.check(self.root)
        self.assertEqual(len(errors), len(expected), errors)
        for error, text in zip(errors, expected):
            self.assertIn(text, error)

    def test_rattle_attributes(self):
        self.write("kodecs-new/src/main.rt", "// #![total]\n#![never_panics]\n")
        self.write("kodecs-new/src/lib.rt", "#![total]\n")
        self.fails("main.rt: declare #![total]", "lib.rt: declare #![never_panics]")

    def test_rattle_entry(self):
        (self.root / "kodecs-new/src/main.rt").unlink()
        self.fails("no src/main.rt")

    def test_rattle_unsafe(self):
        self.write("kodecs-new/src/deep/a.rt", "fn f() {\n\tunsafe {}\n}\n")
        self.fails("a.rt:2:")

    def test_allows(self):
        (self.root / "kodecs-new/specs/Allows.antt").unlink()
        self.fails("kodecs-new: add specs/Allows.antt")

    def test_allows_is_stale(self):
        self.write("kodecs-srt/specs/Allows.antt", "")
        self.fails("kodecs-srt: has specs/Allows.antt")

    def test_unsafe(self):
        self.write("kodecs-new/src/a.rs", "// unsafe\nfn f<'a>() { unsafe {} }\n")
        self.fails("a.rs:2:")

    def test_unsafe_is_stale(self):
        self.write("kodecs-rtmp/src/amf0/allocation.rs", "// unsafe\n")
        self.fails("allocation.rs: has no unsafe")

    def test_unsafe_outside_pure_sources(self):
        for path in ("kodecs-alsa/src/a.rs", "kodecs-new-harness/src/a.rs", "kodecs-new/tests/a.rs"):
            self.write(path, "unsafe fn f() {}\n")
        self.fails()

    def test_ignore(self):
        self.write(
            "kodecs-new/tests/a.rs",
            '#[ignore = "requires a GPU"]\n#[cfg_attr(miri, ignore = "slow")]\n// #[ignore]\n'
            '#[cfg_attr(\n\tall(miri, target_arch = "aarch64"),\n\tignore = "slow"\n)]\n'
            '#[ignore]\n#[ignore = "slow"]\n#[cfg_attr(any(unix, miri), ignore)]\n',
        )
        self.fails("a.rs:8:", "a.rs:9:", "a.rs:10:")

    def test_dependencies(self):
        self.write(
            "kodecs-new/Cargo.toml",
            '[dependencies]\nkio = "1"\nmoq-net = "1"\n'
            '[target."cfg(unix)".dev-dependencies]\nx = { package = "hang", version = "1" }\n',
        )
        self.write("Cargo.toml", '[workspace.dependencies]\nmoq-mux = "1"\n')
        self.fails("moq-mux", "moq-net", "hang")

    def test_mask(self):
        for code in (
            '"unsafe"',
            r'"\" unsafe"',
            'r#"" unsafe"#',
            'br##""# unsafe"##',
            "/* /* */ unsafe */",
            "'\"' // unsafe",
            r"'\'' // unsafe",
            r"b'\\' /* unsafe */",
        ):
            self.assertNotIn("unsafe", invariants.mask(code), code)
            self.assertEqual(len(invariants.mask(code)), len(code))
        for code in ("'\"' unsafe '\"'", "&'a str; unsafe 'b", r'"\\" unsafe ""', 'r"\\" unsafe ""'):
            self.assertIn("unsafe", invariants.mask(code), code)


if __name__ == "__main__":
    unittest.main()
