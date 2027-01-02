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
ZERO_ALLOC = {"kodecs-aac", "kodecs-aec", "kodecs-alsa", "kodecs-flv", "kodecs-mediafoundation", "kodecs-nvenc", "kodecs-v4l", "kodecs-vaapi"}

# Rattle crates that allocate only in the items they name, so their root entry stays no_more.
ROOT_NO_MORE = {
    "kodecs-mediacodec",
    "kodecs-mpegts",
    "kodecs-opus",
    "kodecs-pipewire",
    "kodecs-videotoolbox",
    "kodecs-vkvideo",
    "kodecs-webrtc",
    "kodecs-yuv",
    "rattle/rbsp",
}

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
    "kodecs-webrtc/tests/out_of_memory.rs",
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

# A fallible allocation call whose failure must be checked or propagated, in masked Rattle source.
FALLIBLE_ALLOC = re.compile(
    r"\b(?:try_(?:push|push_str|reserve|reserve_exact|extend|extend_from_slice|extend_from_copies"
    r"|append|insert|resize|clone|with_capacity|new|from_elem|put)|error::(?:push|extend))\s*(?:::<[^<>]*>\s*)?\("
)

# A statement prefix that discards its RHS into `_` or a named `_foo` binding.
DISCARD_LHS = re.compile(
    r"(?:\blet\s+(?:mut\s+)?_\w*\s*(?::(?:[^=;]|\[[^\]]*\])*)?|\b_\s*)=(?![=>])"
)

# `use ...::error::{..., push, extend, ...}` or `use ...::error::push`.
ERROR_IMPORT = re.compile(
    r"\buse\s+(?:[\w]+::)*error::(?:(?P<one>push|extend)(?:\s+as\s+(?P<alias>\w+))?\b|\{(?P<list>[^}]*)\})"
)

# A Rust test file, and the start of a `#[cfg(...)]` attribute.
TEST_FILE = re.compile(r"(?:.*/)?tests?(?:\.rs|/.*)")
CFG_START = re.compile(r"\#\s*\[\s*cfg\s*\(")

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


