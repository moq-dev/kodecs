"""Check the gate's invariants in scratch directories."""

import os
import pathlib
import subprocess
import sys
import tempfile
import unittest

import invariants

ENTRY = "#![total]\n#![never_panics]\n"
UNWIND = "fn check<T: Send + std::panic::RefUnwindSafe>() {}\n"
LOCKED = invariants.ZERO_ALLOC | invariants.ROOT_NO_MORE
RATTLE = sorted(LOCKED | invariants.UNCERTIFIED | {"kodecs-new"})
RATTLE_PATHS = [f"{crate}/" for crate in RATTLE if crate.startswith("kodecs-")]


def allows(*entries, imports="fallible_allocations, no_more"):
    """A specs/Allows.antt of (item, allowance) entries."""
    lines = "".join(f'  ("{item}", {name}), -- why\n' for item, name in entries)
    return (
        "-- Bare allocations would abort.\nmod Allows {𝓁} where\nfrom Prim.Native.String use String\n"
        f"from RattleDescriptions.Mode {{𝓁}} use Allowance, {imports}\nfrom std.List use List, [], ◌∷◌\n\n"
        f"abbrev pub allowances : List (String × Allowance)\nallowances = [\n{lines}]\n"
    )


def miri(crate):
    """A crate's Miri gate in quest.toml."""
    short = crate.removeprefix("kodecs-").removeprefix("rattle/")
    name = short if invariants.FFI.fullmatch(crate) else f"rattle-{short}"
    return f'[tests.miri-{name}]\ntier = "gate"\npaths = ["{crate}/"]\nrun = "just miri kodecs-{short}"\n'


MIRI = "".join(map(miri, RATTLE))
RATTLE_GATES = f"[tests.rattle]\npaths = {RATTLE_PATHS}\n[tests.rattle-package]\n"


