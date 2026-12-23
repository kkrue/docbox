#!/bin/bash
# Publish a new version of DocBox on GitHub, for the built-in updater.
#   1. Raise "version" in Cargo.toml (e.g. 0.1.0 -> 0.2.0), commit and push.
#   2. ./make-release.sh "What's new in this version"
#      ./make-release.sh --dry-run    only makes the files, in build/release
# The GitHub release v<version> gets:
#   DocBox-mac.zip             the Mac app (Apple chips), for new users and the updater
#   DocBox-Setup-<version>.exe  the Windows installer, for new users
#   DocBox-windows.exe          the Windows program on its own, for the updater
#   checksums.txt               their SHA-256 fingerprints, checked before installing
# Needs: gh (signed in), and everything make-app.sh and make-windows.sh need.
set -euo pipefail
cd "$(dirname "$0")"
export PATH="$HOME/.cargo/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/local/bin:$PATH"

REPO=$(sed -n 's/^pub const REPO: &str = "\(.*\)";/\1/p' src/update.rs)
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
TAG="v$VERSION"
DRY=""; NOTES="${1:-}"
[ "$NOTES" = "--dry-run" ] && DRY=1

if [ -z "$DRY" ]; then
    if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
        echo "$TAG is already released. Raise the version in Cargo.toml first." >&2
        exit 1
    fi
    if [ -n "$(git status --porcelain)" ]; then
        echo "There are changes that aren't committed yet. Commit and push them first." >&2
        exit 1
    fi
fi

./make-app.sh --no-install
./make-windows.sh

OUT=build/release
rm -rf "$OUT"; mkdir -p "$OUT"
ditto -c -k --keepParent build/DocBox.app "$OUT/DocBox-mac.zip"
cp "build/windows/DocBox.exe" "$OUT/DocBox-windows.exe"
cp "build/windows/DocBox Setup $VERSION.exe" "$OUT/DocBox-Setup-$VERSION.exe"
(cd "$OUT" && shasum -a 256 DocBox-mac.zip DocBox-windows.exe "DocBox-Setup-$VERSION.exe" > checksums.txt)
if [ -n "$DRY" ]; then
    echo "Made $OUT for $TAG. Nothing was published."
    exit 0
fi

# Goes above the notes, since the list of files doesn't explain itself.
WHICH="**Which file do I need?**
- **Windows:** \`DocBox-Setup-$VERSION.exe\`, the installer.
- **Mac** (Apple chips): \`DocBox-mac.zip\`. Unzip it and drag DocBox into Applications.

You can ignore the others. \`DocBox-windows.exe\` is the program without its installer, and \`checksums.txt\` is for checking downloads. DocBox uses them to update itself."

gh release create "$TAG" --repo "$REPO" --title "DocBox $VERSION" --notes "$WHICH

${NOTES:-DocBox $VERSION}" "$OUT/DocBox-mac.zip" "$OUT/DocBox-windows.exe" "$OUT/DocBox-Setup-$VERSION.exe" "$OUT/checksums.txt"
echo "Released $TAG. Copies of DocBox will offer it the next time they start."
