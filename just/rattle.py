"""Run the pinned snek on standalone Rattle crates and ports inside Cargo crates."""

import errno
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack

try:
    from fcntl import FICLONE, ioctl
except ImportError:  # Linux with Python 3.12+ exposes FICLONE.
    FICLONE = None


def reflink_copy(source, destination):
    """Copy a regular file with copy-on-write storage when the filesystem supports it."""
    # Never hardlink. snek prove --write must leave the original MIR untouched
    # until every proof succeeds and update_records copies the records back.
    with destination.open("xb") as dst:
        if FICLONE is not None:
            with source.open("rb") as src:
                try:
                    ioctl(dst.fileno(), FICLONE, src.fileno())
                except OSError as error:
                    if error.errno not in (errno.EXDEV, errno.EOPNOTSUPP, errno.ENOTTY, errno.EINVAL):
                        raise
                else:
                    shutil.copystat(source, destination)
                    return
    destination.unlink(missing_ok=True)
    shutil.copy2(source, destination)


def discover():
    # Match the files snek hashes, including new files before git add.
    paths = subprocess.check_output(
        ["git", "ls-files", "-coz", "--exclude-standard", "--", "rattle/", "kodecs-*"]
    )
    files = [Path(os.fsdecode(p)) for p in paths.split(b"\0") if p]
    manifests = {p.parent for p in files if p.name == "snek.toml" and p.is_file()}
    for path in files:
        if path.suffix == ".rt" and path.is_file() and manifests.isdisjoint(path.parents):
            sys.exit(f"{path} needs a crate snek.toml")
    return files, {
        crate: tomllib.loads((crate / "snek.toml").read_text(encoding="utf-8"))
        for crate in sorted(manifests)
    }


def quest_config():
    return tomllib.loads(Path("quest.toml").read_text(encoding="utf-8"))


def diff_paths():
    """Include local edits when running the same recipes by hand."""
    base = os.environ.get("QUEST_BASE")
    if not base:
        return None
    changed = []
    for command in (["git", "diff", "--name-only", "--no-renames", "-z", base],
                    ["git", "ls-files", "-oz", "--exclude-standard"]):
        paths = subprocess.check_output(command).split(b"\0")
        changed += [Path(os.fsdecode(path)) for path in paths if path]
    return changed


def changed_paths():
    """List the paths this change touches, or None when the gate runs in full."""
    changed = diff_paths()
    if changed is None:
        return None
    # Quest runs every Cargo task when one of these changes.
    repo = quest_config()["repo"]
    full = {Path(path) for path in ["flake.nix", "flake.lock", *repo["invalidate_all"], *repo["shell"]]}
    if any(path in full or not full.isdisjoint(path.parents) for path in changed):
        return None
    return changed


def proofs_changed():
    changed = changed_paths()
    return changed is None or any(
        path.suffix in {".rt", ".antt"} or path.name == "snek.toml" or "mir" in path.parts
        for path in changed
    )


def package_dir(crate):
    # A nested module ships inside its enclosing Cargo package.
    return crate if crate.parts[0] == "rattle" else Path(crate.parts[0])


def release_changes():
    """Return full-proof, full-package, and changed-path decisions independently."""
    changed = diff_paths()
    # Without a baseline we cannot rule out a toolchain change, even with public MIR.
    if changed is None or any(
        path.as_posix() in {"snek.toml", "flake.nix", "flake.lock", "rust-toolchain.toml",
                            ".github/workflows/release.yml"}
        or path.parts[0] == "nix" or (path.parent == Path("just") and path.match("rattle.*"))
        for path in changed
    ):
        return True, True, changed
    full_package = any(path.as_posix() in {"Cargo.toml", "Cargo.lock"}
                       or (path.name == "snek.toml" and not path.exists()) for path in changed)
    return False, full_package, changed


def missing_mir(crates, root):
    """snek probes both MIR and line records with HEAD, without caching a GET miss."""
    def missing(program):
        result = subprocess.run(["snek", "upload", "--check", program], cwd=root,
                                capture_output=True, text=True)
        if not result.returncode:
            return False
        if f"of {program} (HTTP 404)" not in result.stderr:
            sys.exit(result.stderr or f"snek upload --check {program} exited with {result.returncode}")
        return True

    programs = [name(crate) for crate, manifest in crates.items() if "rs" in manifest]
    with ThreadPoolExecutor() as pool:
        return [program for program, absent in zip(programs, pool.map(missing, programs)) if absent]