def skip_balanced(code, start):
    """Index right after the closing delimiter matching `code[start]`, or `len(code)`."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = [pairs[code[start]]]
    pos = start + 1
    while pos < len(code) and stack:
        ch = code[pos]
        if ch in pairs:
            stack.append(pairs[ch])
        elif ch == stack[-1]:
            stack.pop()
        pos += 1
    return pos


def imported_error_allocs(code):
    """Bare names imported from an `error` module for `push` or `extend`."""
    names = set()
    for match in ERROR_IMPORT.finditer(code):
        if match["one"]:
            names.add(match["alias"] or match["one"])
        else:
            for item in match["list"].split(","):
                item = item.strip()
                if not item:
                    continue
                parts = re.split(r"\s+as\s+", item, maxsplit=1)
                if parts[0] in ("push", "extend"):
                    names.add(parts[1].strip() if len(parts) == 2 else parts[0])
    return names


def fallible_alloc_calls(code):
    """Matches of fallible allocation calls in masked Rattle source, including imported `error::{push, extend}`."""
    matches = list(FALLIBLE_ALLOC.finditer(code))
    imported = imported_error_allocs(code)
    if imported:
        pattern = re.compile(
            r"\b(?:" + "|".join(re.escape(name) for name in sorted(imported)) + r")\s*(?:::<[^<>]*>\s*)?\("
        )
        for match in pattern.finditer(code):
            prev = match.start() - 1
            while prev >= 0 and code[prev].isspace():
                prev -= 1
            if prev >= 0 and code[prev] in ".:":
                continue
            word_end = prev + 1
            while prev >= 0 and (code[prev].isalnum() or code[prev] == "_"):
                prev -= 1
            if code[prev + 1 : word_end] == "fn":
                continue
            matches.append(match)
        matches.sort(key=lambda m: m.start())
    return matches


def discard_rhs_spans(code):
    """`(lhs_start, rhs_start, rhs_end)` for each `let _... = <rhs>;` or `_ = <rhs>;` in masked source."""
    spans = []
    for match in DISCARD_LHS.finditer(code):
        braces = 0
        brackets = 0
        parens = 0
        rhs_end = len(code)
        for edge in re.compile(r"[{}()\[\];]").finditer(code, match.end()):
            ch = edge[0]
            if ch == "{":
                braces += 1
            elif ch == "}":
                braces -= 1
                if braces < 0:
                    rhs_end = edge.start()
                    break
            elif ch == "[":
                brackets += 1
            elif ch == "]":
                brackets = max(0, brackets - 1)
            elif ch == "(":
                parens += 1
            elif ch == ")":
                parens = max(0, parens - 1)
            elif ch == ";" and braces == 0 and brackets == 0 and parens == 0:
                rhs_end = edge.start()
                break
        spans.append((match.start(), match.end(), rhs_end))
    return spans


def local_expr_start(code, limit, call_start):
    """Start of the sub-expression immediately enclosing `call_start`, not going before `limit`."""
    parens = 0
    brackets = 0
    braces = 0
    i = call_start - 1
    while i >= limit:
        ch = code[i]
        if ch == ")":
            parens += 1
        elif ch == "(":
            if parens > 0:
                parens -= 1
        elif ch == "]":
            brackets += 1
        elif ch == "[":
            if brackets > 0:
                brackets -= 1
        elif ch == "}":
            braces += 1
        elif ch == "{":
            if braces > 0:
                braces -= 1
            else:
                return i + 1
        elif parens == 0 and brackets == 0 and braces == 0:
            if ch in ";,":
                return i + 1
            if ch == ">" and i > limit and code[i - 1] == "=":
                return i + 1
        i -= 1
    return limit


def swallowed_allocations(code):
    """1-based line numbers of fallible allocations in masked Rattle source whose failure is swallowed."""
    seen = set()
    discards = discard_rhs_spans(code)
    for match in fallible_alloc_calls(code):
        pos = skip_balanced(code, match.end() - 1)
        propagated = False
        swallowed = False
        while True:
            while pos < len(code) and code[pos].isspace():
                pos += 1
            if pos >= len(code):
                break
            if code[pos] == "?":
                propagated = True
                break
            if code[pos] == ".":
                method = re.match(r"\.\s*(\w+)", code[pos:])
                if not method:
                    break
                name = method.group(1)
                pos += method.end()
                while pos < len(code) and code[pos].isspace():
                    pos += 1
                if code[pos : pos + 3] == "::<":
                    depth = 0
                    pos += 2
                    while pos < len(code):
                        if code[pos] == "<":
                            depth += 1
                        elif code[pos] == ">":
                            depth -= 1
                            if depth == 0:
                                pos += 1
                                break
                        pos += 1
                    while pos < len(code) and code[pos].isspace():
                        pos += 1
                if pos < len(code) and code[pos] == "(":
                    pos = skip_balanced(code, pos)
                if name in ("unwrap_or", "unwrap_or_else", "unwrap_or_default"):
                    swallowed = True
                    break
                if name == "ok":
                    peek = pos
                    while peek < len(code) and code[peek].isspace():
                        peek += 1
                    if peek < len(code) and code[peek] == "?":
                        propagated = True
                        break
                    swallowed = True
                    break
                continue
            break

        if propagated:
            continue
        if swallowed:
            number = code.count("\n", 0, match.start()) + 1
            if number not in seen:
                seen.add(number)
                yield number
            continue

        # No `?` propagated the Result; check whether an enclosing `let _... =` / `_ =` discards it.
        enclosing = [span for span in discards if span[1] <= match.start() < span[2]]
        if not enclosing:
            continue
        lhs_start, rhs_start, _ = enclosing[-1]
        local_prefix = code[local_expr_start(code, rhs_start, match.start()) : match.start()]
        if re.match(r"\s*(?:(?:match|if)\b|let\s+(?:mut\s+)?[a-zA-Z]\w*\b)", local_prefix):
            continue
        number = code.count("\n", 0, lhs_start) + 1
        if number not in seen:
            seen.add(number)
            yield number


def is_test_only_cfg(expr):
    """Whether a `#[cfg(...)]` predicate holds only in test builds."""
    expr = expr.strip()
    if expr == "test":
        return True
    match = re.fullmatch(r"(all|any)\s*\((.*)\)", expr, re.DOTALL)
    if not match:
        return False
    parts = []
    depth = 0
    start = 0
    inner = match.group(2)
    for i, ch in enumerate(inner):
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth = max(0, depth - 1)
        elif ch == "," and depth == 0:
            part = inner[start:i].strip()
            if part:
                parts.append(part)
            start = i + 1
    tail = inner[start:].strip()
    if tail:
        parts.append(tail)
    if match.group(1) == "all":
        return any(is_test_only_cfg(part) for part in parts)
    return bool(parts) and all(is_test_only_cfg(part) for part in parts)


def cfg_test_ends(code):
    """End offsets of `#[cfg(test)]` and `#[cfg(all(test, ...))]` attributes in masked source."""
    for match in CFG_START.finditer(code):
        paren_close = skip_balanced(code, match.end() - 1)
        if paren_close > len(code) or code[paren_close - 1] != ")":
            continue
        pos = paren_close
        while pos < len(code) and code[pos].isspace():
            pos += 1
        if pos >= len(code) or code[pos] != "]":
            continue
        if is_test_only_cfg(code[match.end() : paren_close - 1]):
            yield pos + 1


def test_code(path, code):
    """The parts of a masked Rust source that only a test build compiles."""
    if TEST_FILE.fullmatch(path):
        yield code
        return
    for start in cfg_test_ends(code):
        # The item ends at a top-level `;`, or where its first brace closes.
        braces = 0
        brackets = 0
        parens = 0
        for edge in re.compile(r"[{}()\[\];]").finditer(code, start):
            ch = edge[0]
            if ch == "{":
                braces += 1
            elif ch == "}":
                braces -= 1
                if braces <= 0 and brackets == 0 and parens == 0:
                    yield code[start : edge.end()]
                    break
            elif ch == "[":
                brackets += 1
            elif ch == "]":
                brackets = max(0, brackets - 1)
            elif ch == "(":
                parens += 1
            elif ch == ")":
                parens = max(0, parens - 1)
            elif ch == ";" and braces == 0 and brackets == 0 and parens == 0:
                yield code[start : edge.end()]
                break


def miri_crates_default(gate_source):
    """The default crate list in `just/gate.just`'s `miri-crates` recipe, or None if unparseable."""
    match = re.search(
        r"^miri-crates\b[^\n]*\n(?:[ \t]+[^\n]*\n|\n)*?"
        r"[ \t]+if \[\[ \$# -eq 0 \]\]; then\n"
        r"[ \t]+set -- (?P<crates>(?:[^\n]*\\\n)*[^\n]*)",
        gate_source,
        re.MULTILINE,
    )
    if not match:
        return None
    return match["crates"].replace("\\\n", " ").split()


