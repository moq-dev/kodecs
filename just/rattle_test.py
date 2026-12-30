"""Focused tests for the Rattle materialization workaround."""

import importlib.util
import os
import subprocess
import tempfile
import unittest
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