def release_scope(crates, root):
    prove_all, full_package, changed = release_changes()
    if prove_all:
        proofs = "all"
    else:
        selected = set(missing_mir(crates, root))
        if changed is not None:
            selected |= changed_proof_crates(crates, changed)
        proofs = " ".join(name(crate) for crate in crates if name(crate) in selected)
    if full_package:
        packages = "full"
    else:
        packages = "changed" if changed_crates(crates, changed) else "unchanged"
    return proofs, packages


def changed_crates(crates, changed=None, units=()):
    """Test explicit cache misses exactly, or follow changes through both dependency graphs."""
    packages = workspace_packages()
    publishable = {path: package for path, package in packages.items() if package["publish"] != []}
    users = dependents(dependencies(publishable))
    programs = {name(crate): package_dir(crate).resolve() for crate, manifest in crates.items()
                if "rs" in manifest}
    roots = set(programs.values()) & publishable.keys()
    selected = reach(roots, users)
    if units:
        unknown = set(units) - {p["name"] for p in packages.values()}
        if unknown:
            sys.exit(f"unknown Cargo packages: {sorted(unknown)}")
        selected = {path for path in selected if publishable[path]["name"] in units}
    elif changed is not None:
        owners = {parent for path in changed for parent in path.parents}
        touched = {name(crate) for crate in crates if crate in owners}
        affected = reach(touched, dependents(rattle_dependencies(crates)))
        roots = {programs[program] for program in affected if program in programs}
        roots |= {path.resolve() for path in owners} & packages.keys()
        selected &= reach(roots, users)
    return sorted(path.relative_to(Path.cwd()) for path in selected if packages[path]["publish"] != [])


def changed_proof_crates(crates, changed):
    """Return Rattle programs and Rattle dependents whose proof inputs changed."""
    touched = {
        name(crate) for crate in crates if any(
            crate in path.parents and (
                path.suffix in {".rt", ".antt"} or path.name == "snek.toml" or "mir" in path.parts
            )
            for path in changed
        )
    }
    return {name(crate) for crate in crates
            if name(crate) in reach(touched, dependents(rattle_dependencies(crates)))}


def rattle_workers(count):
    """Bound concurrent workers by QUEST_WORKERS (default 8) and the task count."""
    if count <= 0:
        return 1
    return min(count, max(1, int(os.environ.get("QUEST_WORKERS") or "8")))


def cargo_env():
    # Disable mbx for metadata/packaging calls that do not compile Rust.
    return dict(os.environ, MBX_DISABLE="1", RUSTC_WRAPPER="")


def mbx_cache_dir():
    """Resolve the host mbx cache directory before isolating XDG_CACHE_HOME."""
    if os.environ.get("MBX_DISABLE", "").lower() in ("1", "true", "yes"):
        return None
    if cache_dir := os.environ.get("MBX_CACHE_DIR"):
        return cache_dir
    if not shutil.which("mbx"):
        return None
    result = subprocess.run(["mbx", "cache", "dir"], capture_output=True, text=True)
    if result.returncode != 0 or not result.stdout.strip():
        return None
    # `mbx cache dir` prints `<cache_dir>/actions`.
    return str(Path(result.stdout.strip()).parent)


def package_cargo_env(temp, cache_dir):
    """Build the isolated Cargo environment for offline package verification."""
    env = dict(os.environ, XDG_CACHE_HOME=str(temp / "cache"))
    if cache_dir is not None:
        # Decouple mbx from XDG_CACHE_HOME so temp/cache stays empty for MIR isolation
        # and background GC never races tempdir removal. Always execute packaged build
        # scripts live against the unpacked archive, and block remote cache network access.
        env["MBX_CACHE_DIR"] = cache_dir
        env["MBX_BUILD_SCRIPT_EXECUTION"] = "false"
        env["MBX_REMOTE_URL"] = ""
        env["MBX_TARGET_SEED"] = "false"
    else:
        # Without an external mbx cache (or when MBX_DISABLE is set), disable the shim
        # so it cannot create a cache inside temp/cache.
        env["MBX_DISABLE"] = "1"
        env["RUSTC_WRAPPER"] = ""
    return env


