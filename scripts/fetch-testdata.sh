#!/bin/sh
# Downloads hardware-recorded CPU tests into testdata/.
#
#   scripts/fetch-testdata.sh          the 8088 tests
#   scripts/fetch-testdata.sh 80286    the 80286 tests
#
# The tests come from the SingleStepTests project on GitHub (MIT licensed):
# https://github.com/SingleStepTests/8088 and .../80286.
#
# The 8088 repository is several gigabytes, so this fetches only its curated
# "minimal" core set, which is a few megabytes. The 80286 has no such set,
# and its real-mode tests are about 600 megabytes.
set -eu

suite=${1:-8088}
case "$suite" in
    8088) tests=v3/minimal/core ;;
    80286) tests=v1_real_mode ;;
    *)
        echo "There are tests for the 8088 and the 80286, not for $suite." >&2
        exit 1
        ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
dest="$root/testdata/$suite"

if [ -d "$dest/.git" ]; then
    echo "Updating $dest"
    git -C "$dest" pull --quiet --depth 1
else
    echo "Fetching the $suite tests into $dest"
    mkdir -p "$root/testdata"
    git clone --quiet --depth 1 --filter=blob:none --sparse \
        "https://github.com/SingleStepTests/$suite.git" "$dest"
    git -C "$dest" sparse-checkout set "$tests"
fi

count=$(find "$dest/$tests" -name '*.MOO.gz' | wc -l | tr -d ' ')
echo "Done: $count test files in $dest/$tests"
