"""Selection and freshness of Rattle crates in Git, archives and releases."""

import hashlib
import importlib.util
import os
import subprocess
import tempfile
import unittest
from contextlib import chdir, contextmanager
from unittest.mock import patch
from pathlib import Path


SPEC = importlib.util.spec_from_file_location("rattle", Path(__file__).with_name("rattle.py"))
rattle = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(rattle)


CRATES = {
    Path("kodecs-a"): {"rs": {}, "deps": ["rbsp"]},
    Path("kodecs-b"): {"rs": {}, "deps": ["rbsp"]},
    Path("kodecs-c"): {"rs": {}},
    Path("rattle/rbsp"): {"rs": {}},
}


def package(name, *deps, publish=True):
    return {"name": name, "publish": None if publish else [],
            "dependencies": [{"path": dep} for dep in deps]}


class Scope(unittest.TestCase):
    def setUp(self):
        packages = [package("kodecs-a"), package("kodecs-b"), package("kodecs-c"),
                    package("driver", "kodecs-a"), package("unrelated"),
                    package("harness", "kodecs-a", publish=False)]
        self.enterContext(patch.object(rattle, "workspace_packages", return_value={
            Path(p["name"]).resolve(): p for p in packages
        }))

    def test_release(self):
        for paths, missing, expected in [
            (["quest/m0/task.md"], [], ("", "unchanged")),
            (["quest.toml", "just/gate.just", "unrelated/src/lib.rs"], [], ("", "unchanged")),
            (["kodecs-a/src/lib.rs"], [], ("", "changed")),
            (["driver/src/lib.rs"], [], ("", "changed")),
            (["kodecs-a/src/main.rt", "kodecs-a/mir/rpkg.sha256"], ["kodecs_a"], ("kodecs_a", "changed")),
            (["rattle/rbsp/src/bits.rt"], ["kodecs_b", "rbsp"], ("kodecs_a kodecs_b rbsp", "changed")),
            (["quest.toml"], ["kodecs_c"], ("kodecs_c", "unchanged")),
            (["Cargo.toml"], [], ("", "full")),
            (["Cargo.lock"], ["kodecs_c"], ("kodecs_c", "full")),
            (["Cargo.lock", "kodecs-a/proofs/Lib.antt"], [], ("kodecs_a", "full")),
            (["deleted/snek.toml"], [], ("", "full")),
        ]:
            with self.subTest(paths=paths), patch.object(rattle, "diff_paths", return_value=list(map(Path, paths))), \
                    patch.object(rattle, "missing_mir", return_value=missing):
                self.assertEqual(rattle.release_scope(CRATES, Path(".")), expected)

    def test_toolchain_precedes_public_mir(self):
        for path in ["snek.toml", "flake.nix", "flake.lock", "rust-toolchain.toml", "nix/pin.json",
                     "just/rattle.py", "just/rattle.just", ".github/workflows/release.yml", None]:
            paths = [Path(path)] if path else None
            with self.subTest(path=path), patch.object(rattle, "diff_paths", return_value=paths), \
                    patch.object(rattle, "missing_mir") as check:
                self.assertEqual(rattle.release_scope(CRATES, Path(".")), ("all", "full"))
                check.assert_not_called()

    def test_archives_follow_rattle_and_cargo(self):
        for paths, expected in [
            (["quest.toml", "just/gate.just", "kodecs-a/src/main.rt"], ["driver", "kodecs-a"]),
            (["rattle/rbsp/src/bits.rt"], ["driver", "kodecs-a", "kodecs-b"]),
            (["driver/src/lib.rs"], ["driver"]),
        ]:
            with self.subTest(paths=paths):
                self.assertEqual(rattle.changed_crates(CRATES, list(map(Path, paths))), list(map(Path, expected)))

    def test_explicit_misses(self):
        with patch.object(rattle, "discover", return_value=([], CRATES)), \
                patch.object(rattle, "diff_paths", side_effect=AssertionError), \
                patch.object(rattle, "package_in_copy") as verify:
            rattle.run("package", ["unrelated", "harness"], None)
            verify.assert_not_called()
            rattle.run("package", ["kodecs-a", "unrelated"], None)
            verify.assert_called_once_with([Path("kodecs-a")])
            with self.assertRaises(SystemExit):
                rattle.run("package", ["unknown"], None)

    def test_full_archive_selection(self):
        self.assertEqual(
            rattle.changed_crates(CRATES),
            list(map(Path, ["driver", "kodecs-a", "kodecs-b", "kodecs-c"])),
        )

    def test_full_archive_trigger(self):
        with patch.object(rattle, "diff_paths", return_value=[Path("Cargo.lock")]), \
                patch.object(rattle, "discover", return_value=([], CRATES)), \
                patch.object(rattle, "package_in_copy") as verify:
            rattle.run("package", [], None)
            verify.assert_called_once_with(
                list(map(Path, ["driver", "kodecs-a", "kodecs-b", "kodecs-c"])),
            )

    def test_only_public_404_is_a_miss(self):
        def probe(args, **kwargs):
            self.assertEqual(args[:3], ["snek", "upload", "--check"])
            if args[3] == "kodecs_a":
                return subprocess.CompletedProcess(args, 1, stderr="no public object has the MIR of kodecs_a (HTTP 404)")
            return subprocess.CompletedProcess(args, 0)

        with patch("subprocess.run", side_effect=probe):
            self.assertEqual(rattle.missing_mir(CRATES, Path(".")), ["kodecs_a"])
        for error in ["HTTP 403", "stale records", "connection to port 404 failed"]:
            with patch("subprocess.run", return_value=subprocess.CompletedProcess([], 1, stderr=error)), \
                    self.assertRaises(SystemExit):
                rattle.missing_mir(CRATES, Path("."))