def workspace_packages():
    """Map each workspace package's directory to its metadata."""
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version=1", "--no-deps", "--locked"], env=cargo_env()
    ))
    return {Path(p["manifest_path"]).parent.resolve(): p for p in metadata["packages"]}


def dependencies(packages):
    """Map each workspace package's directory to those of the packages it builds with."""
    return {
        path: {Path(dep["path"]).resolve() for dep in package["dependencies"] if dep.get("path")}
        & packages.keys()
        for path, package in packages.items()
    }


def dependents(uses):
    return {path: {user for user, used in uses.items() if path in used} for path in uses}


def reach(start, edges):
    reached, pending = set(), list(start)
    while pending:
        path = pending.pop()
        if path not in reached:
            reached.add(path)
            pending += edges.get(path, ())
    return reached


def rattle_dependencies(crates):
    return {
        name(crate): manifest.get("deps", []) + manifest.get("program-deps", [])
        for crate, manifest in crates.items()
    }


def built_crates(crates):
    """Pick the crates this change's Cargo tasks build, or that use a library it touches."""
    changed = changed_paths()
    if changed is None:
        return list(crates)
    packages = workspace_packages()
    # quest.toml gives some packages files outside their own directory.
    units = {
        unit
        for task in quest_config()["tests"].values()
        for unit, inputs in task.get("unit_inputs", {}).items()
        if not {Path(path) for path in inputs}.isdisjoint(changed)
    }
    touched = {path for path, package in packages.items() if package["name"] in units}
    libraries = set()
    for path in changed:
        owners = {parent.resolve() for parent in path.parents} & packages.keys()
        touched |= owners
        if not owners:
            # Cargo doesn't know a Rattle-only library, so follow snek.toml instead.
            libraries |= {name(crate) for crate in crates if crate in path.parents}
    uses = dependencies(packages)
    built = reach(reach(touched, dependents(uses)), uses)
    # The harness builds this standalone Rattle program directly from build.rs.
    if Path("kodecs-rbsp-harness").resolve() in built:
        built.add(Path("rattle/rbsp").resolve())
    affected = reach(libraries, dependents(rattle_dependencies(crates)))
    return [crate for crate in crates
            if package_dir(crate).resolve() in built or name(crate) in affected]


def location(path):
    # snek permits a single crates-dir and Rust identifiers as crate names.
    top, *rest = path.parts
    if top == "rattle":
        return path
    return Path("rattle", top.replace("-", "_"), *rest)


def name(crate):
    return location(crate).relative_to("rattle").as_posix()


def workspace(files, crates, cleanup, program=None):
    # Preserve the native rattle/ paths (and therefore their source hashes).
    # Only mixed layouts need a temporary Git tree for snek's git ls-files.
    ports = {p.parts[0] for p in crates if p.parts[0] != "rattle"}
    if not ports and program is None:
        return Path(".")
    root = Path(cleanup.enter_context(tempfile.TemporaryDirectory()))
    subprocess.run(["git", "init", "--quiet", root], check=True)
    for path in ("snek.toml", ".gitattributes"):
        reflink_copy(Path(path), root / path)
    for port in ports:
        # Fuzzing output that Git ignored stays behind when a crate moves out of rattle/.
        if (old := location(Path(port))).exists():
            sys.exit(f"{old} conflicts with {port}. If it is left over from before the crate moved, delete it.")
    if program is not None:
        deps = rattle_dependencies(crates)
        if program not in deps:
            sys.exit(f"unknown Rattle program: {program}")
        # Leave external dependencies and missing dependency errors to snek.
        required = reach([program], deps)
        selected = {crate for crate in crates if name(crate) in required}
    for path in files:
        if program is not None:
            # A nested crate owns its files even when its parent is also a crate.
            owner = next((p for p in path.parents if p in crates), None)
            if owner not in selected:
                continue
        elif path.parts[0] != "rattle" and path.parts[0] not in ports:
            continue
        if path.parts[0] != "rattle":
            # Keep Rust-only fixtures and manifests out of the MIR source
            # digest. Include each port's Cargo manifest for materialization.
            if not (
                path.suffix in {".rt", ".antt"}
                or path.name == "snek.toml"
                or (path.name == "Cargo.toml" and path.parent in crates)
                or "mir" in path.parts[1:-1]
            ):
                continue
        if path.is_symlink():
            sys.exit(f"cannot stage a link in a Rattle crate: {path}")
        if path.is_file():
            dest = root / location(path)
            dest.parent.mkdir(parents=True, exist_ok=True)
            reflink_copy(path, dest)
    return root


