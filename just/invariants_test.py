"""Check the gate's invariants in scratch directories."""

import os
import pathlib
import subprocess
import sys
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

    def test_unsafe_outside_src(self):
        paths = ("benches/a.rs", "build.rs", "examples/a.rs", "fuzz/fuzz_targets/a.rs", "tests/a/mod.rs")
        for path in paths:
            self.write(f"kodecs-new/{path}", "unsafe fn f() {}\n")
        self.write("rattle/new/tests/a.rs", "unsafe fn f() {}\n")
        self.fails(*(f"kodecs-new/{path}:1:" for path in paths), "rattle/new/tests/a.rs:1:")

    def test_unsafe_in_ffi_crates(self):
        for path in ("kodecs-alsa/src/a.rs", "kodecs-alsa/tests/a.rs", "kodecs-new-harness/src/a.rs", "demo/a.rs"):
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

    def test_rattle_gate_scoping(self):
        self.write(
            "quest.toml",
            '[tests.rattle]\npaths = ["kodecs-new/", "kodecs-srt/"]\n'
            '[tests.rattle-package.unit_inputs]\n kodecs-new = ["rattle/rbsp/"]\n',
        )
        self.write("kodecs-new/snek.toml", 'deps = ["rbsp"]\n')
        self.assertEqual(invariants.check(self.root), [])
        self.write(
            "quest.toml",
            '[tests.rattle]\npaths = []\n'
            '[tests.rattle-package]\n'
            '[tests.rattle-package.unit_inputs]\n',
        )
        self.fails("kodecs-new: add kodecs-new/", "kodecs-new: add rattle/rbsp/",
                   "kodecs-srt: add kodecs-srt/")

    def test_rattle_gate_covers_cargo_dependents(self):
        manifests = {
            "new": "",
            "dev": '[dev-dependencies]\ncodec = { package = "kodecs-new", path = "../kodecs-new" }\n',
            "build": '[target."cfg(windows)".build-dependencies]\nkodecs-new = "1"\n',
            "inherited": "[dependencies]\nalias.workspace = true\n",
            "transitive": '[dependencies]\nkodecs-inherited = "1"\n',
            "new-harness": '[dependencies]\nkodecs-new = "1"\n',
            "unrelated": '[dependencies]\nlibc = "0.2"\n',
        }
        for name, table in manifests.items():
            self.write(f"kodecs-{name}/Cargo.toml", f'[package]\nname = "kodecs-{name}"\n{table}')
        self.write(
            "Cargo.toml",
            f"[workspace]\nmembers = {[f'kodecs-{name}' for name in manifests]}\n"
            '[workspace.dependencies]\nalias = { package = "kodecs-new", path = "kodecs-new" }\n',
        )
        gate = "[tests.rattle]\npaths = {}\n[tests.rattle-package]\n"
        covered = ["kodecs-new/", "kodecs-srt/", "kodecs-*-harness/"]
        self.write("quest.toml", gate.format(covered))
        dependents = ["kodecs-build", "kodecs-dev", "kodecs-inherited", "kodecs-transitive"]
        self.fails(*(f"{crate}: add {crate}/ to [tests.rattle].paths" for crate in dependents))
        self.write("quest.toml", gate.format(covered + [f"{crate}/" for crate in dependents]))
        self.assertEqual(invariants.check(self.root), [])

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


@unittest.skipUnless(sys.platform == "linux", "Miri gate runs on Linux")
class MiriSysroot(unittest.TestCase):
    def test_setup(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            env = dict(os.environ, HOME=tmp, XDG_CACHE_HOME=f"{tmp}/cache", PATH=f"{tmp}:{os.environ['PATH']}")
            rustc = root / "rustc"
            rustc.write_text("""#!/usr/bin/env bash
case "$*" in
    -vV) echo "host: x86_64-unknown-linux-gnu" ;;
    "--print sysroot") echo "$TOOLCHAIN" ;;
    *) exit 1 ;;
esac
""")
            cargo = root / "cargo"
            cargo.write_text("""#!/usr/bin/env bash
set -eu
[[ $XDG_CACHE_HOME == "$HOME/cache" ]]
case "$*" in
    "miri --version") echo miri ;;
    "miri setup --print-sysroot --target x86_64-unknown-linux-gnu")
        dir=$MIRI_SYSROOT/lib/rustlib/x86_64-unknown-linux-gnu
        [[ ! -e $dir/partial ]]
        mkdir -p "$dir"
        if [[ $MODE != incomplete ]]; then touch "$dir/.rustc-build-sysroot-hash"; fi
        if [[ $MODE == wrong ]]; then echo elsewhere; else echo "$MIRI_SYSROOT"; fi ;;
    "miri test "*) echo "$MIRI_SYSROOT" >> "$HOME/tested" ;;
    *) exit 1 ;;
esac
""")
            flock = root / "flock"
            flock.write_text("""#!/usr/bin/env bash
set -eu
[[ $1 == --close ]]
shift 2
exec "$@"
""")
            rustc.chmod(0o755)
            cargo.chmod(0o755)
            flock.chmod(0o755)

            def run(toolchain, mode="ok"):
                result = subprocess.run(
                    ["just", "miri", "kodecs-pipewire"],
                    env=dict(env, TOOLCHAIN=toolchain, MODE=mode),
                    capture_output=True, text=True,
                )
                self.assertEqual(result.returncode == 0, mode == "ok", result.stderr)

            run("first")
            tested = root / "tested"
            first = pathlib.Path(tested.read_text().strip())
            self.assertEqual(first.parent, root / "cache/kodecs/miri")
            targets = first / "lib/rustlib"
            host = targets / "x86_64-unknown-linux-gnu"
            (host / ".rustc-build-sysroot-hash").unlink()
            (host / "partial").touch()
            sibling = targets / "armv7-unknown-linux-gnueabihf"
            sibling.mkdir()
            (sibling / "keep").touch()
            run("first", "incomplete")
            run("first", "wrong")
            run("first")
            run("second")
            self.assertTrue((sibling / "keep").exists())
            one, repeated, other = tested.read_text().splitlines()
            self.assertEqual(one, repeated)
            self.assertNotEqual(one, other)


if __name__ == "__main__":
    unittest.main()
