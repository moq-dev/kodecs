"""Check AGENTS.md's invariants over the source tree, as `just lint` does.

Each allowlist only shrinks: an entry that no longer needs its exception fails, so prune it in the
change that retires it.
"""

import pathlib
import re
import subprocess
import sys
import tomllib
from fnmatch import fnmatchcase

# Rattle crates that quests have yet to certify with specs/Allows.antt.
UNCERTIFIED = {
    # /quest/m2/rattle-advanced-features/srt-fallible-alloc.md
    "kodecs-srt",
}

# Rattle crates that never allocate, so their specs/Allows.antt may only say no_more.
ZERO_ALLOC = {"kodecs-aac", "kodecs-aec", "kodecs-alsa", "kodecs-flv"}

# Rattle crates that allocate only in the items they name, so their root entry stays no_more.
ROOT_NO_MORE = {"kodecs-opus", "kodecs-yuv", "rattle/rbsp"}

# FFI crates that have yet to get a Miri gate in quest.toml.
UNMIRI = {"kodecs-mediafoundation"}

# Handwritten `unsafe` left in pure crates. The scan reads every source, so it needs no
# `forbid(unsafe_code)` on each module, and sees code that `cfg` leaves out of a build.
UNSAFE = {
    # Global allocators, compiled only for tests and fuzzing, that count allocations or fail them.
    "kodecs-aac/tests/alloc.rs",
    "kodecs-h264/tests/out_of_memory.rs",
    "kodecs-h265/tests/alloc.rs",
    "kodecs-h265/tests/out_of_memory.rs",
    "kodecs-mp4/tests/fmp4_alloc.rs",
    "kodecs-mpegts/tests/counting/mod.rs",
    "kodecs-mpegts/tests/out_of_memory.rs",
    "kodecs-mpegts/tests/pat_alloc.rs",
    "kodecs-opus/tests/alloc.rs",
    "kodecs-rtmp/src/amf0/allocation.rs",
    # Guard pages around the fuzzed kernels' buffers.
    "kodecs-h264/fuzz/fuzz_targets/kernels.rs",
    "kodecs-h265/fuzz/fuzz_targets/h265_kernels.rs",
}

# Hardware driver crates, which wrap C, and harnesses, which link reference codecs.
FFI = re.compile(
    r"kodecs-(alsa|mediacodec|mediafoundation|nvenc|pipewire|v4l|vaapi|videotoolbox|vkvideo"
    r"|.*-harness|.*-reference)"
)

# All of a specs/Allows.antt but its comments, so nothing in one can rename or redefine an allowance.
ALLOWS = re.compile(
    r"""\s*mod\ Allows\ \{𝓁\}\ where
    \s+from\ Prim\.Native\.String\ use\ String
    \s+from\ RattleDescriptions\.Mode\ \{𝓁\}\ use\ Allowance(?P<imports>(?:,\ \w+)+)
    \s+from\ std\.List\ use\ List,\ \[\],\ ◌∷◌
    \s+abbrev\ pub\ allowances\ :\ List\ \(String\ ×\ Allowance\)
    \s+allowances\ =\ \[(?P<entries>(?:\s*\("[^"\n]*",\ \w+\),?)+)\s*\]\s*""",
    re.VERBOSE,
)

# A fallible allocation whose failure `_` discards, in masked source.
SWALLOW = re.compile(
    r"(?:\blet\s+_\s*(?::[^=;]*)?|\b_\s*)=(?![=>])[^;]*?\btry_"
    r"(?:push|push_str|reserve|reserve_exact|extend|extend_from_slice|extend_from_copies|append|insert"
    r"|resize|clone|with_capacity)\b"
)

# A Rust test file, and the attribute on test code elsewhere.
TEST_FILE = re.compile(r"(?:.*/)?tests?(?:\.rs|/.*)")
CFG_TEST = re.compile(r"\#\[cfg\(test\)\]")

# A generic bound that asserts unwind safety, not an import or an impl's trait.
UNWIND = re.compile(r"(?<!:)[:+]\s*(?:\w+::)*RefUnwindSafe\b")

CONFLICT = re.compile(rb"^(?:<<<<<<< |=======\r?$|>>>>>>> )", re.MULTILINE)