def update_records(root, crates, files):
    # --write can retire an interpreter answer. Only remove files we staged.
    for crate in crates:
        records = root / location(crate) / "mir"
        if records.exists():
            dest = crate / "mir"
            for old in files:
                if old.parent == dest and old.is_file() and not (records / old.name).exists():
                    old.unlink()
            shutil.copytree(records, dest, dirs_exist_ok=True)


def digests(path):
    if not path.is_file():
        sys.exit(f"missing {path}")
    entries = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        digest, _, key = line.partition("  ")
        if not re.fullmatch("[0-9a-f]{64}", digest) or not key or key in entries:
            sys.exit(f"{path}: invalid or duplicate digest entry: {line}")
        entries[key] = digest
    return entries


def sha256(path):
    if not path.is_file():
        sys.exit(f"missing {path}")
    return hashlib.sha256(path.read_bytes()).hexdigest()


def check_files(root, files, expected):
    # Only open paths discovered on disk, never a path supplied by a digest list.
    actual = {path.relative_to(root).as_posix(): sha256(path) for path in files}
    if actual != expected:
        stale = sorted(key for key in actual.keys() | expected.keys() if actual.get(key) != expected.get(key))
        sys.exit(f"{root}: missing, extra or stale files: {', '.join(stale)}")


def verify_materialized(root, crate):
    """Check both the release tree and its unpacked archive against the same records."""
    generated = root / "src/generated"
    rpkg = digests(root / "mir/rpkg.sha256")
    sources = root / "mir/sources.sha256"
    if sha256(sources) != rpkg.get("sources.sha256"):
        sys.exit(f"{sources}: wrong digest in mir/rpkg.sha256")
    lib = (generated / "lib.rs").read_text(encoding="utf-8")
    if re.findall(r"^// snek-rpkg-sha256: (.*)$", lib, re.MULTILINE) != [rpkg.get("rpkg.json")]:
        sys.exit(f"{generated}/lib.rs: wrong MIR digest")
    if (generated / "snek.toml").read_bytes() != (root / "snek.toml").read_bytes():
        sys.exit(f"{generated}/snek.toml: stale exports")
    check_files(generated, [*generated.rglob("*.rs"), generated / "snek.toml"],
                digests(generated / "manifest.sha256"))

    # The workspace record also attests dependencies (e.g. rbsp), toolchain and
    # metadata. Only this staged crate's Rattle sources belong in its archive.
    prefix = location(crate).as_posix() + "/"
    expected = {key.removeprefix(prefix): digest for key, digest in digests(sources).items()
                if key.startswith(prefix) and key.endswith((".rt", ".antt"))}
    files = (path for folder in ("src", "specs", "lemmas", "proofs")
             for path in (root / folder).rglob("*") if path.suffix in {".rt", ".antt"})
    check_files(root, files, expected)


