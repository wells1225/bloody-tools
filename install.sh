#!/bin/sh
set -eu
umask 077
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) system=linux-x86_64 ;;
    Darwin-arm64) system=macos-arm64 ;;
    *) echo "Brisk needs Linux x86-64 or an Apple Silicon Mac." >&2; exit 1 ;;
esac
source_dir=${1:-https://github.com/wells1225/brisk/releases/download/v0.5.0}
archive=brisk-0.5.0-$system.tar.gz
base=${HOME:?}/.local/share/brisk
dest=$base/0.5.0
if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "Already present at $dest. Keep or move that directory first." >&2
    exit 1
fi
mkdir -p "$base"
stage=$(mktemp -d "$base/.install.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
trap 'exit 1' HUP INT TERM
for name in SHA256SUMS "$archive"; do
    case "$source_dir" in
        https://*) curl --proto '=https' --proto-redir '=https' -fsSL "$source_dir/$name" -o "$stage/$name" ;;
        *) cp "$source_dir/$name" "$stage/$name" ;;
    esac
done
expected=$(awk -v name="$archive" '{sub(/\r$/, ""); if (NF == 2 && ($2 == name || $2 == "*" name)) print $1}' "$stage/SHA256SUMS")
if command -v sha256sum >/dev/null; then
    actual=$(sha256sum < "$stage/$archive")
else
    actual=$(shasum -a 256 < "$stage/$archive")
fi
if [ "$expected" != "${actual%% *}" ]; then
    echo "Missing, repeated or incorrect SHA-256 for $archive." >&2
    exit 1
fi
mkdir "$stage/payload"
tar -xzf "$stage/$archive" -C "$stage/payload"
for exe in brisk blood/bcsv blood/btoml blood/bsort blood/bjq blood/blood-browser; do
    if [ ! -f "$stage/payload/$exe" ] || [ ! -x "$stage/payload/$exe" ]; then
        echo "Missing executable $exe" >&2
        exit 1
    fi
done
mv "$stage/payload" "$dest"
echo 'From your project, run this command.'
echo '"$HOME/.local/share/brisk/0.5.0/brisk" setup'
