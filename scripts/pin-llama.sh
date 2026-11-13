#!/usr/bin/env bash
# Refresh the pinned llama.cpp runtime catalog (src/sidecar/release.rs) from a
# release's own API metadata: the asset name, its exact byte count and its
# sha256 digest. The tag is the only argument (default: the pinned one).
#
#   ./scripts/pin-llama.sh            # refresh the current tag
#   ./scripts/pin-llama.sh b12399     # pin a new build
#
# The flavors Basher ships are fixed (Metal on macOS, Vulkan on Linux/Windows,
# CPU as the fallback); this script keeps their digests honest.
set -euo pipefail

REPO="ggml-org/llama.cpp"
CATALOG="src/sidecar/release.rs"
TAG="${1:-$(grep -o 'pub const TAG: &str = "[^"]*"' "$CATALOG" | cut -d'"' -f2)}"
[ -n "$TAG" ] || { echo "pin-llama.sh: could not read the pinned tag from $CATALOG" >&2; exit 1; }

API="https://api.github.com/repos/$REPO/releases/tags/$TAG"
JSON="$(mktemp)"
trap 'rm -f "$JSON"' EXIT
command -v curl >/dev/null || { echo "pin-llama.sh: curl is required" >&2; exit 1; }
command -v python3 >/dev/null || { echo "pin-llama.sh: python3 is required" >&2; exit 1; }

echo "[pin-llama] fetching $REPO@$TAG"
curl -fsSL -H "Accept: application/vnd.github+json" "$API" -o "$JSON"

python3 - "$JSON" "$TAG" "$CATALOG" <<'PY'
import json, re, sys

json_path, tag, catalog_path = sys.argv[1], sys.argv[2], sys.argv[3]
release = json.load(open(json_path))
assets = {a["name"]: a for a in release.get("assets", [])}
source = open(catalog_path).read()

changed, missing = 0, []
for name, digest, size in re.findall(
    r'name: "([^"]+)",\s*\n\s*sha256: "([0-9a-f]{64})",\s*\n\s*bytes: ([\d_]+),',
    source,
):
    asset = assets.get(name)
    if asset is None:
        missing.append(name)
        continue
    new_digest = asset["digest"].removeprefix("sha256:")
    new_size = f"{asset['size']:_}"
    if (new_digest, new_size) != (digest, size):
        source = source.replace(
            f'name: "{name}",\n        sha256: "{digest}",\n        bytes: {size},',
            f'name: "{name}",\n        sha256: "{new_digest}",\n        bytes: {new_size},',
        )
        changed += 1
        print(f"  {name}: {digest[:12]}… -> {new_digest[:12]}… ({new_size} bytes)")

if missing:
    print("missing from the release: " + ", ".join(missing), file=sys.stderr)
    sys.exit(1)

source = re.sub(r'pub const TAG: &str = "[^"]*"', f'pub const TAG: &str = "{tag}"', source, count=1)
commit = release.get("target_commitish", "")
if re.fullmatch(r"[0-9a-f]{40}", commit or ""):
    source = re.sub(
        r'pub const COMMIT: &str = "[^"]*"', f'pub const COMMIT: &str = "{commit}"', source, count=1
    )
open(catalog_path, "w").write(source)
print(f"[pin-llama] {changed} asset(s) updated, tag {tag}, commit {commit or 'unchanged'}")
PY
