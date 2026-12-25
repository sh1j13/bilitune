#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$REPO_ROOT"

TARBALLS_ONLY=0
OUT_DIR=""

usage() {
    cat <<'EOF'
Usage: scripts/build-rpm.sh [--tarballs-only] [--out-dir <dir>]

Options:
  --tarballs-only   Generate source and vendor tarballs only; skip rpmbuild.
  --out-dir <dir>   Output directory for generated tarballs.
                    Defaults to ~/rpmbuild/SOURCES (or /tmp/bilimusic-rpm-tarballs
                    when --tarballs-only is specified).
  -h, --help        Show this help message.
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --tarballs-only)
            TARBALLS_ONLY=1
            shift
            ;;
        --out-dir)
            if [[ $# -lt 2 ]]; then
                echo "Error: --out-dir requires a directory argument" >&2
                exit 1
            fi
            OUT_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown option: $1" >&2
            usage >&2
            exit 1
            ;;
    esac
done

if [[ -z "$OUT_DIR" ]]; then
    if [[ "$TARBALLS_ONLY" -eq 1 ]]; then
        OUT_DIR="/tmp/bilimusic-rpm-tarballs"
    else
        OUT_DIR="${HOME}/rpmbuild/SOURCES"
    fi
fi

VERSION="$(awk '
    /^\[workspace\.package\]/ { in_section=1; next }
    /^\[/ { in_section=0 }
    in_section && /^[[:space:]]*version[[:space:]]*=/ {
        gsub(/.*=[[:space:]]*"/, "")
        gsub(/".*/, "")
        print
        exit
    }
' "$REPO_ROOT/Cargo.toml")"

if [[ -z "$VERSION" ]]; then
    echo "Error: failed to extract workspace.package.version from Cargo.toml" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

mkdir -p "$OUT_DIR"

SRC_TARBALL="${OUT_DIR}/bilimusic-${VERSION}.tar.gz"
VENDOR_TARBALL="${OUT_DIR}/bilimusic-${VERSION}-vendor.tar.gz"

echo "==> Creating source tarball: ${SRC_TARBALL}"
if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    git archive --format=tar.gz --prefix="bilimusic-${VERSION}/" -o "$SRC_TARBALL" HEAD
else
    tar -C "$REPO_ROOT" \
        --exclude='./.git' \
        --exclude='./target' \
        --exclude='./dist' \
        --exclude='./.cargo-home' \
        --exclude='./vendor' \
        --transform="s,^\.,bilimusic-${VERSION}," \
        -czf "$SRC_TARBALL" .
fi

echo "==> Vendoring Cargo dependencies..."
export CARGO_HOME="${CARGO_HOME:-$REPO_ROOT/.cargo-home}"
if ! cargo vendor --locked --offline "$TMP_DIR/vendor" >/dev/null; then
    echo "==> Offline vendor failed; falling back to online cargo vendor..." >&2
    cargo vendor --locked "$TMP_DIR/vendor" >/dev/null
fi

echo "==> Creating vendor tarball: ${VENDOR_TARBALL}"
tar -C "$TMP_DIR" -czf "$VENDOR_TARBALL" vendor

if [[ "$TARBALLS_ONLY" -eq 1 ]]; then
    echo "==> Tarballs generated:"
    echo "  ${SRC_TARBALL}"
    echo "  ${VENDOR_TARBALL}"
    exit 0
fi

if ! command -v rpmbuild >/dev/null 2>&1; then
    echo "Error: rpmbuild is not installed." >&2
    echo "Install it on Fedora with:" >&2
    echo "  sudo dnf install rpm-build" >&2
    exit 1
fi

RPM_SOURCES_DIR="${HOME}/rpmbuild/SOURCES"
RPM_SPECS_DIR="${HOME}/rpmbuild/SPECS"
mkdir -p "$RPM_SOURCES_DIR" "$RPM_SPECS_DIR"

if [[ "$(realpath -m "$OUT_DIR")" != "$(realpath -m "$RPM_SOURCES_DIR")" ]]; then
    cp -f "$SRC_TARBALL" "${RPM_SOURCES_DIR}/"
    cp -f "$VENDOR_TARBALL" "${RPM_SOURCES_DIR}/"
fi

cp -f "$REPO_ROOT/packaging/rpm/bilimusic.spec" "${RPM_SPECS_DIR}/bilimusic.spec"

echo "==> Running rpmbuild -ba ${RPM_SPECS_DIR}/bilimusic.spec"
rpmbuild -ba "${RPM_SPECS_DIR}/bilimusic.spec"