def materialize(root, crates, snek, cleanup):
    items = []
    for crate, manifest in crates.items():
        if "rs" not in manifest:
            continue
        staged = root / location(crate)
        package = crate
        if not (crate / "Cargo.toml").is_file():
            if crate.parts[0] == "rattle":
                continue  # Rattle-only dependency, no crates.io archive.
            # A nested module ships inside its enclosing Cargo package. snek
            # requires that manifest alongside the staged translation unit.
            package = Path(crate.parts[0])
            shutil.copyfile(package / "Cargo.toml", staged / "Cargo.toml")
        package_manifest = tomllib.loads(
            (package / "Cargo.toml").read_text(encoding="utf-8")
        )
        if package_manifest.get("package", {}).get("publish", True) in (False, []):
            continue  # Cargo will not create an archive for this workspace crate.
        generated = crate / "src/generated"
        generated.mkdir()  # Never overwrite or clean up somebody else's files.
        cleanup.callback(shutil.rmtree, generated)
        items.append((crate, package, staged, generated))

    def run_materialize(item):
        crate = item[0]
        try:
            result = snek("rs", "materialize", name(crate), capture_output=True, text=True)
            return result.stdout or "", result.stderr or "", 0
        except subprocess.CalledProcessError as error:
            return error.stdout or "", error.stderr or "", error.returncode

    if items:
        with ThreadPoolExecutor(max_workers=rattle_workers(len(items))) as pool:
            results = list(pool.map(run_materialize, items))
        # Report output and failures in deterministic crate order.
        for (crate, _, _, _), (stdout, stderr, code) in zip(items, results):
            if stdout:
                sys.stdout.write(stdout)
            if stderr:
                sys.stderr.write(stderr)
            if code != 0:
                sys.exit(f"snek rs materialize {name(crate)} exited with {code}")

    packages = {}
    for crate, package, staged, generated in items:
        if root != Path("."):
            shutil.copytree(staged / "src/generated", generated, dirs_exist_ok=True)
        if not (generated / "manifest.sha256").is_file():
            sys.exit(f"missing {generated}/manifest.sha256")
        packages.setdefault(package, {})[crate] = [
            crate / "snek.toml", crate / "mir/rpkg.sha256", crate / "mir/sources.sha256",
            *(file for file in generated.rglob("*") if file.is_file()),
        ]
    return packages