# A `cfg_attr` condition that holds only under Miri.
MIRI = re.compile(r"\s*(miri|all\s*\([^()]*\bmiri\b[^()]*\))\s*")

MOQ = re.compile(r"moq([-_].*)?|hang.*")

# Comments and literals. A quote that starts no character literal starts a lifetime.
OPAQUE = re.compile(
    r"""(?P<line>//[^\n]*)
    |(?P<block>/\*)
    |\b(?:b|c)?r(?P<hashes>\#*)"(?P<raw>.*?)"(?P=hashes)
    |"(?P<string>(?:[^"\\]|\\.)*)"
    |'(?P<char>\\.[^'\n]*|[^'\\\n])'""",
    re.DOTALL | re.VERBOSE,
)

# `#[ignore]`, or one under a `cfg_attr`, whose condition is captured.
IGNORE = re.compile(
    r"\#!?\s*\[\s*(?:cfg_attr\s*\((?P<condition>[^\]]*?),\s*)?ignore\b(?P<reason>\s*=\s*[^\"\]]*\")?"
)


def mask(source):
    """Blank comments and literals' contents, keeping quotes and every offset."""
    out = []
    at = 0
    while match := OPAQUE.search(source, at):
        start, end = match.span()
        if match["block"]:
            # Rust nests block comments.
            depth = 1
            while depth:
                edge = re.compile(r"/\*|\*/").search(source, end)
                if not edge:
                    raise ValueError("unterminated block comment")
                depth += 1 if edge[0] == "/*" else -1
                end = edge.end()
        elif not match["line"]:
            group = next(name for name in ("raw", "string", "char") if match[name] is not None)
            start, end = match.span(group)
        out += [source[at:start], re.sub(r"[^\n]", " ", source[start:end])]
        at = end
        if match["line"] is None and match["block"] is None:
            # Keep the closing quote, so the search does not take it for an opening one.
            out.append(source[at : match.end()])
            at = match.end()
    return "".join(out) + source[at:]


def allows_errors(crate, source):
    """What a crate's specs/Allows.antt allows beyond reported allocation failures, or its own lock."""
    match = ALLOWS.fullmatch(re.sub(r"--[^\n]*", "", source))
    if not match:
        yield "write only the standard header and one literal allowances list"
        return
    entries = re.findall(r'"([^"]*)", (\w+)', match["entries"])
    names = set(re.findall(r"\w+", match["imports"])) | {name for _, name in entries}
    for name in sorted(names - {"no_more", "fallible_allocations"}):
        yield f"allow only no_more and fallible_allocations, not {name}"
    if crate in ZERO_ALLOC and "fallible_allocations" in names:
        yield "never allocates, so allow only no_more"
    if crate in ZERO_ALLOC | ROOT_NO_MORE and [name for item, name in entries if not item] != ["no_more"]:
        yield 'keep the root entry ("", no_more)'


def test_code(path, code):
    """The parts of a masked Rust source that only a test build compiles."""
    if TEST_FILE.fullmatch(path):
        yield code
        return
    for match in CFG_TEST.finditer(code):
        # The item ends at its `;`, or where its first brace closes.
        depth = 0
        for edge in re.compile(r"[{};]").finditer(code, match.end()):
            depth += {"{": 1, "}": -1, ";": 0}[edge[0]]
            if depth <= 0:
                yield code[match.end() : edge.end()]
                break


def miri_errors(files, tests):
    """The Rattle and FFI crates whose Miri gate is missing from quest.toml's tests, or newly there."""
    gates = {}
    for path in files:
        crate, _, name = path.rpartition("/")
        short = crate.rpartition("/")[2].removeprefix("kodecs-")
        if name == "snek.toml" and crate:
            # A hardware crate runs its core and FFI in the same two-width gate.
            gates[crate] = f"miri-{short}" if FFI.fullmatch(crate) else f"miri-rattle-{short}"
        elif name == "Cargo.toml" and FFI.fullmatch(crate) and not crate.endswith(("-harness", "-reference")):
            gates[crate] = f"miri-{short}"
    for crate, gate in sorted(gates.items()):
        task = tests.get(gate, {})
        run = f"just miri kodecs-{crate.rpartition('/')[2].removeprefix('kodecs-')}"
        gated = (
            task.get("tier") == "gate"
            and f"{crate}/" in task.get("paths", [])
            and task.get("run") == run
        )
        if crate in UNMIRI:
            if gate in tests:
                yield f"{crate}: has [tests.{gate}], so drop it from UNMIRI"
        elif not gated:
            yield f'{crate}: add a [tests.{gate}] gate on {crate}/ that runs "{run}"'
    for crate in sorted(UNMIRI - set(gates)):
        yield f"{crate}: is no FFI crate, so drop it from UNMIRI"


