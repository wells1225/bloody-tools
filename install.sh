#!/bin/sh
install_bloody_tools() {
    set -eu
    umask 077
    version=0.8.0
    case "$(uname -s)-$(uname -m)" in
        Linux-x86_64) system=linux-x86_64 ;;
        Darwin-arm64)
            system=macos-arm64
            mac_ver=$(sw_vers -productVersion 2>/dev/null || true)
            mac_major=${mac_ver%%.*}
            case "$mac_major" in
                ''|*[!0-9]*) ;;
                *) if [ "$mac_major" -lt 15 ]; then
                       echo "Bloody Tools needs macOS 15 or newer on Apple Silicon (found macOS $mac_ver)." >&2
                       exit 1
                   fi ;;
            esac
            ;;
        *) echo "Bloody Tools needs Linux x86-64 or an Apple Silicon Mac." >&2; exit 1 ;;
    esac
    source_dir=${1:-https://github.com/wells1225/bloody-tools/releases/download/v$version}
    archive=bloody-tools-$version-$system.tar.gz
    base=${HOME:?}/.local/share/bloody-tools
    dest=$base/$version
    complete() {
        for exe in bloody-tools blood/bcsv blood/btoml blood/bsort blood/bjq blood/bfzf \
                blood/bloody-tools-yaml blood/bloody-tools-markdown blood/blood-browser \
                blood/bloody-tools-memory blood/bloody-tools-thinking blood/bloody-tools-time; do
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
            esac || { echo "Bloody Tools could not download $name." >&2; exit 1; }
        done
        expected=$(awk -v name="$archive" '{sub(/\r$/, ""); if (NF == 2 && ($2 == name || $2 == "*" name)) print $1}' "$stage/SHA256SUMS")
        if command -v sha256sum >/dev/null; then
            actual=$(sha256sum < "$stage/$archive")
        else
            actual=$(shasum -a 256 < "$stage/$archive")
        fi
        if [ "$expected" != "${actual%% *}" ]; then
            echo "Bloody Tools could not verify the SHA-256 checksum for $archive." >&2
            exit 1
        fi
        mkdir "$stage/$version"
        tar -xzf "$stage/$archive" -C "$stage/$version"
        if ! complete "$stage/$version"; then
            echo "The Bloody Tools archive is incomplete." >&2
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
        echo "Installed Bloody Tools $version."
    else
        if ! complete "$dest"; then
            echo "The installation is incomplete, so remove $dest and try again." >&2
            exit 1
        fi
        echo "Bloody Tools $version is already installed."
    fi
    printf 'Bloody Tools does not add itself to PATH. To run it in a terminal, use: "%s/bloody-tools"\n' "$dest"

    if ! upgrade=$("$dest/bloody-tools" switch --upgrade); then
        echo 'Bloody Tools is installed. Resolve the upgrade issue and rerun the installer.'
        exit 1
    fi
    if [ -n "$upgrade" ]; then
        printf '%s\n' "$upgrade"
        return 0
    fi

    if [ -t 1 ] && ( : </dev/tty ) 2>/dev/null; then
        "$dest/bloody-tools" setup </dev/tty && return 0
    else
        "$dest/bloody-tools" setup </dev/null && return 0
    fi
    echo 'Bloody Tools is installed. Run this command to try setup again.'
    printf '"$HOME/.local/share/bloody-tools/%s/bloody-tools" setup\n' "$version"
}
install_bloody_tools "$@"