def records(root, paths, prefix=""):
    return "".join(f"{hashlib.sha256((root / path).read_bytes()).hexdigest()}  {prefix}{path}\n" for path in paths)


def fixture(crate):
    generated = crate / "src/generated"
    generated.mkdir(parents=True)
    (crate / "mir").mkdir()
    (crate / "proofs").mkdir()
    (crate / "Cargo.toml.orig").touch()
    (crate / "snek.toml").write_bytes(b"[rs]\n")
    (generated / "snek.toml").write_bytes(b"[rs]\n")
    for module in ("api", "mir", "rt", "simd"):
        (generated / f"{module}.rs").touch()
    digest = "a" * 64
    (generated / "lib.rs").write_bytes(f"// snek-rpkg-sha256: {digest}\npub use api::*;\n".encode())
    modules = ["lib.rs", "snek.toml", "api.rs", "mir.rs", "rt.rs", "simd.rs"]
    (generated / "manifest.sha256").write_text(records(generated, modules))
    (crate / "src/lib.rt").touch()
    (crate / "proofs/Lib.antt").touch()
    sources = records(crate, ["src/lib.rt", "proofs/Lib.antt"], f"rattle/{crate.name.replace('-', '_')}/")
    external = ["snek.toml", "SNEK_PRINT_DIGEST", ":metadata", "rattle/rbsp/src/lib.rt",
                "rattle/interpret/src/main.rt", "rattle/mirtext/src/main.rt"]
    (crate / "mir/sources.sha256").write_text(sources + "".join(f"{digest}  {p}\n" for p in external))
    (crate / "mir/rpkg.sha256").write_text(f"{digest}  rpkg.json\n" + records(crate / "mir", ["sources.sha256"]))


@contextmanager
def corrupt(file, value):
    original = file.read_bytes() if file.exists() else None
    try:
        if value is None:
            file.unlink()
        else:
            file.write_bytes(value)
        yield
    finally:
        if original is None:
            file.unlink()
        else:
            file.write_bytes(original)