def dependency_specs(table):
    """Each dependency declaration in a manifest, by its key."""
    for key, value in table.items():
        if key in ("dependencies", "dev-dependencies", "build-dependencies"):
            yield from value.items()
        elif key in ("workspace", "target"):
            nested = value.values() if key == "target" else [value]
            for inner in nested:
                yield from dependency_specs(inner)


def dependencies(table):
    """Each dependency in a manifest, by its key and by the package it renames."""
    for name, spec in dependency_specs(table):
        yield name
        if isinstance(spec, dict) and "package" in spec:
            yield spec["package"]


def rattle_dependents(root, rattle_crates):
    """The Rattle crates, and every workspace member whose Cargo graph reaches one."""
    manifest = root / "Cargo.toml"
    workspace = tomllib.loads(manifest.read_text(encoding="utf-8")).get("workspace", {}) if manifest.is_file() else {}
    crates = {}
    needs = {}
    for member in workspace.get("members", []):
        for path in root.glob(f"{member}/Cargo.toml"):
            crate = path.parent.relative_to(root).as_posix()
            table = tomllib.loads(path.read_text(encoding="utf-8"))
            crates[table["package"]["name"]] = crate
            needs[crate] = {
                # An inherited dependency is renamed only in the workspace table.
                name
                for key, spec in dependency_specs(table)
                for name in dependencies({"dependencies": {
                    key: workspace["dependencies"][key]
                    if isinstance(spec, dict) and spec.get("workspace") else spec
                }})
            }
    reached = set(rattle_crates)
    while True:
        more = {crate for crate, names in needs.items() if reached & {crates.get(name) for name in names}}
        if more <= reached:
            return reached
        reached |= more


