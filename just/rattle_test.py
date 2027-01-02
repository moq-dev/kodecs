"""Selection and freshness of Rattle crates in Git, archives and releases."""

import hashlib
import importlib.util
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
from contextlib import chdir, contextmanager, redirect_stderr, redirect_stdout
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
            (["quest/m0/task.md"], [], ""),
            (["quest.toml", "just/gate.just", "unrelated/src/lib.rs"], [], ""),
            (["kodecs-a/src/lib.rs"], [], ""),
            (["driver/src/lib.rs"], [], ""),
            (["kodecs-a/src/main.rt", "kodecs-a/mir/rpkg.sha256"], ["kodecs_a"], "kodecs_a"),
            (["rattle/rbsp/src/bits.rt"], ["kodecs_b", "rbsp"], "kodecs_a kodecs_b rbsp"),
            (["quest.toml"], ["kodecs_c"], "kodecs_c"),
            (["Cargo.toml"], [], ""),
            (["Cargo.lock"], ["kodecs_c"], "kodecs_c"),
            (["Cargo.lock", "kodecs-a/proofs/Lib.antt"], [], "kodecs_a"),
            (["deleted/snek.toml"], [], ""),
        ]:
            with self.subTest(paths=paths), patch.object(rattle, "diff_paths", return_value=list(map(Path, paths))), \
                    patch.object(rattle, "missing_mir", return_value=missing):
                self.assertEqual(rattle.release_scope(CRATES, Path(".")), expected)

    def test_toolchain_precedes_public_mir(self):
        for path in ["snek.toml", "flake.nix", "flake.lock", "rust-toolchain.toml", "nix/pin.json",
                     ".gitattributes", "just/rattle.py", "just/rattle.just",
                     ".github/workflows/release.yml", ".github/release-base.sh", None]:
            paths = [Path(path)] if path else None
            with self.subTest(path=path), patch.object(rattle, "diff_paths", return_value=paths), \
                    patch.object(rattle, "missing_mir") as check:
                self.assertEqual(rattle.release_scope(CRATES, Path(".")), "all")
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