class Freshness(unittest.TestCase):
    def setUp(self):
        self.enterContext(chdir(self.enterContext(tempfile.TemporaryDirectory())))
        self.crate = Path("kodecs-aac")
        fixture(self.crate)

    def release(self):
        crate = self.crate
        with patch.object(rattle, "discover", return_value=([], {crate: {"rs": {}}})), \
                patch.object(rattle, "workspace"), patch("subprocess.run"), \
                patch("subprocess.check_output", return_value=b""), \
                patch.object(rattle, "materialize", return_value={crate: {crate: []}}), \
                patch("subprocess.call", return_value=0) as call:
            rattle.run("release", ["release-plz"], None)
            return call

    def test_release(self):
        before = os.environ.copy()
        self.release().assert_called_once_with(["release-plz", "--allow-dirty"],
                                               env=dict(before, SNEK_ALLOW_MATERIALIZED="1"))
        self.assertEqual(os.environ, before)

    def test_no_materialization(self):
        with patch.object(rattle, "discover", return_value=([], {})), \
                patch("subprocess.call", return_value=1) as call:
            self.assertEqual(rattle.run("release", ["release-plz"], None), 1)
            self.assertEqual(call.call_args.args, (["release-plz"],))
            self.assertNotIn("SNEK_ALLOW_MATERIALIZED", call.call_args.kwargs["env"])

    def test_corruption_blocks_release(self):
        sources = records(self.crate / "mir", ["sources.sha256"]).encode()
        for path, value in [
            ("src/generated/api.rs", b"edited"),
            ("src/generated/extra.rs", b""),
            ("src/generated/manifest.sha256", None),
            ("src/generated/manifest.sha256", b""),
            ("src/lib.rt", b"edited"),
            ("proofs/Lib.antt", b"edited"),
            ("proofs/Lib.antt", None),
            ("src/extra.rt", b""),
            ("mir/sources.sha256", None),
            ("mir/sources.sha256", (self.crate / "mir/sources.sha256").read_bytes() + b"a" * 64 + b"  :other\n"),
            ("mir/rpkg.sha256", None),
            ("mir/rpkg.sha256", b""),
            ("mir/rpkg.sha256", sources),
            ("mir/rpkg.sha256", b"b" * 64 + b"  rpkg.json\n" + sources),
            ("mir/rpkg.sha256", b"a" * 64 + b"  rpkg.json\n"),
            ("snek.toml", b"edited"),
        ]:
            with self.subTest(path=path, value=value), corrupt(self.crate / path, value), self.assertRaises(SystemExit):
                self.release()

    def test_duplicate_manifest_entry(self):
        manifest = self.crate / "src/generated/manifest.sha256"
        manifest.write_bytes(manifest.read_bytes() * 2)
        with self.assertRaises(SystemExit):
            self.release()


class BuildScripts(unittest.TestCase):
    def test_guards(self):
        # Compile the actual build scripts, without compiling any codec or needing the MIR cache.
        for manifest in sorted(Path().glob("kodecs-*/snek.toml")):
            with self.subTest(crate=manifest.parent), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                crate = root / manifest.parent
                fixture(crate)
                out = root / "out"
                out.mkdir()
                binary = root / ("build.exe" if os.name == "nt" else "build")
                subprocess.run(["rustc", "--edition=2024", manifest.parent / "build.rs", "-o", binary], check=True)
                (root / "just").mkdir()
                (root / "just/rattle.py").write_text("raise SystemExit('test emit')\n")

                def build(allow=None):
                    env = dict(os.environ, OUT_DIR=str(out), CARGO_MANIFEST_DIR=str(crate), OPT_LEVEL="0")
                    env.pop("SNEK_ALLOW_MATERIALIZED", None)
                    if allow is not None:
                        env["SNEK_ALLOW_MATERIALIZED"] = allow
                    return subprocess.run([binary], cwd=crate, env=env, text=True, capture_output=True)

                clean = build()
                self.assertEqual(clean.returncode, 0, clean.stderr)
                for path in ("src/generated/manifest.sha256", "mir/sources.sha256", "src/generated/lib.rs",
                             "mir/rpkg.sha256", "src/generated/snek.toml"):
                    with self.subTest(missing=path), corrupt(crate / path, None):
                        result = build("1")
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(path, result.stderr)
                        self.assertNotIn("test emit", result.stderr)
                for path, value in [
                    ("snek.toml", b"changed exports"),
                    ("mir/rpkg.sha256", b"b" * 64 + b"  rpkg.json\n"),
                    ("src/generated/lib.rs", (crate / "src/generated/lib.rs").read_bytes() * 2),
                ]:
                    with self.subTest(edited=path), corrupt(crate / path, value):
                        result = build()
                        self.assertNotEqual(result.returncode, 0)
                        self.assertNotIn("test emit", result.stderr)
                (crate / "Cargo.toml.orig").unlink()
                for allow in (None, "0"):
                    with self.subTest(mode="stray", allow=allow):
                        result = build(allow)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn("src/generated", result.stderr)
                        self.assertNotIn("test emit", result.stderr)
                with self.subTest(mode="release"):
                    result = build("1")
                    self.assertIn("test emit", result.stderr)
                    self.assertNotIn("cargo::rerun-if-env-changed=PATH", result.stdout)
                    self.assertIn("cargo::rerun-if-changed=mir/sources.sha256", result.stdout)
                    self.assertIn("cargo::rerun-if-changed=specs", result.stdout)
                    self.assertIn("cargo::rerun-if-env-changed=SNEK_ALLOW_MATERIALIZED", result.stdout)