def check(root):
    """Every violation in the checkout at `root`, untracked files included."""
    listing = subprocess.check_output(
        ["git", "-C", root, "ls-files", "-coz", "--exclude-standard"], text=True, encoding="utf-8"
    )
    # An unstaged deletion is still listed.
    files = sorted(path for path in set(listing.split("\0")) if path and (root / path).is_file())
    read = lambda path: (root / path).read_text(encoding="utf-8")
    errors = []

    quest = root / "quest.toml"
    if quest.is_file():
        config = tomllib.loads(quest.read_text(encoding="utf-8"))
        rattle = config["tests"]["rattle"]
        package = config["tests"]["rattle-package"]
        paths = rattle.get("paths", [])
        unit_inputs = package.get("unit_inputs", {})
        rattle_crates = {path.removesuffix("/snek.toml") for path in files
                         if path.startswith("kodecs-") and path.endswith("/snek.toml")}
        # Their builds need MIR too, so a change to only a dependent must still run the gate.
        for crate in sorted(rattle_dependents(root, rattle_crates)):
            if not any(fnmatchcase(f"{crate}/", path) for path in paths):
                errors.append(f"{crate}: add {crate}/ to [tests.rattle].paths")
            if crate not in rattle_crates:
                continue
            manifest = tomllib.loads(read(f"{crate}/snek.toml"))
            if "rbsp" in manifest.get("deps", []) and "rattle/rbsp/" not in unit_inputs.get(crate, []):
                errors.append(f"{crate}: add rattle/rbsp/ to [tests.rattle-package.unit_inputs]")
        errors += miri_errors(files, config["tests"])

    crates = [path.removesuffix("/snek.toml") for path in files if path.endswith("/snek.toml")]
    for crate in crates:
        entries = [f"{crate}/src/{name}.rt" for name in ("main", "lib")]
        entries = [entry for entry in entries if entry in files]
        if not entries:
            errors.append(f"{crate}: has a snek.toml but no src/main.rt or src/lib.rt")
        for entry in entries:
            for attribute in ("#![total]", "#![never_panics]"):
                if attribute not in read(entry).splitlines():
                    errors.append(f"{entry}: declare {attribute}")
        if f"{crate}/specs/Allows.antt" in files:
            if crate in UNCERTIFIED:
                errors.append(f"{crate}: has specs/Allows.antt, so drop it from UNCERTIFIED")
            allows = f"{crate}/specs/Allows.antt"
            errors += [f"{allows}: {error}" for error in allows_errors(crate, read(allows))]
            if f"{crate}/Cargo.toml" in files:
                include = tomllib.loads(read(f"{crate}/Cargo.toml")).get("package", {}).get("include")
                if include is not None and "/specs/**" not in include:
                    errors.append(f"{crate}/Cargo.toml: add /specs/** to package.include")
        elif crate not in UNCERTIFIED:
            errors.append(f"{crate}: add specs/Allows.antt")
    for crate in sorted(UNCERTIFIED - set(crates)):
        errors.append(f"{crate}: is no Rattle crate, so drop it from UNCERTIFIED")
    for crate in sorted((ZERO_ALLOC | ROOT_NO_MORE) - set(crates)):
        errors.append(f"{crate}: is no Rattle crate, so drop it from ZERO_ALLOC or ROOT_NO_MORE")

    allowed = set()
    unwind = set()
    for path in files:
        if "/mir/" in path:
            source = (root / path).read_bytes()
            for match in CONFLICT.finditer(source):
                number = source.count(b"\n", 0, match.start()) + 1
                errors.append(f"{path}:{number}: has a conflict marker, so rerun just rattle-prove")
        if path.endswith(".rt"):
            # Comments too, which keeps this free of a Rattle lexer.
            for number, line in enumerate(read(path).splitlines(), 1):
                if re.search(r"\bunsafe\b", line):
                    errors.append(f"{path}:{number}: Rattle sources take no unsafe")
            # Interpreter cases report what they can, and ship in no crate's entry points.
            if path.endswith("/cases.rt"):
                continue
            try:
                code = mask(read(path))
            except ValueError as error:
                errors.append(f"{path}: {error}")
                continue
            for match in SWALLOW.finditer(code):
                number = code.count("\n", 0, match.start()) + 1
                errors.append(f"{path}:{number}: report a failed allocation, never discard it")
        elif path.endswith(".rs"):
            source = read(path)
            try:
                code = mask(source)
            except ValueError as error:
                errors.append(f"{path}: {error}")
                continue
            if any(UNWIND.search(part) for part in test_code(path, code)):
                unwind.add(path.partition("/")[0])
            number = lambda offset: code.count("\n", 0, offset) + 1
            for match in IGNORE.finditer(code):
                # Miri runs what it can of a suite that otherwise runs in full.
                if MIRI.fullmatch(match["condition"] or ""):
                    continue
                if not match["reason"] or not source.startswith("requires ", match.end()):
                    errors.append(f'{path}:{number(match.start())}: write #[ignore = "requires ..."]')
            # Tests, benches, examples, fuzz targets, and build scripts too, not only src/.
            if FFI.fullmatch(path.partition("/")[0]) or not path.startswith(("kodecs-", "rattle/")):
                continue
            for match in re.finditer(r"\bunsafe\b", code):
                if path in UNSAFE:
                    allowed.add(path)
                    break
                errors.append(f"{path}:{number(match.start())}: pure crates take no handwritten unsafe")
        elif path.rpartition("/")[2] == "Cargo.toml":
            for name in dependencies(tomllib.loads(read(path))):
                if MOQ.fullmatch(name):
                    errors.append(f"{path}: depends on {name}, but no crate here takes a MoQ crate")
    for path in sorted(UNSAFE - allowed):
        errors.append(f"{path}: has no unsafe, so drop it from UNSAFE")
    # mir2rs implements it only for the handles whose every field it can tell about.
    for crate in crates:
        if crate.startswith("kodecs-") and crate not in unwind:
            errors.append(f"{crate}: assert in a test that its public types are RefUnwindSafe")
    return errors


if __name__ == "__main__":
    found = check(pathlib.Path.cwd())
    for error in found:
        print(f"just lint: {error}", file=sys.stderr)
    sys.exit(bool(found))
