#!/bin/bash
# The panel mounts the server at /mnt/server for installation. The runtime
# resolves paths relative to its own writable working directory.
set -euo pipefail
cd /mnt/server
mkdir -p bfe-managed/versions
tmp=$(mktemp -d .bfe-install.XXXXXX)
trap 'rm -rf -- "$tmp"' EXIT

# Fetch retail files only on explicit installation. Normal updates never
# log in to Steam or write to the operator's game directories.
if [[ -n ${STEAM_USER:-} ]]; then
    [[ $(uname -m) == x86_64 ]] || { echo "SteamCMD needs x86_64. Upload the game over SFTP instead."; exit 1; }
    mkdir -p steamcmd
    curl -fsSL --retry 3 https://steamcdn-a.akamaihd.net/client/installer/steamcmd_linux.tar.gz | tar -xz -C steamcmd
    export HOME="$PWD"
    login=("$STEAM_USER" "${STEAM_PASS:?Enter the Steam password or clear the username for uploads}")
    if [[ -n ${STEAM_AUTH:-} ]]; then login+=("$STEAM_AUTH"); fi
    game="${BFE_RETAIL_DIR:-}"
    if [[ -z $game ]]; then
        if [[ -d retail ]]; then game=retail; else game=game; fi
    fi
    [[ $game != /* && /$game/ != */../* ]] || { echo "Choose a retail folder inside the server."; exit 1; }
    fetch_game() {
        ./steamcmd/steamcmd.sh +@sSteamCmdForcePlatformType windows +force_install_dir "$PWD/$game/$1" \
            +login "${login[@]}" +app_update "$2" validate +quit
    }
    # Keep the original 2004-only egg's installation in place.
    first=swbf1
    second=swbf2
    if [[ -d $game/GameData ]]; then
        bf2=$(find "$game/GameData" -maxdepth 3 -type f \( -iname BattlefrontII.exe -o -ipath '*/data/_lvl_pc/ingame.lvl' \) -print -quit)
        if [[ -n $bf2 ]]; then second=.; else first=.; fi
    fi
    case "${BFE_STEAM_GAMES:-2004}" in
        2004) fetch_game "$first" 1058020 ;;
        2005) fetch_game "$second" 6060 ;;
        both) fetch_game "$first" 1058020; fetch_game "$second" 6060 ;;
        *) echo "Select 2004, 2005 or both."; exit 1 ;;
    esac
fi

# Pin the distribution signing key. Never use a partially downloaded package
# or overwrite a working installation on a panel reinstall.
if ! command -v gpgv >/dev/null || ! command -v gpg >/dev/null; then
    apt-get update
    apt-get install -y --no-install-recommends gpg gpgv
fi
base=https://get.battlefronteternal.com
latest=$base/downloads/latest
fingerprint=F210B0710D270963CB641C118043BCB331D34C9B
curl -fsSL --retry 3 "$base/keys/battlefront-eternal.asc" | gpg --batch --dearmor > "$tmp/key.gpg"
for file in SHA256SUMS SHA256SUMS.asc; do
    curl -fsSL --retry 3 "$latest/$file" -o "$tmp/$file"
done
gpgv --keyring "$PWD/$tmp/key.gpg" --status-fd=1 "$tmp/SHA256SUMS.asc" "$tmp/SHA256SUMS" |
    awk -v key="$fingerprint" '$2 == "VALIDSIG" && $3 == key { valid=1 } END { exit !valid }'
arch=$(dpkg --print-architecture)
deb=$(awk -v arch="$arch" '$2 ~ ("^battlefront-eternal_[0-9.]+(~preview[.][0-9]+)?_" arch "[.]deb$") {print $2}' "$tmp/SHA256SUMS")
[[ -n $deb && $deb != *$'\n'* ]] || { echo "Expected one Battlefront Eternal package for $arch."; exit 1; }
version=${deb#battlefront-eternal_}
version=${version%_*}
version=${version/\~/-}
target=bfe-managed/versions/$version
if [[ ! -d $target ]]; then
    echo "Installing Battlefront Eternal $version"
    curl -fsSL --retry 3 "$latest/$deb" -o "$tmp/$deb"
    (cd "$tmp" && awk -v deb="$deb" '$2 == deb {print}' SHA256SUMS | sha256sum -c -)
    mkdir "$tmp/seed"
    prefix="./opt/Battlefront Eternal/resources"
    dpkg-deb --fsys-tarfile "$tmp/$deb" | tar -x -C "$tmp/seed" --strip-components=3 \
        "$prefix/host-runtime" "$prefix/tools" "$prefix/toolchain" "$prefix/bfe-tree.json"
    runtime="$tmp/seed/resources/host-runtime"
    [[ -x $runtime/server/bfeserver && -f $runtime/update/egg.js ]] || {
        echo "The published release does not yet include the native server egg updater."; exit 1;
    }
    printf '{"seed":true,"version":"%s","executable":"resources/host-runtime/server/bfeserver"}\n' \
        "$version" > "$tmp/seed/.bfe-install.json"
    mv "$tmp/seed" "$target"
fi
[[ -x $target/resources/host-runtime/server/bfeserver && -f $target/resources/host-runtime/update/egg.js ]] || {
    echo "The installed server version is incomplete. Check the bfe-managed/versions folder."; exit 1;
}
if [[ ! -f bfe-managed/launcher.js ]]; then
    ln -sfn "versions/$version/resources/host-runtime/update/egg.js" bfe-managed/launcher.js
fi
echo "Start the server to check and prepare its game files."
