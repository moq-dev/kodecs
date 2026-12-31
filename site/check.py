"""Check what site/public says against the rest of this repository, for `just site-test`."""

import json
import math
import re
from pathlib import Path


def read(path):
    return Path(path).read_text(encoding="utf-8")  # Windows would guess.


page = read("site/public/index.html")
failures = []


def expect(what, found, wanted):
    if found != wanted:
        failures.append(f"{what}: the site has {found}, the repository {wanted}")


def text(html):
    html = re.sub(r"<[^>]+>", "", html)
    for entity, character in (("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")):
        html = html.replace(entity, character)
    return " ".join(html.split())


def only(pattern, source):
    found = re.findall(pattern, source, re.S)
    if len(found) != 1:
        raise SystemExit(f"site/check.py: expected one match of {pattern}, found {len(found)}")
    return found[0]


# The streams, and those OpenH264 fails, are the ones the conformance tests decode.
lists = read("site/public/streams.js")
listed = only(r"STREAMS = `(.*?)`", lists).split()
failing = only(r"OPENH264_FAILS = new Set\(`(.*?)`", lists).split()
manifest = read("kodecs-h264-harness/conformance.txt").splitlines()
streams = [line.split()[0] for line in manifest if line and not line.startswith("#")]
conformance = read("kodecs-h264-reference/tests/conformance.rs")
expect("streams", sorted(listed), sorted(streams))
fails = re.findall(r'"([^"]+)"', only(r"OPENH264_FAILS: &\[&str\] = &\[(.*?)\]", conformance))
expect("streams OpenH264 fails", sorted(failing), sorted(fails))
for name, passed, label in re.findall(r'<h3>([\w-]+)<b>(\d+<small>/\d+)</small></b></h3>.*?aria-label="([^"]+)"', page):
    passes = len(streams) - len(fails) * (name == "OpenH264")
    expect(f"{name} score", text(passed), f"{passes}/{len(streams)}")
    expect(f"{name} label", label, f"{name} matches {passes} of {len(streams)} streams")

# Each crate in the README's tables, whether crates.io has it, and whether it runs in a browser.
readme = read("README.md")
crates = {
    name: (bool(released), "WebAssembly" in platform)
    for name, released, platform in re.findall(r"^\| \[(kodecs-\w+)\]\([^)]*\)( \[↗\]\([^)]*\))? \|[^|]*\| ([^|]*) \|", readme, re.M)
}
rows = re.findall(r'<tr><th scope="row"><a href="([^"]*)">([^<]*)</a></th><td>.*?</td><td>(.*?)</td><td>(.*?)</td></tr>', page)
shown = {}
for link, name, platform, action in rows:
    released = link == f"https://crates.io/crates/{name}"
    expect(f"{name} action", f'data-copy="cargo add {name}"' in action, released)
    shown[name] = (released, "Web" in platform)
expect("number of crates", len(rows), len(crates))
expect("crates, as (released, runs in a browser)", dict(sorted(shown.items())), dict(sorted(crates.items())))

# Ours are the sizes that Nightly holds to a budget 12% above them, and each square's area is its label.
budgets = json.loads(read("scripts/size-budgets.json"))
style = read("site/public/style.css")
sizes = {name: float(size) * {"KB": 1e3, "MB": 1e6}[unit] for name, size, unit in re.findall(r'<div class="(\w+)"><strong>[\w-]+</strong><em>([\d.]+) (KB|MB)</em>', page)}
for name, size in sizes.items():
    side = float(only(rf"\.{name} {{ --side: ([\d.]+) }}", style))
    expect(f"{name} side", abs(side / math.sqrt(size) - 1) < 0.03, True)
wasm = float(only(r'<span id="wasm">(\d+) KB</span>', page)) * 1e3
for name, size, budget in (
    ("native", sizes["ours"], budgets["native"]["x86_64"]["h264-decode-encode"]),
    ("WebAssembly", wasm, budgets["wasm"]["h264-decode"]["brotli"]),
):
    if abs(budget / size - 1.12) > 0.03:
        failures.append(f"{name} size: the site says {size:.0f} bytes, but its budget is {budget}. Run scripts/bench-size.sh")

# The sample is the source.
if text(only(r"<pre[^>]*>(.*?)</pre>", page)) not in " ".join(read("kodecs-opus/src/silk.rt").split()):
    failures.append("sample: kodecs-opus/src/silk.rt no longer has it")

# Links to this repository and within the page go somewhere.
for path in re.findall(r'href="https://github\.com/moq-dev/kodecs/(?:blob|tree)/main/([^"#]+)', page):
    if not Path(path).exists():
        failures.append(f"link: {path} is missing")
for anchor in re.findall(r'href="#([^"]+)"', page):
    if f'id="{anchor}"' not in page:
        failures.append(f"link: #{anchor} is missing")

if failures:
    raise SystemExit("site/check.py:\n" + "\n".join(failures))