class PackageIsolation(unittest.TestCase):
    def test_rattle_workers(self):
        with patch.dict(os.environ, {"QUEST_WORKERS": "4"}, clear=False):
            self.assertEqual(rattle.rattle_workers(10), 4)
            self.assertEqual(rattle.rattle_workers(2), 2)
            self.assertEqual(rattle.rattle_workers(0), 1)
        with patch.dict(os.environ, {"QUEST_WORKERS": "0"}, clear=False):
            self.assertEqual(rattle.rattle_workers(5), 1)
        with patch.dict(os.environ, {"QUEST_WORKERS": ""}, clear=False):
            self.assertEqual(rattle.rattle_workers(10), 8)

    def test_mbx_cache_dir(self):
        with patch.dict(os.environ, {"MBX_DISABLE": "1", "MBX_CACHE_DIR": "/var/cache/mbx"}, clear=False):
            self.assertIsNone(rattle.mbx_cache_dir())
        with patch.dict(os.environ, {"MBX_CACHE_DIR": "/custom/mbx"}, clear=False):
            os.environ.pop("MBX_DISABLE", None)
            self.assertEqual(rattle.mbx_cache_dir(), "/custom/mbx")
        clean = {k: v for k, v in os.environ.items() if k not in ("MBX_DISABLE", "MBX_CACHE_DIR")}
        with patch.dict(os.environ, clean, clear=True), \
                patch("shutil.which", return_value="/usr/bin/mbx"), \
                patch("subprocess.run", return_value=subprocess.CompletedProcess([], 0, stdout="/var/cache/mbx/actions\n")):
            self.assertEqual(rattle.mbx_cache_dir(), "/var/cache/mbx")
        with patch.dict(os.environ, clean, clear=True), patch("shutil.which", return_value=None):
            self.assertIsNone(rattle.mbx_cache_dir())

    def test_package_cargo_env(self):
        temp = Path("/tmp/pkg-verify")
        with patch.dict(os.environ, {"XDG_CACHE_HOME": "/host/cache"}, clear=True):
            cached = rattle.package_cargo_env(temp, "/var/cache/mbx")
            self.assertEqual(cached["XDG_CACHE_HOME"], str(temp / "cache"))
            self.assertEqual(cached["MBX_CACHE_DIR"], "/var/cache/mbx")
            self.assertEqual(cached["MBX_BUILD_SCRIPT_EXECUTION"], "false")
            self.assertEqual(cached["MBX_REMOTE_URL"], "")
            self.assertEqual(cached["MBX_TARGET_SEED"], "false")
            self.assertNotIn("MBX_DISABLE", cached)

            uncached = rattle.package_cargo_env(temp, None)
            self.assertEqual(uncached["XDG_CACHE_HOME"], str(temp / "cache"))
            self.assertEqual(uncached["MBX_DISABLE"], "1")
            self.assertEqual(uncached["RUSTC_WRAPPER"], "")


if __name__ == "__main__":
    unittest.main()
