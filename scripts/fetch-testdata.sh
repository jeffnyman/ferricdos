#!/bin/sh
# Downloads the hardware-recorded 8088 CPU tests into testdata/8088.
#
# The tests come from https://github.com/SingleStepTests/8088 (MIT licensed).
# The whole repository is several gigabytes, so this fetches only the curated
# "minimal" core set, which is a few megabytes.
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
dest="$root/testdata/8088"

if [ -d "$dest/.git" ]; then
    echo "Updating $dest"
    git -C "$dest" pull --quiet --depth 1
else
    echo "Fetching the 8088 tests into $dest"
    mkdir -p "$root/testdata"
    git clone --quiet --depth 1 --filter=blob:none --sparse \
        https://github.com/SingleStepTests/8088.git "$dest"
    git -C "$dest" sparse-checkout set v3/minimal/core
fi

count=$(find "$dest/v3/minimal/core" -name '*.MOO.gz' | wc -l | tr -d ' ')
echo "Done: $count test files in $dest/v3/minimal/core"
