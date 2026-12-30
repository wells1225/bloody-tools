#!/bin/sh
install_brisk() {
    set -eu
    umask 077
    version=0.6.0-dev.1
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) system=linux-x86_64 ;;
        Darwin-arm64)
            system=macos-arm64
            mac_ver=$(sw_vers -productVersion 2>/dev/null || true)
            mac_major=${mac_ver%%.*}
            case "$mac_major" in
                ''|*[!0-9]*) ;;
                *) if [ "$mac_major" -lt 15 ]; then
                       echo "Brisk needs macOS 15 or newer on Apple Silicon (found macOS $mac_ver)." >&2
                       exit 1
                   fi ;;
            esac
            ;;
        *) echo "Brisk needs Linux x86-64 or an Apple Silicon Mac." >&2; exit 1 ;;
    esac
    source_dir=${1:-https://github.com/wells1225/brisk/releases/download/v$version}
    archive=brisk-$version-$system.tar.gz
    base=${HOME:?}/.local/share/brisk
    dest=$base/$version
    complete() {
        for exe in brisk blood/bcsv blood/btoml blood/bsort blood/bjq blood/bfzf \
                blood/brisk-yaml blood/brisk-markdown blood/blood-browser \
                blood/brisk-memory blood/brisk-thinking blood/brisk-time; do
            [ -f "$1/$exe" ] && [ -s "$1/$exe" ] && [ -x "$1/$exe" ] || return 1
        done
    }

    installed=no
    if [ ! -e "$dest" ] && [ ! -L "$dest" ]; then
        mkdir -p "$base"
        stage=$(mktemp -d "$base/.install.XXXXXXXX")
        trap 'rm -rf "$stage"' EXIT
        trap 'exit 1' HUP INT TERM
        for name in SHA256SUMS "$archive"; do
            case "$source_dir" in
                https://*) curl --proto '=https' --proto-redir '=https' -fsL "$source_dir/$name" -o "$stage/$name" ;;
                http://127.0.0.1:*) curl -fs "$source_dir/$name" -o "$stage/$name" ;;
                *) cp "$source_dir/$name" "$stage/$name" 2>/dev/null ;;
            esac || { echo "Brisk could not download $name." >&2; exit 1; }
        done
        expected=$(awk -v name="$archive" '{sub(/\r$/, ""); if (NF == 2 && ($2 == name || $2 == "*" name)) print $1}' "$stage/SHA256SUMS")
        if command -v sha256sum >/dev/null; then
            actual=$(sha256sum < "$stage/$archive")
        else
            actual=$(shasum -a 256 < "$stage/$archive")
        fi
        if [ "$expected" != "${actual%% *}" ]; then
            echo "Brisk could not verify the SHA-256 checksum for $archive." >&2
            exit 1
        fi
        mkdir "$stage/$version"
        tar -xzf "$stage/$archive" -C "$stage/$version"
        if ! complete "$stage/$version"; then
            echo "The Brisk archive is incomplete." >&2
            exit 1
        fi
        # Move into the parent so a concurrent install cannot nest one copy inside another.
        if ! mv -n "$stage/$version" "$base/" 2>"$stage/move-error"; then
            if ! complete "$dest"; then
                cat "$stage/move-error" >&2
                exit 1
            fi
        fi
        if [ ! -d "$stage/$version" ]; then installed=yes; fi
    fi
    if [ "$installed" = yes ]; then
        echo "Installed Brisk $version."
    else
        if ! complete "$dest"; then
            echo "The installation is incomplete, so remove $dest and try again." >&2
            exit 1
        fi
        echo "Brisk $version is already installed."
    fi
    printf 'Brisk does not add itself to PATH. To run it in a terminal, use: "%s/brisk"\n' "$dest"

    if [ -t 1 ] && ( : </dev/tty ) 2>/dev/null; then
        "$dest/brisk" setup </dev/tty && return 0
    else
        "$dest/brisk" setup </dev/null && return 0
    fi
    echo 'Brisk is installed. Run this command to try setup again.'
    printf '"$HOME/.local/share/brisk/%s/brisk" setup\n' "$version"
}
install_brisk "$@"