class ReleaseDetection(unittest.TestCase):
    REPO_ROOT = Path(__file__).resolve().parent.parent

    def _init_workspace(self, root, crates, disabled=(), tags=(), ws_version=None):
        """Create a minimal workspace Cargo.toml, .release-plz.toml, member manifests, and git tags."""
        subprocess.run(["git", "init", "-q", str(root)], check=True)
        subprocess.run(["git", "-C", str(root), "config", "user.email", "test@example.com"], check=True)
        subprocess.run(["git", "-C", str(root), "config", "user.name", "Test"], check=True)
        ws_pkg = f'\n[workspace.package]\nversion = "{ws_version}"\n' if ws_version else ""
        members = ", ".join(f'"{name}"' for name in crates)
        (root / "Cargo.toml").write_text(f"[workspace]\nmembers = [{members}]\n{ws_pkg}", encoding="utf-8")
        rp_entries = "".join(f'[[package]]\nname = "{name}"\nrelease = false\n' for name in disabled)
        (root / ".release-plz.toml").write_text(f"[workspace]\nrelease_always = false\n{rp_entries}", encoding="utf-8")
        for name, spec in crates.items():
            cdir = root / name
            cdir.mkdir(parents=True, exist_ok=True)
            ver = spec["version"]
            ver_line = "version.workspace = true" if ver == "workspace" else f'version = "{ver}"'
            pub_line = "" if spec.get("publish", True) else "publish = false\n"
            (cdir / "Cargo.toml").write_text(f'[package]\nname = "{name}"\n{ver_line}\n{pub_line}', encoding="utf-8")
        subprocess.run(["git", "-C", str(root), "add", "."], check=True)
        subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "init"], check=True)
        for tag in tags:
            subprocess.run(["git", "-C", str(root), "tag", tag], check=True)

    def test_semver_ordering(self):
        self.assertGreater(rattle.parse_semver("0.10.0"), rattle.parse_semver("0.9.0"))
        self.assertGreater(rattle.parse_semver("0.3.0"), rattle.parse_semver("0.3.0-alpha.1"))
        self.assertGreater(rattle.parse_semver("0.3.0-alpha.2"), rattle.parse_semver("0.3.0-alpha.1"))
        self.assertGreater(rattle.parse_semver("0.3.0-alpha.beta"), rattle.parse_semver("0.3.0-alpha.9"))
        self.assertEqual(rattle.parse_semver("1.2.3+build.1"), rattle.parse_semver("1.2.3"))
        for bad in ["", "1.2", "01.2.3", "foo", "1.2.3-01", "v1.2.3"]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rattle.parse_semver(bad)

    def test_is_release_commit_cases_and_fail_closed(self):
        crates = {
            "kodecs-a": {"version": "0.10.0"},
            "kodecs-b": {"version": "workspace"},
            "kodecs-harness": {"version": "0.0.0", "publish": False},
            "kodecs-new": {"version": "0.1.0"},
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            self._init_workspace(
                root,
                crates,
                disabled=["kodecs-new"],
                tags=["kodecs-a-v0.9.0", "kodecs-a-v0.10.0", "kodecs-b-v0.2.0"],
                ws_version="0.2.0",
            )
            self.assertEqual(rattle.unreleased_packages(root), (False, []))
            self.assertFalse(rattle.detect_release_commit(root))

            # Version ahead of latest tag -> release commit naming the crate.
            (root / "kodecs-a/Cargo.toml").write_text('[package]\nname = "kodecs-a"\nversion = "0.10.1"\n')
            self.assertEqual(rattle.unreleased_packages(root), (True, ["kodecs-a"]))
            self.assertTrue(rattle.detect_release_commit(root))

            # Older version that IS already tagged while a newer tag also exists -> not a release commit.
            (root / "kodecs-a/Cargo.toml").write_text('[package]\nname = "kodecs-a"\nversion = "0.9.0"\n')
            self.assertEqual(rattle.unreleased_packages(root), (False, []))

            # Backport version NOT in tags -> release commit (fail closed).
            (root / "kodecs-a/Cargo.toml").write_text('[package]\nname = "kodecs-a"\nversion = "0.9.1"\n')
            self.assertEqual(rattle.unreleased_packages(root), (True, ["kodecs-a"]))
            (root / "kodecs-a/Cargo.toml").write_text('[package]\nname = "kodecs-a"\nversion = "0.10.0"\n')

            # Unknown/unparsable tag -> fail closed (True, None).
            with redirect_stderr(io.StringIO()):
                self.assertEqual(
                    rattle.unreleased_packages(root, tags=["kodecs-a-v0.10.0", "kodecs-a-vbad", "kodecs-b-v0.2.0"]),
                    (True, None),
                )
            # Missing tag for publishable crate -> fail closed (True, None).
            with redirect_stderr(io.StringIO()):
                self.assertEqual(rattle.unreleased_packages(root, tags=["kodecs-a-v0.10.0"]), (True, None))
            # git tag failure -> fail closed (True, None).
            with redirect_stderr(io.StringIO()), \
                    patch("subprocess.check_output", side_effect=subprocess.CalledProcessError(128, "git")):
                self.assertEqual(rattle.unreleased_packages(root), (True, None))
            # Unparsable .release-plz.toml -> fail closed (True, None).
            with redirect_stderr(io.StringIO()), corrupt(root / ".release-plz.toml", b"[[broken"):
                self.assertEqual(rattle.unreleased_packages(root), (True, None))
            # Unparsable root Cargo.toml or malformed [workspace].package -> fail closed (True, None).
            with redirect_stderr(io.StringIO()), corrupt(root / "Cargo.toml", b"[workspace\n"):
                self.assertEqual(rattle.unreleased_packages(root), (True, None))
            with redirect_stderr(io.StringIO()), corrupt(
                root / "Cargo.toml", b'[workspace]\nmembers = ["kodecs-a"]\npackage = "bad"\n'
            ):
                self.assertEqual(rattle.unreleased_packages(root), (True, None))
            # Unparsable member Cargo.toml -> fail closed (True, None).
            with redirect_stderr(io.StringIO()), corrupt(root / "kodecs-a/Cargo.toml", b"not toml = ["):
                self.assertEqual(rattle.unreleased_packages(root), (True, None))

    def test_release_verify_includes_unreleased_crates(self):
        packages = [package("kodecs-a"), package("kodecs-b"), package("kodecs-c"),
                    package("driver", "kodecs-a"), package("unrelated")]
        with patch.object(rattle, "workspace_packages", return_value={Path(p["name"]).resolve(): p for p in packages}), \
                patch.object(rattle, "discover", return_value=([], CRATES)), \
                patch.object(rattle, "diff_paths", return_value=[Path("README.md")]), \
                patch.dict(os.environ, {"QUEST_RELEASE_VERIFY": "1"}, clear=False):
            # Even with no diff since pkg_base, unreleased Rattle crates are still verified.
            with patch.object(rattle, "unreleased_packages", return_value=(True, ["kodecs-a", "unrelated"])), \
                    patch.object(rattle, "package_in_copy") as verify:
                rattle.run("package", [], None)
                verify.assert_called_once_with([Path("kodecs-a")])
            # If release detection fails closed (None), verify the full publishable Rattle set.
            with patch.object(rattle, "unreleased_packages", return_value=(True, None)), \
                    patch.object(rattle, "package_in_copy") as verify:
                rattle.run("package", [], None)
                verify.assert_called_once_with(
                    list(map(Path, ["driver", "kodecs-a", "kodecs-b", "kodecs-c"])),
                )

    def test_detect_mir_needed_and_fail_closed(self):
        base = "a" * 40
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            root = Path(".")
            (root / "snek.toml").write_text('mir-url = "https://mir.moq.dev"\n', encoding="utf-8")
            crate = Path("kodecs-a")
            fixture(crate)
            crates = {crate: {"rs": {}}}

            # Non-Rattle diff + HTTP 200 HEAD probe -> mir_needed is False.
            seen_cmds = []

            def curl_ok(cmd, **kwargs):
                seen_cmds.append(cmd)
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            with patch("subprocess.check_output", return_value=b"README.md\0kodecs-a/src/lib.rs\0"), \
                    patch.object(rattle, "discover_checked", return_value=([], crates)), \
                    patch("subprocess.run", side_effect=curl_ok):
                self.assertFalse(rattle.detect_mir_needed(base))
            self.assertEqual(len(seen_cmds), 1)
            self.assertIn("--head", seen_cmds[0])
            self.assertIn("--fail", seen_cmds[0])
            self.assertIn(f"https://mir.moq.dev/{'a' * 64}.rpkg.zst?snek_probe=", seen_cmds[0][-1])

            # Missing or invalid baseline -> fail closed (True).
            with redirect_stderr(io.StringIO()):
                for bad_base in ["", "not-a-sha", "a" * 39]:
                    self.assertTrue(rattle.detect_mir_needed(bad_base))

            # git diff error -> fail closed (True).
            with redirect_stderr(io.StringIO()), \
                    patch("subprocess.check_output", side_effect=subprocess.CalledProcessError(128, "git")):
                self.assertTrue(rattle.detect_mir_needed(base))

            # Every proof input path triggers mir_needed=True without invoking curl.
            for trigger in [
                "kodecs-a/src/lib.rt",
                "kodecs-a/proofs/Lib.antt",
                "kodecs-a/snek.toml",
                "kodecs-a/mir/rpkg.sha256",
                "snek.toml",
                "flake.nix",
                "flake.lock",
                "nix/snek-v0.3.0.json",
                "rust-toolchain.toml",
                ".gitattributes",
                "just/rattle.py",
                "just/rattle.just",
                ".github/workflows/release.yml",
                ".github/release-base.sh",
            ]:
                with self.subTest(trigger=trigger), redirect_stderr(io.StringIO()), \
                        patch("subprocess.check_output", return_value=trigger.encode() + b"\0"), \
                        patch("subprocess.run", side_effect=AssertionError("curl must not run")):
                    self.assertTrue(rattle.detect_mir_needed(base))

            # Failed HEAD probe (404 or network error or OSError) -> fail closed (True).
            for effect in [
                subprocess.CompletedProcess([], 22, stderr="HTTP 404"),
                subprocess.CompletedProcess([], 6, stderr="Could not resolve host"),
                subprocess.CompletedProcess([], 28, stderr="Operation timed out"),
                OSError("curl missing"),
            ]:
                with self.subTest(effect=effect), redirect_stderr(io.StringIO()), \
                        patch("subprocess.check_output", return_value=b"README.md\0"), \
                        patch.object(rattle, "discover_checked", return_value=([], crates)), \
                        patch("subprocess.run", side_effect=effect if isinstance(effect, Exception) else None,
                              return_value=None if isinstance(effect, Exception) else effect):
                    self.assertTrue(rattle.detect_mir_needed(base))

            # Corrupt/missing root snek.toml, mir/rpkg.sha256, mir/sources.sha256, or discovery error -> fail closed.
            for path, value in [
                ("snek.toml", b"invalid = ["),
                ("snek.toml", b'mir-url = "http://insecure.example"\n'),
                ("kodecs-a/mir/rpkg.sha256", None),
                ("kodecs-a/mir/rpkg.sha256", b"bad line\n"),
                ("kodecs-a/mir/sources.sha256", b"tampered\n"),
            ]:
                with self.subTest(corrupt=path, value=value), redirect_stderr(io.StringIO()), \
                        corrupt(root / path, value), \
                        patch("subprocess.check_output", return_value=b"README.md\0"), \
                        patch.object(rattle, "discover_checked", return_value=([], crates)), \
                        patch("subprocess.run", side_effect=AssertionError("curl must not run")):
                    self.assertTrue(rattle.detect_mir_needed(base))

            with redirect_stderr(io.StringIO()), \
                    patch("subprocess.check_output", return_value=b"README.md\0"), \
                    patch.object(rattle, "discover_checked", side_effect=ValueError("orphan .rt")):
                self.assertTrue(rattle.detect_mir_needed(base))

    @unittest.skipIf(os.name == "nt", "release workflow shell scripts run on Linux only (Windows jq emits CRLF)")
    def test_release_base_script_splits_mir_and_pkg(self):
        script = self.REPO_ROOT / ".github/release-base.sh"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "repo"
            root.mkdir()
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.email", "test@example.com"], check=True)
            subprocess.run(["git", "-C", str(root), "config", "user.name", "Test"], check=True)
            shas = []
            for i in range(6):
                (root / "f").write_text(f"{i}\n")
                subprocess.run(["git", "-C", str(root), "add", "f"], check=True)
                subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", f"c{i}"], check=True)
                shas.append(subprocess.check_output(["git", "-C", str(root), "rev-parse", "HEAD"], text=True).strip())
            # shas[0] (oldest) -> shas[5] (HEAD)
            # Also create an unrelated non-ancestor commit.
            subprocess.run(["git", "-C", str(root), "checkout", "-q", "--orphan", "other"], check=True)
            (root / "f").write_text("other\n")
            subprocess.run(["git", "-C", str(root), "add", "f"], check=True)
            subprocess.run(["git", "-C", str(root), "commit", "-q", "-m", "other"], check=True)
            other_sha = subprocess.check_output(["git", "-C", str(root), "rev-parse", "HEAD"], text=True).strip()
            subprocess.run(["git", "-C", str(root), "checkout", "-q", shas[5]], check=True)

            bin_dir = Path(tmp) / "bin"
            bin_dir.mkdir()
            calls_log = Path(tmp) / "gh.calls"
            fixtures_file = Path(tmp) / "fixtures.json"
            fake_gh = bin_dir / "gh"
            fake_gh.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, sys\n"
                "data = json.loads(open(os.environ['GH_FIXTURES']).read())\n"
                "args = sys.argv[1:]\n"
                "assert args[0] == 'api'\n"
                "path = args[1]\n"
                "open(os.environ['GH_LOG'], 'a').write(path + '\\n')\n"
                "if path in data.get('fail', []):\n"
                "    sys.stderr.write('simulated api error\\n')\n"
                "    sys.exit(1)\n"
                "payload = data[path]\n"
                "if '--jq' in args:\n"
                "    jq = args[args.index('--jq') + 1]\n"
                "    import subprocess\n"
                "    r = subprocess.run(['jq', '-r', jq], input=json.dumps(payload), text=True)\n"
                "    sys.exit(r.returncode)\n"
                "print(json.dumps(payload))\n"
            )
            fake_gh.chmod(0o755)

            def run_base(fixtures, *extra_args, head_sha=shas[5]):
                calls_log.write_text("")
                fixtures_file.write_text(json.dumps(fixtures))
                env = dict(
                    os.environ,
                    PATH=f"{bin_dir}:{os.environ['PATH']}",
                    GITHUB_REPOSITORY="moq-dev/kodecs",
                    GITHUB_SHA=head_sha,
                    GH_FIXTURES=str(fixtures_file),
                    GH_LOG=str(calls_log),
                )
                r = subprocess.run(["bash", str(script), *extra_args], cwd=root, env=env, capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stderr)
                out = dict(line.split("=", 1) for line in r.stdout.splitlines() if "=" in line)
                calls = [line for line in calls_log.read_text().splitlines() if line]
                return out, calls

            runs_ep = "repos/moq-dev/kodecs/actions/workflows/release.yml/runs?branch=main&event=push&per_page=100"
            jobs_ep = lambda rid: f"repos/moq-dev/kodecs/actions/runs/{rid}/jobs?per_page=100"

            # Run 106: current HEAD (must be skipped on rerun)
            # Run 105: non-ancestor (must be skipped)
            # Run 104: cancelled run with skipped mir (must NOT be trusted!)
            # Run 103: in_progress run with skipped mir (must NOT be trusted!)
            # Run 102 (shas[3]): completed non-release push where Detect succeeded and mir was skipped -> valid mir_base!
            # Run 101 (shas[2]): failed verify-rattle-package, succeeded mir -> NOT valid pkg_base
            # Run 100 (shas[1]): earlier release where verify-rattle-package succeeded -> valid pkg_base!
            fixtures = {
                runs_ep: {
                    "workflow_runs": [
                        {"id": 106, "head_sha": shas[5], "conclusion": "success"},
                        {"id": 105, "head_sha": other_sha, "conclusion": "success"},
                        {"id": 104, "head_sha": shas[4], "conclusion": "cancelled"},
                        {"id": 103, "head_sha": shas[4], "conclusion": None},
                        {"id": 102, "head_sha": shas[3], "conclusion": "success"},
                        {"id": 101, "head_sha": shas[2], "conclusion": "failure"},
                        {"id": 100, "head_sha": shas[1], "conclusion": "success"},
                    ]
                },
                jobs_ep(104): {"jobs": [
                    {"name": "Detect Rattle", "conclusion": "success"},
                    {"name": "Publish proven MIR", "conclusion": "skipped"},
                ]},
                jobs_ep(103): {"jobs": [
                    {"name": "Detect Rattle", "conclusion": "success"},
                    {"name": "Publish proven MIR", "conclusion": "skipped"},
                ]},
                jobs_ep(102): {"jobs": [
                    {"name": "Detect Rattle", "conclusion": "success"},
                    {"name": "Publish proven MIR", "conclusion": "skipped"},
                    {"name": "verify-rattle-package", "conclusion": "skipped"},
                    {"name": "Plz", "conclusion": "success"},
                ]},
                jobs_ep(101): {"jobs": [
                    {"name": "Detect Rattle", "conclusion": "success"},
                    {"name": "Publish proven MIR", "conclusion": "success"},
                    {"name": "verify-rattle-package", "conclusion": "failure"},
                ]},
                jobs_ep(100): {"jobs": [
                    {"name": "Detect Rattle", "conclusion": "success"},
                    {"name": "Publish proven MIR", "conclusion": "success"},
                    {"name": "verify-rattle-package", "conclusion": "success"},
                    {"name": "Plz", "conclusion": "success"},
                ]},
            }

            # Full lookup finds both mir_base (shas[3]) and pkg_base (shas[1]) independently.
            out, calls = run_base(fixtures)
            self.assertEqual(out, {"mir_base": shas[3], "pkg_base": shas[1]})

            # --job "Publish proven MIR" stops at run 102 without scanning runs 101 or 100!
            out_mir, calls_mir = run_base(fixtures, "--job", "Publish proven MIR")
            self.assertEqual(out_mir, {"mir_base": shas[3]})
            self.assertNotIn(jobs_ep(101), calls_mir)
            self.assertNotIn(jobs_ep(100), calls_mir)

            # --job "verify-rattle-package" returns only pkg_base (shas[1]).
            out_pkg, _ = run_base(fixtures, "--job", "verify-rattle-package")
            self.assertEqual(out_pkg, {"pkg_base": shas[1]})

            # Network error on runs API -> fail closed to empty baselines.
            out_err, _ = run_base({"fail": [runs_ep]})
            self.assertEqual(out_err, {"mir_base": "", "pkg_base": ""})

            # Network error mid-loop on jobs API -> mir_base kept if already found, unfound pkg_base empty.
            fixtures_mid_err = dict(fixtures, fail=[jobs_ep(101)])
            out_mid, _ = run_base(fixtures_mid_err)
            self.assertEqual(out_mid, {"mir_base": shas[3], "pkg_base": ""})

    @unittest.skipIf(os.name == "nt", "release workflow shell scripts run on Linux only")
    def test_early_tip_exit_step_from_release_workflow(self):
        # Extract the exact bash snippet of the `tip` step from .github/workflows/release.yml.
        workflow = (self.REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")
        match = re.search(
            r"id: tip\n(?:[^\n]*\n)*?        run: \|\n((?:          [^\n]*\n)+)",
            workflow,
        )
        self.assertIsNotNone(match, "tip step not found in release.yml")
        script = textwrap.dedent(match.group(1))

        head_sha = "1" * 40
        newer_sha = "2" * 40
        with tempfile.TemporaryDirectory() as tmp:
            bin_dir = Path(tmp) / "bin"
            bin_dir.mkdir()
            fake_git = bin_dir / "git"
            fake_git.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' \"$FAKE_GIT_OUT\"\n"
                "exit \"${FAKE_GIT_RC:-0}\"\n"
            )
            fake_git.chmod(0o755)

            def run_tip(git_out, git_rc=0):
                gh_out = Path(tmp) / "github_output"
                gh_out.write_text("")
                env = dict(
                    os.environ,
                    PATH=f"{bin_dir}:{os.environ['PATH']}",
                    GITHUB_REPOSITORY="moq-dev/kodecs",
                    GITHUB_SHA=head_sha,
                    GITHUB_OUTPUT=str(gh_out),
                    FAKE_GIT_OUT=git_out,
                    FAKE_GIT_RC=str(git_rc),
                )
                r = subprocess.run(["bash", "-euo", "pipefail", "-c", script], env=env, capture_output=True, text=True)
                self.assertEqual(r.returncode, 0, r.stderr)
                return dict(line.split("=", 1) for line in gh_out.read_text().splitlines() if "=" in line)

            self.assertEqual(run_tip(f"{newer_sha}\trefs/heads/main"), {"skip": "true"})
            self.assertEqual(run_tip(f"{head_sha}\trefs/heads/main"), {"skip": "false"})
            # Fail closed on network failure or malformed output.
            self.assertEqual(run_tip("fatal: unable to access", git_rc=128), {"skip": "false"})
            self.assertEqual(run_tip("not-a-sha\trefs/heads/main"), {"skip": "false"})
            self.assertEqual(run_tip(""), {"skip": "false"})

    def test_release_workflow_job_if_conditions(self):
        # Parse and evaluate the actual job `if:` expressions from .github/workflows/release.yml
        # to guarantee GitHub's job-skipping semantics never skip a required gate or allow
        # `release` to run after a failed/cancelled upstream job.
        workflow = (self.REPO_ROOT / ".github/workflows/release.yml").read_text(encoding="utf-8")

        def job_if(job_id):
            match = re.search(
                rf"^  {re.escape(job_id)}:\n(?:    [^\n]*\n)*?    if: >-\n((?:      [^\n]*\n)+)",
                workflow,
                re.MULTILINE,
            )
            self.assertIsNotNone(match, f"if: not found for job {job_id}")
            return " ".join(line.strip() for line in match.group(1).splitlines())

        exprs = {j: job_if(j) for j in ("mir", "verify-rattle-package", "release")}
        # `release` must directly need `mir` so a failed `mir` blocks `release` even when
        # `verify-rattle-package` is skipped on a non-release push.
        self.assertIn("needs: [detect, mir, verify-rattle-package]", workflow)

        def eval_expr(expr, *, cancelled=False, detect_result="success", outputs=None,
                      mir_result="skipped", pkg_result="skipped"):
            outputs = outputs or {}
            # Translate GitHub Actions expression syntax to Python for the known identifiers.
            py = expr
            py = py.replace("!cancelled()", str(not cancelled))
            py = py.replace("!github.event.repository.private", "True")
            py = py.replace("!github.event.deleted", "True")
            py = py.replace("github.repository", "'moq-dev/kodecs'")
            py = py.replace("github.ref", "'refs/heads/main'")
            py = py.replace("needs.detect.result", repr(detect_result))
            py = py.replace("needs.mir.result", repr(mir_result))
            py = py.replace("needs.verify-rattle-package.result", repr(pkg_result))
            for key in ("has_rattle", "mir_needed", "is_release_commit"):
                py = py.replace(f"needs.detect.outputs.{key}", repr(outputs.get(key, "")))
            py = py.replace("&&", " and ").replace("||", " or ")
            return bool(eval(py, {"__builtins__": {}}, {}))

        def simulate(outputs, mir_outcome="success", pkg_outcome="success", cancelled=False):
            mir_runs = eval_expr(exprs["mir"], cancelled=cancelled, outputs=outputs)
            mir_res = mir_outcome if mir_runs else "skipped"
            pkg_runs = eval_expr(exprs["verify-rattle-package"], cancelled=cancelled,
                                 outputs=outputs, mir_result=mir_res)
            pkg_res = pkg_outcome if pkg_runs else "skipped"
            rel_runs = eval_expr(exprs["release"], cancelled=cancelled,
                                 outputs=outputs, mir_result=mir_res, pkg_result=pkg_res)
            return mir_runs, pkg_runs, rel_runs

        # Push without Rattle changes (non-release): skips mir & verify-rattle-package, runs Plz.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "false", "is_release_commit": "false"}),
            (False, False, True),
        )
        # Push with Rattle changes (non-release): runs mir, skips verify-rattle-package, runs Plz only if mir succeeds.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "false"}, mir_outcome="success"),
            (True, False, True),
        )
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "false"}, mir_outcome="failure"),
            (True, False, False),
        )
        # Release commit without Rattle changes: skips mir, MUST run verify-rattle-package, Plz only if pkg succeeds.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "false", "is_release_commit": "true"}, pkg_outcome="success"),
            (False, True, True),
        )
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "false", "is_release_commit": "true"}, pkg_outcome="failure"),
            (False, True, False),
        )
        # Release commit with Rattle changes / empty mir_base: runs mir -> verify-rattle-package -> Plz; any failure blocks Plz.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "true"}),
            (True, True, True),
        )
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "true"}, mir_outcome="failure"),
            (True, False, False),
        )
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "true"}, pkg_outcome="failure"),
            (True, True, False),
        )
        # Fail closed on empty outputs: runs both mir and verify-rattle-package, and never skips either.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "", "is_release_commit": ""}),
            (True, True, True),
        )
        self.assertFalse(eval_expr(
            exprs["release"],
            outputs={"has_rattle": "true", "mir_needed": "", "is_release_commit": ""},
            mir_result="skipped",
            pkg_result="skipped",
        ))
        # Cancelled workflow blocks every downstream job.
        self.assertEqual(
            simulate({"has_rattle": "true", "mir_needed": "true", "is_release_commit": "true"}, cancelled=True),
            (False, False, False),
        )
        # Repo without Rattle crates skips mir & verify-rattle-package and runs Plz.
        self.assertEqual(
            simulate({"has_rattle": "false", "mir_needed": "false", "is_release_commit": "false"}),
            (False, False, True),
        )

    def test_release_main_guards_and_skip_materialization(self):
        # Test rattle.release_main() directly (cross-platform, zero reads of just/nightly.just,
        # never invoking real release-plz or touching remotes).
        head_sha = "1" * 40
        newer_sha = "2" * 40
        metadata = json.dumps({
            "packages": [
                {"name": "kodecs-a", "version": "0.2.0", "publish": None},
                {"name": "kodecs-disabled", "version": "0.1.0", "publish": None},
                {"name": "kodecs-untagged", "version": "0.1.0", "publish": None},
                {"name": "kodecs-harness", "version": "0.0.0", "publish": []},
            ]
        })
        with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
            Path(".release-plz.toml").write_text(
                '[workspace]\nrelease_always = false\n[[package]]\nname = "kodecs-disabled"\nrelease = false\n',
                encoding="utf-8",
            )

            def run_case(is_release=None, main_sha=head_sha, tags="kodecs-a-v0.2.0\n"):
                actions = []

                def fake_run_action(action, args, cleanup):
                    actions.append((action, list(args)))
                    return 0

                def fake_check_output(cmd, **kw):
                    if cmd[:2] == ["git", "ls-remote"]:
                        actions.append(("git-ls-remote",))
                        return f"{main_sha}\trefs/heads/main\n"
                    if cmd[:2] == ["cargo", "metadata"]:
                        return metadata
                    if cmd[:2] == ["git", "tag"]:
                        return tags
                    raise AssertionError(f"unexpected check_output: {cmd}")

                def fake_sub_run(cmd, **kw):
                    actions.append(("sub-run", list(cmd)))
                    return subprocess.CompletedProcess(cmd, 0)

                def fake_call(cmd, **kw):
                    actions.append(("call", list(cmd)))
                    return 0

                env = {"GITHUB_TOKEN": "stub-token", "GITHUB_SHA": head_sha}
                if is_release is not None:
                    env["IS_RELEASE_COMMIT"] = is_release
                out = io.StringIO()
                with patch.object(rattle, "run", side_effect=fake_run_action), \
                        patch("subprocess.check_output", side_effect=fake_check_output), \
                        patch("subprocess.run", side_effect=fake_sub_run), \
                        patch("subprocess.call", side_effect=fake_call), \
                        redirect_stdout(out):
                    rc = rattle.release_main(env)
                self.assertEqual(rc, 0)
                return actions, out.getvalue()

            # Release commit (or unset/empty IS_RELEASE_COMMIT -> fail closed): materializes & releases, no separate fetch.
            for val in ("true", None, ""):
                actions, out = run_case(is_release=val)
                self.assertIn(("release", ["release-plz", "release", "--git-token", "stub-token"]), actions)
                self.assertNotIn(("fetch", []), actions)
                self.assertIn(("call", ["release-plz", "release-pr", "--git-token", "stub-token"]), actions)
                self.assertIn("leaving first publish to its maintainer", out)

            # Non-release commit at tip: skips materialization/release, fetches MIR cache, runs release-plz release-pr.
            actions, _ = run_case(is_release="false")
            self.assertNotIn(("release", ["release-plz", "release", "--git-token", "stub-token"]), actions)
            self.assertIn(("fetch", []), actions)
            self.assertIn(("call", ["release-plz", "release-pr", "--git-token", "stub-token"]), actions)

            # Stale non-release commit: exits 0 right after ls-remote.
            actions, out = run_case(is_release="false", main_sha=newer_sha)
            self.assertEqual(actions, [("git-ls-remote",)])
            self.assertIn("newer push to main", out)

            # Non-release commit while an earlier release is still untagged: skips fetch & release-pr.
            actions, out = run_case(is_release="false", tags="kodecs-a-v0.1.0\n")
            self.assertNotIn(("fetch", []), actions)
            self.assertNotIn(("call", ["release-plz", "release-pr", "--git-token", "stub-token"]), actions)
            self.assertIn("Skipping the release PR", out)