class Invariants(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = pathlib.Path(scratch.name)
        subprocess.check_call(["git", "init", "-q", self.root])
        for crate in RATTLE:
            self.write(f"{crate}/snek.toml", "")
            self.write(f"{crate}/src/main.rt", ENTRY)
            self.write(f"{crate}/src/test.rs", UNWIND)
            if crate not in invariants.UNCERTIFIED:
                self.write(f"{crate}/specs/Allows.antt", allows(("", "no_more"), imports="no_more"))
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
        self.write("kodecs-srt/specs/Allows.antt", allows(("", "no_more")))
        self.fails("kodecs-srt: has specs/Allows.antt")

    def test_allows_only_reported_failures(self):
        path = "kodecs-new/specs/Allows.antt"
        self.write(path, allows(("", "fallible_allocations"), ("a::b", "no_more")))
        self.fails()
        self.write(path, allows(("", "no_more"), ("a", "allocations")))
        self.fails("not allocations")
        self.write(path, allows(("", "no_more"), imports="no_more, syscalls"))
        self.fails("not syscalls")

    def test_allows_is_literal(self):
        good = allows(("", "no_more"))
        for bad in (
            "",
            good.replace("allowances = [", "allowances = more ++ ["),
            good.replace("use Allowance,", "use Allowance, allocations as"),
            good + "no_more = allocations\n",
            good.replace("\n]", "\n  other\n]"),
            allows(),
        ):
            self.write("kodecs-new/specs/Allows.antt", bad)
            self.fails("one literal allowances list")

    def test_allows_locks(self):
        self.write("kodecs-aac/specs/Allows.antt", allows(("", "no_more"), ("a", "fallible_allocations")))
        self.write("kodecs-opus/specs/Allows.antt", allows(("", "no_more"), ("a", "fallible_allocations")))
        self.fails("kodecs-aac/specs/Allows.antt: never allocates")
        self.write("kodecs-aac/specs/Allows.antt", allows(("", "no_more")).replace("fallible_allocations, ", ""))
        for crate in ("kodecs-opus", "kodecs-mpegts", "kodecs-webrtc", "kodecs-mediacodec"):
            for entries in ([("", "fallible_allocations")], [("a", "no_more")],
                            [("", "no_more"), ("", "fallible_allocations")]):
                self.write(f"{crate}/specs/Allows.antt", allows(*entries))
                self.fails(f"{crate}/specs/Allows.antt: keep the root entry")
            self.write(f"{crate}/specs/Allows.antt", allows(("", "no_more"), imports="no_more"))

    def test_allows_locks_are_stale(self):
        for name in ("snek.toml", "specs/Allows.antt"):
            (self.root / "rattle/rbsp" / name).unlink()
        self.fails("rattle/rbsp: is no Rattle crate")

    def test_specs_are_packaged(self):
        manifest = '[package]\nname = "kodecs-new"\n'
        for include in ("", 'include = ["/src/**", "/specs/**"]\n'):
            self.write("kodecs-new/Cargo.toml", manifest + include)
            self.fails()
        for include in ('include = ["/src/**"]\n', "include = []\n"):
            self.write("kodecs-new/Cargo.toml", manifest + include)
            self.fails("kodecs-new/Cargo.toml: add /specs/**")

    def test_proofs_are_packaged(self):
        manifest = '[package]\nname = "kodecs-new"\n'
        self.write("kodecs-new/Cargo.toml", manifest + 'include = ["/src/**", "/specs/**"]\n')
        self.fails()
        self.write("kodecs-new/proofs/Lib.antt", "")
        self.fails("kodecs-new/Cargo.toml: add /proofs/**")
        for include in ("", 'include = ["/src/**", "/specs/**", "/proofs/**"]\n'):
            self.write("kodecs-new/Cargo.toml", manifest + include)
            self.fails()
        # Also enforced for crates without specs/Allows.antt (e.g. uncertified Rattle crates).
        self.write("kodecs-srt/proofs/Lib.antt", "")
        self.write("kodecs-srt/Cargo.toml", '[package]\nname = "kodecs-srt"\ninclude = ["/src/**"]\n')
        self.fails("kodecs-srt/Cargo.toml: add /proofs/**")

    def test_discarded_allocation(self):
        self.write(
            "kodecs-new/src/a.rt",
            "// let _ = v.try_push(1);\n/* let _ = v.try_push(1); */\n"
            "let _ = v.try_from(1); v.try_push(1)?;\n"
            "let _ = v.try_push(1)?;\n"
            "let _ = f(v.try_clone()?);\n"
            "let _ = v.try_extend_from_copies(p.get(at..).unwrap_or(&[])).map_err(|_| E)?;\n"
            "storage.try_reserve_exact(1).ok()?;\n"
            "let _ = storage.try_push(x).ok()?;\n"
            "let failed = v.try_push(1);\n"
            "let _ = { let ok = v.try_push(1); handle(ok) };\n"
            "let _ = match v.try_push(1) { Ok(()) => (), Err(e) => return Err(e) };\n"
            "let _ = if v.try_push(1).is_err() { return Err(e); };\n"
            "fn f() -> Result<(), E> { let _ = other(); v.try_push(1) }\n"
            "match v { _ => v.try_push(1)?, }\n"
            'let _ = "try_push(";\n',
        )
        self.fails()
        discards = (
            "let _ = v.try_push(1);",
            "let _ignored = v.try_push(1);",
            "let mut _ignored = v.try_clone();",
            "let _=v.try_extend_from_slice(s);",
            "let _ = v\n\t.try_reserve_exact(1);",
            "let _: Result<(), E> = v.try_clone();",
            "_ = v.try_append(w);",
            "let _ = Vec::try_with_capacity(1);",
            "let _ = Vec::try_new();",
            "let _ = Vec::try_new::<u8>();",
            "let _ = Vec::try_from_elem(0, 4);",
            "let _ = error::push(&mut v, 1);",
            "let _ = error::extend(&mut v, s);",
            "let _ = m.try_put(k, v);",
            "let _ = s.try_push_str(t);",
            "let _ = v.try_push(1).map_err(|_| E);",
            "let _ = if c { v.try_push(1) } else { Ok(()) };",
            "let _ = match x { A => v.try_push(1), _ => Ok(()) };",
            "let _ = { v.try_push(1) };",
            "let _ = { let buf = [0u8; 4]; v.try_push(1) };",
            "let _ = opt.map(|x| { v.try_push(x) });",
            "let _ = foo(if c { 1 } else { 2 }).try_push(1);",
            "v.try_push(1).ok();",
            "let _ = v.try_push(1).ok();",
            "v.try_clone().unwrap_or(Vec::new());",
            "v.try_clone().unwrap_or_else(|_| Vec::new());",
            "Vec::try_with_capacity(1).unwrap_or_default();",
        )
        for code in discards:
            self.write("kodecs-new/src/a.rt", f"\n{code}\n")
            self.fails("a.rt:2: report a failed allocation")
            self.write("kodecs-new/src/a.rt", "")
            self.write("kodecs-new/src/cases.rt", code)
            self.fails()
        # Imported `crate::error::{push, extend}` helpers, excluding `fn push`/`self.push`.
        self.write(
            "kodecs-new/src/a.rt",
            "use crate::error::{extend, push, Error};\n"
            "pub fn push(v: &mut Vec<u8>) -> Result<(), Error> {\n"
            "\tlet _ = other.push(1);\n"
            "\tif push(v, 1).is_err() { return Err(Error::Oom); }\n"
            "\textend(v, &[1])?;\n"
            "\tOk(())\n"
            "}\n",
        )
        self.fails()
        for code in (
            "use crate::error::{extend, push};\nlet _ = push(&mut v, 1);\n",
            "use crate::error::{extend, push};\npush(&mut v, 1).ok();\n",
            "use crate::error::extend;\nextend(&mut v, s).unwrap_or(());\n",
            "use crate::error::push as err_push;\nlet _ignored = err_push(&mut v, 1);\n",
        ):
            self.write("kodecs-new/src/a.rt", code)
            self.fails("a.rt:2: report a failed allocation")

    def test_miri_gates(self):
        for crate in ("kodecs-alsa", "kodecs-new-harness", "kodecs-new-reference"):
            self.write(f"{crate}/Cargo.toml", "")
        self.write("quest.toml", RATTLE_GATES + MIRI)
        self.fails()
        self.write("quest.toml", RATTLE_GATES)
        self.fails(*(f"{crate}: add a [tests.miri-" for crate in RATTLE))
        # The FFI and Rattle halves must share one ALSA gate.
        other = "".join(miri(crate) for crate in RATTLE if crate != "kodecs-alsa")
        good = miri("kodecs-alsa")
        for bad in (
            good.replace('"gate"', '"nightly"'),
            good.replace("kodecs-alsa/", "kodecs-v4l/"),
            good.replace("just miri kodecs-alsa", "just miri kodecs-v4l"),
        ):
            self.assertNotEqual(bad, good)
            self.write("quest.toml", RATTLE_GATES + other + bad)
            self.fails("kodecs-alsa: add a [tests.miri-alsa]")

    def test_hardware_core_needs_the_ffi_gate(self):
        self.write("kodecs-mediafoundation/Cargo.toml", "")
        self.write("quest.toml", RATTLE_GATES + MIRI.replace("miri-mediafoundation", "miri-rattle-mediafoundation"))
        self.fails("kodecs-mediafoundation: add a [tests.miri-mediafoundation]")

    def test_miri_crates_sync(self):
        all_crates = [f"kodecs-{c.removeprefix('kodecs-').removeprefix('rattle/')}" for c in RATTLE]
        gate = (
            "miri-crates *crates:\n"
            "\t#!/usr/bin/env bash\n"
            "\tset -euo pipefail\n"
            "\tif [[ $# -eq 0 ]]; then\n"
            f"\t\tset -- {' '.join(all_crates[:5])} \\\n"
            f"\t\t\t{' '.join(all_crates[5:])}\n"
            "\tfi\n"
        )
        self.write("quest.toml", RATTLE_GATES + MIRI)
        self.write("just/gate.just", gate)
        self.fails()
        self.write("just/gate.just", gate.replace("kodecs-new", ""))
        self.fails("just/gate.just: add kodecs-new to miri-crates default list")
        self.write("just/gate.just", gate.replace("kodecs-new", "kodecs-new kodecs-stale"))
        self.fails("just/gate.just: drop kodecs-stale from miri-crates default list")
        self.write("just/gate.just", gate.replace("kodecs-new", "kodecs-new kodecs-new"))
        self.fails("just/gate.just: duplicate kodecs-new in miri-crates default list")
        self.write("just/gate.just", "miri-crates *crates:\n\techo nope\n")
        self.fails("just/gate.just: could not parse miri-crates default list")

    def test_ref_unwind_safe(self):
        (self.root / "kodecs-new/src/test.rs").unlink()
        self.fails("kodecs-new: assert in a test")
        for code in (
            f"#[cfg(test)]\n#[test]\nfn a() {{\n{UNWIND}}}\n",
            f"#[cfg(test)]\nmod test {{\nfn b() {{}}\n{UNWIND}}}\n",
            f"#[cfg(test)]\nfn a(_: [u8; 4]) -> [u8; 4] {{\n{UNWIND}[0; 4]\n}}\n",
            f"#[cfg(all(test, not(miri)))]\nfn a(_: [u8; 4]) {{\n{UNWIND}}}\n",
            f'#[cfg(all(feature = "x", test))]\nmod test {{\n{UNWIND}}}\n',
        ):
            self.write("kodecs-new/src/lib.rs", code)
            self.fails()
        for code in (
            UNWIND,
            f"// #[cfg(test)]\n{UNWIND}",
            f"#[cfg(test)]\nmod test;\n{UNWIND}",
            f"#[cfg(test)]\nconst A: [u8; 4] = [0; 4];\n{UNWIND}",
            f"#[cfg(test)]\nmod test {{\nfn b() {{}}\n}}\n{UNWIND}",
            f"#[cfg(test)]\nmod test {{\n// {UNWIND}}}\n",
            f'#[cfg(any(test, feature = "fuzz"))]\nfn a() {{\n{UNWIND}}}\n',
            f"#[cfg(all(not(test), unix))]\nfn a() {{\n{UNWIND}}}\n",
            "#[cfg(test)]\nmod test {\nuse std::panic::RefUnwindSafe;\nimpl RefUnwindSafe for A {}\n}\n",
        ):
            self.write("kodecs-new/src/lib.rs", code)
            self.fails("kodecs-new: assert in a test")

    def test_mir_conflicts(self):
        self.write("kodecs-new/mir/sources.sha256", "a <<<<<<< b\n========\n")
        self.fails()
        self.write("rattle/rbsp/mir/rpkg.sha256", "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> main\n")
        self.fails("rpkg.sha256:1:", "rpkg.sha256:3:", "rpkg.sha256:5:")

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
        miri_with_rbsp = MIRI.replace(
            'paths = ["kodecs-new/"]',
            'paths = ["kodecs-new/", "rattle/rbsp/"]',
        )
        self.write(
            "quest.toml",
            f'{RATTLE_GATES}[tests.rattle-package.unit_inputs]\nkodecs-new = ["rattle/rbsp/"]\n{miri_with_rbsp}',
        )
        self.write("kodecs-new/snek.toml", 'deps = ["rbsp"]\n')
        self.assertEqual(invariants.check(self.root), [])
        self.write(
            "quest.toml",
            f"[tests.rattle]\npaths = {[path for path in RATTLE_PATHS if path != 'kodecs-new/']}\n"
            f"[tests.rattle-package.unit_inputs]\n{MIRI}",
        )
        self.fails(
            "kodecs-new: add kodecs-new/",
            "kodecs-new: add rattle/rbsp/ to [tests.rattle-package.unit_inputs]",
            "kodecs-new: add rattle/rbsp/ to [tests.miri-rattle-new].paths",
        )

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
        gate = "[tests.rattle]\npaths = {}\n[tests.rattle-package]\n" + MIRI
        covered = [*RATTLE_PATHS, "kodecs-*-harness/"]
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
    "miri setup --print-sysroot --target "*)
        dir=$MIRI_SYSROOT/lib/rustlib/$5
        [[ ! -e $dir/partial ]]
        mkdir -p "$dir"
        if [[ $MODE != incomplete ]]; then touch "$dir/.rustc-build-sysroot-hash"; fi
        if [[ $MODE == wrong ]]; then echo elsewhere; else echo "$MIRI_SYSROOT"; fi ;;
    "miri test "*armv7-unknown-linux-gnueabihf) echo "$MIRI_SYSROOT" >> "$HOME/narrow" ;;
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
            self.assertTrue(sibling.is_dir())
            (sibling / "keep").touch()
            run("first", "incomplete")
            run("first", "wrong")
            run("first")
            run("second")
            self.assertTrue((sibling / "keep").exists())
            self.assertEqual((root / "narrow").read_text(), tested.read_text())
            one, repeated, other = tested.read_text().splitlines()
            self.assertEqual(one, repeated)
            self.assertNotEqual(one, other)


if __name__ == "__main__":
    unittest.main()