def miri_errors(files, tests, rbsp_crates=(), gate_source=None):
    """The Rattle and FFI crates whose Miri gate is missing, missing rbsp paths, or out of sync."""
    gates = {}
    for path in files:
        crate, _, name = path.rpartition("/")
        short = crate.rpartition("/")[2].removeprefix("kodecs-")
        if name == "snek.toml" and crate:
            # A hardware crate runs its core and FFI in the same two-width gate.
            gates[crate] = f"miri-{short}" if FFI.fullmatch(crate) else f"miri-rattle-{short}"
        elif name == "Cargo.toml" and FFI.fullmatch(crate) and not crate.endswith(("-harness", "-reference")):
            gates[crate] = f"miri-{short}"
    rbsp_set = set(rbsp_crates)
    for crate, gate in sorted(gates.items()):
        task = tests.get(gate, {})
        run = f"just miri kodecs-{crate.rpartition('/')[2].removeprefix('kodecs-')}"
        gated = (
            task.get("tier") == "gate"
            and f"{crate}/" in task.get("paths", [])
            and task.get("run") == run
        )
        if not gated:
            yield f'{crate}: add a [tests.{gate}] gate on {crate}/ that runs "{run}"'
        elif crate in rbsp_set and "rattle/rbsp/" not in task.get("paths", []):
            yield f"{crate}: add rattle/rbsp/ to [tests.{gate}].paths"
    if gate_source is not None:
        default_list = miri_crates_default(gate_source)
        if default_list is None:
            yield "just/gate.just: could not parse miri-crates default list"
        else:
            seen = set()
            dups = sorted({crate for crate in default_list if crate in seen or seen.add(crate)})
            for crate in dups:
                yield f"just/gate.just: duplicate {crate} in miri-crates default list"
            quest_crates = set()
            for name, task in tests.items():
                if name.startswith("miri-") and task.get("tier") == "gate":
                    run = task.get("run", "")
                    if run.startswith("just miri "):
                        quest_crates.add(run.removeprefix("just miri ").strip())
            default_set = set(default_list)
            for crate in sorted(quest_crates - default_set):
                yield f"just/gate.just: add {crate} to miri-crates default list to match quest.toml"
            for crate in sorted(default_set - quest_crates):
                yield f"just/gate.just: drop {crate} from miri-crates default list (no [tests.miri-*] gate in quest.toml)"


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
        rbsp_crates = set()
        # Their builds need MIR too, so a change to only a dependent must still run the gate.
        for crate in sorted(rattle_dependents(root, rattle_crates)):
            if not any(fnmatchcase(f"{crate}/", path) for path in paths):
                errors.append(f"{crate}: add {crate}/ to [tests.rattle].paths")
            if crate not in rattle_crates:
                continue
            manifest = tomllib.loads(read(f"{crate}/snek.toml"))
            if "rbsp" in manifest.get("deps", []):
                rbsp_crates.add(crate)
                if "rattle/rbsp/" not in unit_inputs.get(crate, []):
                    errors.append(f"{crate}: add rattle/rbsp/ to [tests.rattle-package.unit_inputs]")
        gate = root / "just/gate.just"
        gate_source = gate.read_text(encoding="utf-8") if gate.is_file() else None
        errors += miri_errors(files, config["tests"], rbsp_crates=rbsp_crates, gate_source=gate_source)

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
            for number in swallowed_allocations(code):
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
            manifest = tomllib.loads(read(path))
            for name in dependencies(manifest):
                if MOQ.fullmatch(name):
                    errors.append(f"{path}: depends on {name}, but no crate here takes a MoQ crate")
            crate = path.rpartition("/")[0]
            if crate and (root / crate / "proofs").is_dir():
                include = manifest.get("package", {}).get("include")
                if include is not None and "/proofs/**" not in include:
                    errors.append(f"{path}: add /proofs/** to package.include")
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
