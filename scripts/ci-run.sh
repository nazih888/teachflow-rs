#!/usr/bin/env bash
# Run a command in CI and surface its result as GitHub annotations, so the
# errors are readable on the run page without opening the raw log.
#
#   scripts/ci-run.sh <label> <command...>
set -uo pipefail

label="$1"
shift
log="$(mktemp)"

"$@" 2>&1 | tee "$log"
status=${PIPESTATUS[0]}

python3 - "$label" "$status" "$log" <<'PY'
import re, sys

label, status, path = sys.argv[1], int(sys.argv[2]), sys.argv[3]
lines = open(path, encoding="utf-8", errors="replace").read().splitlines()

def emit(kind, title, text):
    text = text.replace("%", "%25").replace("\r", "").replace("\n", "%0A")
    print(f"::{kind} title={title}::{text}")

# "Running tests/x.rs (target/...)" names the binary its "test result" follows.
name, per_binary = "?", []
for l in lines:
    if m := re.match(r"\s*Running (?:unittests )?(\S+) \(\S*?([\w-]+)-[0-9a-f]{16}\)", l):
        name = f"{m.group(2)} {m.group(1)}"
    elif m := re.match(r"test result: \w+\. (\d+) passed; (\d+) failed; (\d+) ignored.*finished in (\S+)", l):
        per_binary.append(f"{name}: {m.group(1)} passed, {m.group(2)} failed, {m.group(3)} ignored in {m.group(4)}")

results = [l for l in lines if l.startswith("test result:")]
if results:
    passed = sum(int(m.group(1)) for l in results if (m := re.search(r"(\d+) passed", l)))
    failed = sum(int(m.group(1)) for l in results if (m := re.search(r"(\d+) failed", l)))
    emit("notice", label, "\n".join([f"{passed} passed, {failed} failed"] + per_binary))

# Compiler warnings, with the place they point at.
warnings = [
    f"{l} ({lines[i + 1].strip()})"
    for i, l in enumerate(lines[:-1])
    if l.startswith("warning: ") and lines[i + 1].strip().startswith("-->") and "Cargo.toml" not in lines[i + 1]
]
if warnings:
    emit("warning", f"{label}: {len(warnings)} compiler warning(s)", "\n".join(warnings)[:3500])

if status:
    noise = re.compile(r"^\s*(Compiling|Downloading|Downloaded|Updating|Locking|Checking|Running|Finished|Doc-tests)\b|^test .* \.\.\. ok$")
    kept = [l for l in lines if not noise.match(l)]
    start = next((i for i, l in enumerate(kept) if re.match(r"error(\[|:)|failures:$", l)), max(0, len(kept) - 200))
    # GitHub keeps at most 10 annotations per step and about 4 KB each.
    chunk, size, chunks = [], 0, []
    for l in kept[start:]:
        if size + len(l) + 3 > 3500 and chunk:
            chunks.append("\n".join(chunk)); chunk, size = [], 0
        chunk.append(l[:1500]); size += len(l[:1500]) + 3
    if chunk:
        chunks.append("\n".join(chunk))
    for i, text in enumerate(chunks[:9]):
        emit("error", f"{label} failed ({i + 1}/{len(chunks)})", text)
PY
exit "$status"