class ParallelProve(unittest.TestCase):
    def test_parallel_dag_order_and_concurrency(self):
        # Independent crates run concurrently while dependents wait for rbsp.
        started = []
        finished = []
        lock = threading.Lock()
        both_running = threading.Barrier(2, timeout=5)
        independent = {Path("kodecs-c"), Path("rattle/rbsp")}

        def fake_prove(crate, prove_args, env):
            self.assertEqual(prove_args, ["--check"])
            with lock:
                started.append(crate)
            if crate in independent:
                # Proves kodecs-c and rattle/rbsp execute concurrently.
                both_running.wait()
            if crate in {Path("kodecs-a"), Path("kodecs-b")}:
                with lock:
                    self.assertIn(Path("rattle/rbsp"), finished)
            with lock:
                finished.append(crate)
            return subprocess.CompletedProcess(["snek"], 0, stdout=f"ok:{rattle.name(crate)}\n", stderr="")

        out = io.StringIO()
        with patch.dict(os.environ, {"QUEST_WORKERS": "4"}, clear=False), redirect_stdout(out):
            rattle.prove_crates(list(CRATES), CRATES, ["--check"], fake_prove)
        # rattle/rbsp unblocks kodecs-a and kodecs-b so it is scheduled at T=0 ahead of alphabetical order.
        self.assertEqual(set(started[:2]), independent)
        # Output is always printed in deterministic input crate order after progress lines.
        ok_lines = [line for line in out.getvalue().splitlines() if line.startswith("ok:")]
        self.assertEqual(
            ok_lines,
            ["ok:kodecs_a", "ok:kodecs_b", "ok:kodecs_c", "ok:rbsp"],
        )

    def test_deterministic_error_reporting_and_no_partial_update_records(self):
        def fake_prove(crate, prove_args, env):
            cname = rattle.name(crate)
            if cname == "rbsp":
                return subprocess.CompletedProcess(["snek"], 1, stdout="", stderr="err:rbsp\n")
            if cname == "kodecs_c":
                return subprocess.CompletedProcess(["snek"], 2, stdout="", stderr="err:kodecs_c\n")
            raise AssertionError(f"dependent {cname} must not run after rbsp failed")

        err = io.StringIO()
        with patch.dict(os.environ, {"QUEST_WORKERS": "4"}, clear=False), \
                patch.object(rattle, "discover", return_value=([], CRATES)), \
                patch.object(rattle, "workspace", return_value=Path("/tmp/staged")), \
                patch.object(rattle, "can_prove", return_value=True), \
                patch.object(rattle, "update_records") as update, \
                patch("subprocess.run", side_effect=lambda cmd, **kw: (
                    subprocess.CompletedProcess(cmd, 0)
                    if cmd[:2] == ["snek", "toolchain"]
                    else fake_prove(next(c for c in CRATES if rattle.name(c) == cmd[-1]), cmd[2:-1], kw.get("env"))
                )), \
                redirect_stdout(io.StringIO()), \
                redirect_stderr(err):
            with self.assertRaises(SystemExit) as raised:
                rattle.run("prove", [], None)
        self.assertEqual(
            str(raised.exception),
            "snek prove failed for: kodecs_c (exit 2), rbsp (exit 1); skipped dependents: kodecs_a, kodecs_b",
        )
        self.assertEqual(err.getvalue().splitlines(), ["err:kodecs_c", "err:rbsp"])
        update.assert_not_called()

    def test_prove_updates_records_and_caps_workers_and_snek_jobs(self):
        seen_envs = []

        def fake_run(cmd, **kw):
            if cmd[:2] == ["snek", "prove"]:
                seen_envs.append(kw.get("env"))
            return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

        # With QUEST_WORKERS=8 across 4 crates -> 4 workers, SNEK_JOBS=2.
        clean = {k: v for k, v in os.environ.items() if k not in ("SNEK_JOBS", "QUEST_WORKERS")}
        with patch.dict(os.environ, {**clean, "QUEST_WORKERS": "8"}, clear=True), \
                patch.object(rattle, "discover", return_value=([], CRATES)), \
                patch.object(rattle, "workspace", return_value=Path("/tmp/staged")), \
                patch.object(rattle, "can_prove", return_value=True), \
                patch.object(rattle, "update_records") as update, \
                patch("subprocess.run", side_effect=fake_run), \
                redirect_stdout(io.StringIO()):
            rattle.run("prove", [], None)
        update.assert_called_once()
        self.assertEqual(len(seen_envs), 4)
        self.assertTrue(all(env and env.get("SNEK_JOBS") == "2" for env in seen_envs))

        # Without QUEST_WORKERS on a 4-vCPU runner -> workers capped at 4, SNEK_JOBS=1 (no oversubscription).
        seen_envs.clear()
        many = {Path(f"kodecs-p{i}"): {"rs": {}} for i in range(8)}
        max_active = 0
        active = 0
        lock = threading.Lock()

        def count_prove(crate, prove_args, env):
            nonlocal active, max_active
            with lock:
                active += 1
                max_active = max(max_active, active)
                seen_envs.append(env)
            try:
                return subprocess.CompletedProcess(["snek"], 0, stdout="", stderr="")
            finally:
                with lock:
                    active -= 1

        with patch.dict(os.environ, clean, clear=True), \
                patch("os.cpu_count", return_value=4), \
                redirect_stdout(io.StringIO()):
            rattle.prove_crates(list(many), many, ["--check"], count_prove)
        self.assertLessEqual(max_active, 4)
        self.assertEqual(len(seen_envs), 8)
        self.assertTrue(all(env and env.get("SNEK_JOBS") == "1" for env in seen_envs))


if __name__ == "__main__":
    unittest.main()
