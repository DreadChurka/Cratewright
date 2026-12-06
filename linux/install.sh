#!/usr/bin/env bash
set -eu
cd -- "$(dirname -- "$0")/.."
data_dir=${XDG_DATA_HOME:-"$HOME/.local/share"}
bin_dir="$HOME/.local/bin"
cargo build --locked --target-dir target
install -d "$bin_dir" "$data_dir/applications"
# Rename the new executable into place so running windows can finish normally.
staged=$(mktemp "$bin_dir/.cratewright.XXXXXX")
trap 'rm -f -- "$staged"' EXIT
install -s -m 755 target/debug/cratewright "$staged"
mv -f -- "$staged" "$bin_dir/cratewright"
install -Dm644 assets/brand/icon.png "$data_dir/icons/hicolor/256x256/apps/cratewright.png"
desktop-file-install --dir="$data_dir/applications" --set-key=Exec --set-value="\"$bin_dir/cratewright\" --welcome" linux/cratewright.desktop
touch "$data_dir/icons/hicolor"
update-desktop-database "$data_dir/applications"