def verify(packages, tested):
    # Package the local dependency closure of the tested packages together. Cargo can
    # then resolve versions that release-plz has not yet published to crates.io.
    members = {path: p for path, p in workspace_packages().items() if p["publish"] != []}
    materialized = {p.resolve(): crates for p, crates in packages.items()}
    tested = [p.resolve() for p in tested]
    for path in tested:
        if path not in members:
            sys.exit(f"no publishable Cargo package at {path}")
    uses = dependencies(members)
    selected = {path: members[path] for path in sorted(reach(tested, uses))}
    # Resolve the host mbx cache before isolating XDG_CACHE_HOME.
    cache_dir = mbx_cache_dir()

    with tempfile.TemporaryDirectory() as tmp:
        temp = Path(tmp)
        pack_env = cargo_env()
        pack_env["XDG_CACHE_HOME"] = str(temp / "cache")
        specs = ["--package=" + p["name"] for p in selected.values()]
        subprocess.run(["cargo", "package", "--allow-dirty", "--no-verify",
                        "--target-dir", temp, *specs], env=pack_env, check=True)
        unpacked = temp / "unpacked"
        roots = {}
        for path, member in selected.items():
            pkg_name = f"{member['name']}-{member['version']}"
            with tarfile.open(temp / "package" / f"{pkg_name}.crate") as archive:
                archive.extractall(unpacked, filter="data")
            roots[path] = unpacked / pkg_name
            for crate, files in materialized.get(path, {}).items():
                packaged = roots[path] / crate.resolve().relative_to(path)
                for file in files:
                    archived = packaged / file.relative_to(crate)
                    if not archived.is_file() or archived.read_bytes() != file.read_bytes():
                        sys.exit(f"{pkg_name}.crate did not include {file} intact")
                verify_materialized(packaged, crate)

        # Resolve siblings from the unpacked archives only. No overrides in
        # the checkout or the package, and no snek or MIR cache during tests.
        # Match `just test`'s debuginfo profile so third-party deps hit mbx and
        # `-O3` packaged crates avoid emitting full DWARF.
        config = temp / "siblings.toml"
        profile = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
        optimized = {
            name: settings["opt-level"]
            for name, settings in profile.get("profile", {}).get("dev", {}).get("package", {}).items()
            if "opt-level" in settings
        }
        config.write_text(
            "[patch.crates-io]\n"
            + "".join(
                f'{member["name"]}.path = {json.dumps(str(roots[path]))}\n'
                for path, member in selected.items()
            )
            + '\n[profile.dev]\ndebug = "line-tables-only"\n'
            + "\n[profile.dev.build-override]\ndebug = 0\n"
            + "\n[profile.dev.package]\n"
            + "".join(f"{name}.opt-level = {json.dumps(level)}\n" for name, level in sorted(optimized.items()))
        )
        blocked = temp / "bin"
        blocked.mkdir()
        shim = blocked / "snek"
        shim.write_text("#!/bin/sh\necho 'snek is unavailable while testing a package' >&2\nexit 127\n")
        shim.chmod(0o755)
        search = os.pathsep.join([str(blocked), *os.get_exec_path()])

        base_env = package_cargo_env(temp, cache_dir)
        base_env["PATH"] = search
        workers = rattle_workers(len(tested))
        total_cpus = int(os.environ.get("QUEST_WORKERS") or os.cpu_count() or 1)

        def sibling_signature(path):
            # Group crates that build the exact same packaged sibling dependency set
            # (with identical features) so they share one target dir and compile
            # shared packaged siblings once, while unrelated crates run lock-free.
            deps = []
            for dep in members[path]["dependencies"]:
                dep_path = dep.get("path")
                if not dep_path:
                    continue
                resolved = Path(dep_path).resolve()
                if resolved in selected:
                    deps.append((
                        members[resolved]["name"],
                        bool(dep.get("uses_default_features", True)),
                        tuple(sorted(dep.get("features", ()))),
                    ))
            return tuple(sorted(set(deps)))

        signatures = {path: sibling_signature(path) for path in tested}
        sig_counts = {}
        for sig in signatures.values():
            if sig:
                sig_counts[sig] = sig_counts.get(sig, 0) + 1

        def target_dir_for(path):
            if cache_dir is None:
                # Without mbx, share one target dir so plain Cargo compiles
                # shared dependencies once while overlapping test execution.
                return temp / "target"
            sig = signatures[path]
            if sig and sig_counts.get(sig, 0) > 1:
                digest = hashlib.sha256(repr(sig).encode("utf-8")).hexdigest()[:12]
                return temp / "target" / f"shared-{digest}"
            return temp / "target" / members[path]["name"]

        target_dirs = {path: target_dir_for(path) for path in tested}
        # Only divide CARGO_BUILD_JOBS across distinct target dirs that can compile
        # concurrently; a single shared target dir serializes builds via Cargo's lock.
        build_share = min(workers, len(set(target_dirs.values())), 4)
        if build_share > 1:
            base_env.setdefault("CARGO_BUILD_JOBS", str(max(2, total_cpus // build_share)))
        elif os.environ.get("QUEST_WORKERS"):
            base_env.setdefault("CARGO_BUILD_JOBS", str(max(1, total_cpus)))
        if os.environ.get("QUEST_WORKERS"):
            test_share = min(workers, 4)
            base_env.setdefault("RUST_TEST_THREADS", str(max(1, total_cpus // test_share)))

        def verify_crate(path):
            pkg_name = members[path]["name"]
            print(f"verifying {pkg_name}", flush=True)
            started = time.monotonic()
            test = ["test", "--offline"]
            # Cargo strips unpublished path-only dev dependencies (e.g. VA-API's
            # conformance harness). Check the consumer library and its doctests
            # from the archive. Always run every test for materialized packages.
            if path not in materialized and any(
                dep["kind"] == "dev" and dep.get("path") and Path(dep["path"]).resolve() not in members
                for dep in members[path]["dependencies"]
            ):
                test.append("--doc")
            env = dict(base_env, CARGO_TARGET_DIR=str(target_dirs[path]))
            output = []
            for args in [["fetch"], test]:
                result = subprocess.run(
                    ["cargo", "--config", config, *args],
                    cwd=roots[path],
                    env=env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                )
                if result.stdout:
                    output.append(result.stdout)
                if result.returncode != 0:
                    elapsed = time.monotonic() - started
                    print(f"failed {pkg_name} ({elapsed:.1f}s)", flush=True)
                    return result.returncode, "".join(output)
            elapsed = time.monotonic() - started
            print(f"verified {pkg_name} ({elapsed:.1f}s)", flush=True)
            return 0, "".join(output)

        # Schedule largest dependency-closure archives first (LPT) so heavy `-O3`
        # crates and their consumers start at T=0, while reporting in deterministic order.
        crate_sizes = {}
        for path, member in selected.items():
            crate_file = temp / "package" / f"{member['name']}-{member['version']}.crate"
            crate_sizes[path] = crate_file.stat().st_size if crate_file.is_file() else 0

        def closure_size(path):
            return sum(crate_sizes.get(dep, 0) for dep in reach([path], uses))

        order = sorted(tested, key=lambda path: (-closure_size(path), members[path]["name"]))
        with ThreadPoolExecutor(max_workers=workers) as pool:
            results = dict(zip(order, pool.map(verify_crate, order)))

        # Print failures in deterministic crate order.
        failed = []
        for path in tested:
            pkg_name = members[path]["name"]
            code, out = results[path]
            if code != 0:
                failed.append(pkg_name)
                print(f"=== {pkg_name} failed (exit {code}) ===", file=sys.stderr)
                if out:
                    sys.stderr.write(out)
        if (temp / "cache/mbx").exists():
            sys.exit("mbx created a cache inside temp/cache during package verification")
        if failed:
            sys.exit(f"package verification failed for: {', '.join(failed)}")


def copy_worktree(destination):
    """Populate a detached worktree once, including local edits and new files."""
    subprocess.run(["git", "worktree", "add", "--quiet", "--detach", "--no-checkout",
                    destination, "HEAD"], check=True)
    # Cargo and snek consult the index. Don't write HEAD's files just to replace them.
    subprocess.run(["git", "read-tree", "HEAD"], cwd=destination, check=True)
    paths = subprocess.check_output(
        ["git", "ls-files", "-coz", "--exclude-standard"]
    ).split(b"\0")
    for raw in paths:
        if not raw:
            continue
        source = Path(os.fsdecode(raw))
        target = destination / source
        if source.is_symlink():
            target.parent.mkdir(parents=True, exist_ok=True)
            target.symlink_to(os.readlink(source))
        elif source.is_file():
            target.parent.mkdir(parents=True, exist_ok=True)
            reflink_copy(source, target)


def package_in_copy(crates):
    with tempfile.TemporaryDirectory() as tmp:
        destination = Path(tmp) / "workspace"
        try:
            copy_worktree(destination)
            subprocess.run(
                [sys.executable, Path(__file__).resolve(), "package-copy", *crates],
                cwd=destination,
                check=True,
            )
        finally:
            subprocess.run(
                ["git", "worktree", "remove", "--force", destination],
                cwd=Path.cwd(),
                check=False,
            )


def can_prove():
    status = subprocess.run(["snek", "toolchain", "--can-prove"]).returncode
    if status not in (0, 1):
        sys.exit(f"snek toolchain --can-prove exited with {status}")
    return status == 0


def release(args, packages):
    env = os.environ.copy()
    env.pop("SNEK_ALLOW_MATERIALIZED", None)
    if packages:
        for crates in packages.values():
            for crate in crates:
                verify_materialized(crate, crate)
        # Cargo counts even ignored files when the package includes them.
        args = [*args, "--allow-dirty"]
        env["SNEK_ALLOW_MATERIALIZED"] = "1"
    return subprocess.call(args, env=env)


def run(action, args, cleanup):
    files, crates = discover()
    manifests = crates
    if not crates:
        if action == "emit":
            sys.exit("no Rattle crates found")
        if action == "release":
            return release(args, {})
        return
    if action == "package":
        if args:
            tested = changed_crates(crates, units=args)
        else:
            _, full_package, changed = release_changes()
            tested = changed_crates(crates, None if full_package else changed)
        if tested:
            package_in_copy(tested)
        return

    root = workspace(files, crates, cleanup, args[0] if action == "emit" else None)

    def snek(*args, **kwargs):
        return subprocess.run(["snek", *args], cwd=root, check=True, **kwargs)

    if action == "emit":
        program, out, *options = args
        snek("fetch", program)
        snek("rs", "emit", program, "--out", Path(out).resolve(), *options)
        return

    if action == "check":
        # A crate can land before release.yml uploads its MIR, so look for every program's, not
        # only the changed ones', but prove only those that this change's Cargo tasks build. Only
        # an unpublished digest is a cache miss. Authentication, network, stale source records
        # and corrupt objects must all fail.
        programs = [crate for crate, manifest in crates.items() if "rs" in manifest]

        def fetch(crate):
            return subprocess.run(["snek", "fetch", name(crate)], cwd=root, capture_output=True, text=True)

        # Honor Quest's share of the host. Standalone runs use Python's bounded pool.
        unproven = []
        if programs:
            with ThreadPoolExecutor(max_workers=rattle_workers(len(programs))) as pool:
                # map preserves discovery order even when requests finish out of order.
                for crate, result in zip(programs, pool.map(fetch, programs)):
                    sys.stdout.write(result.stdout)
                    if not result.returncode:
                        continue
                    if not re.search(r"\b404\b", result.stderr):
                        sys.exit(f"{crate}: {result.stderr or f'snek fetch exited with {result.returncode}'}")
                    print(f"{crate}'s MIR has not been published yet.", file=sys.stderr)
                    unproven.append(crate)
        if unproven:
            built = built_crates(crates)
            unproven = [crate for crate in unproven if crate in built]
        # Nothing publishes a proof-only library, so only its own proof can check it.
        if proofs_changed() and can_prove():
            unproven += [crate for crate, manifest in crates.items() if "rs" not in manifest]
        if not unproven:
            return
        crates = unproven

    if action in ("mir-check", "mir-upload") and args and args != ["all"]:
        selected = {name(crate): crate for crate in crates}
        if unknown := set(args) - selected.keys():
            sys.exit(f"unknown Rattle crates: {sorted(unknown)}")
        crates = [selected[program] for program in args]

    if action in ("check", "prove", "mir-check"):
        if not can_prove():
            sys.exit(
                "Prove on x86-64 or ARM64 Linux, or ARM64 macOS (`just rattle-prove`), then copy the matching "
                "*.rpkg.zst and *.lines files from the prover's "
                "${XDG_CACHE_HOME:-$HOME/.cache}/snek/mir/ to the same local cache directory "
                "(leave seen* behind) and re-run `just rattle-check`."
            )
        snek("toolchain")
        prove_args = ["--write" if action == "prove" else "--check"]
        for crate in crates:
            snek("prove", *prove_args, name(crate))
        # A crate this change doesn't build can still be unpublished.
        programs = [name(crate) for crate in crates if "rs" in manifests[crate]]
        if programs:
            snek("fetch", *programs)
        if action == "prove" and root != Path("."):
            update_records(root, crates, files)
    elif action == "mir-scope":
        mir_crates, package_scope = release_scope(crates, root)
        print(f"Release proofs: {mir_crates or 'none'}, archives: {package_scope}")
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            print(f"mir_crates={mir_crates}", file=output)
            print(f"package_scope={package_scope}", file=output)
    elif action == "mir-upload":
        snek("upload", *(name(crate) for crate in crates if "rs" in manifests[crate]))
    elif action == "mir-verify":
        snek("upload", "--check")
        with tempfile.TemporaryDirectory() as cache:
            snek("fetch", env=dict(os.environ, XDG_CACHE_HOME=cache))
    elif action == "package-copy":
        # Materialize what the changed packages build with too, since each archive builds
        # against its unchanged siblings'.
        changed = {Path(package).resolve() for package in args}
        closure = reach(changed, dependencies(workspace_packages()))
        crates = {
            crate: manifest for crate, manifest in crates.items()
            if "rs" in manifest and package_dir(crate).resolve() in closure
        }
        if crates:
            snek("fetch", *map(name, crates))
        packages = materialize(root, crates, snek, cleanup)
        verify(packages, sorted(changed))
    elif action == "release":
        snek("fetch")
        if subprocess.check_output(["git", "status", "--porcelain"]):
            sys.exit("Rattle releases require a clean checkout before materialization")
        return release(args, materialize(root, crates, snek, cleanup))
    else:
        sys.exit(f"unknown Rattle action: {action}")


if __name__ == "__main__":
    action, *args = sys.argv[1:]
    # Cargo sets this to the package directory, which would override snek's cwd.
    os.environ.pop("CARGO_MANIFEST_DIR", None)
    with ExitStack() as cleanup:
        sys.exit(run(action, args, cleanup))
