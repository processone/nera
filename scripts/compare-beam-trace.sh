#!/bin/sh
# Compare a lifecycle test's trace natively and on BEAM.
#
# usage: scripts/compare-beam-trace.sh TEST_NAME [NERA_BINARY]
#
# Builds tests/TEST_NAME.erl with the working tree's erlang/stdlib/, runs it
# natively, compiles and runs the same module with erlc and erl, and diffs the
# trace lines. A trace line is "tag: value" printed with io:format, or the
# final TEST_NAME_ok marker; process ids are masked. Needs erl and erlc on PATH.
set -eu
name=${1:?usage: compare-beam-trace.sh TEST_NAME [NERA_BINARY]}
root=$(cd "$(dirname "$0")/.." && pwd)
nera=${2:-$root/target/release/nera}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

extra=$(sed -n 's/^%% MODULES: *//p' "$root/tests/$name.erl" | head -1 |
        sed "s|\([^ ]*\)|$root/tests/\1|g")
# shellcheck disable=SC2086
"$nera" build --no-warnings --no-stdlib "$root"/erlang/stdlib/*.erl \
    "$root/tests/$name.erl" $extra -e "$name:test" -o "$work/native" >/dev/null
"$work/native" >"$work/native.raw" 2>&1 || true

mkdir "$work/beam"
erlc -o "$work/beam" "$root/tests/$name.erl" $extra >/dev/null 2>&1 || true
erl -noshell -pa "$work/beam" -eval "$name:test(), halt()." >"$work/beam.raw" 2>&1 || true

trace() {
    sed -E 's/<[0-9]+\.[0-9]+\.[0-9]+>/<pid>/g' "$1" | grep -E '^[a-z_0-9]+: |_ok$' || true
}
trace "$work/native.raw" >"$work/native.txt"
trace "$work/beam.raw" >"$work/beam.txt"
if [ ! -s "$work/beam.txt" ]; then
    echo "no trace from BEAM" >&2
    exit 2
fi
diff -u "$work/beam.txt" "$work/native.txt" && echo "$name: native trace matches BEAM"
