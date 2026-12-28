#!/usr/bin/env bash
set -euo pipefail

nera=${1:?usage: bash verify.sh /absolute/path/to/nera}
fixture=$(cd "$(dirname "$0")" && pwd)
corpus=${NERA_OTP_CORPUS:-"$fixture/../../../scripts/otp-coverage/corpus.txt"}
work=$(mktemp -d "${TMPDIR:-/tmp}/nera-cowboy-XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/deps" "$work/beam"

for name in cowboy ranch cowlib; do
    rev=$(awk -v repo="ninenines/$name" '$1 == repo {print $2}' "$corpus")
    [[ "$rev" =~ ^[0-9a-f]{40}$ ]] || { echo "Missing or ambiguous corpus pin for $name" >&2; exit 1; }
    git clone --quiet "https://github.com/ninenines/$name.git" "$work/deps/$name"
    git -C "$work/deps/$name" checkout --quiet --detach "$rev"
    test "$(git -C "$work/deps/$name" rev-parse HEAD)" = "$rev"
done
cp -R "$fixture/src" "$fixture/nera.toml" "$work/"
cd "$work"
"$nera" build --src src --deps-dir deps -o cowboy_hello
printf 'Native executable: %s bytes\n' "$(wc -c < cowboy_hello | tr -d ' ')"
python3 "$fixture/compare.py" ./cowboy_hello | tee native.log

export ERL_LIBS="$work/deps"
for name in cowlib ranch cowboy; do
    erlc -W0 -I "$work/deps/$name/include" -o "$work/beam" "$work/deps/$name"/src/*.erl
    cp "$work/deps/$name/ebin/$name.app" "$work/beam/"
done
erlc -o "$work/beam" src/*.erl
python3 "$fixture/compare.py" erl +S 4 -noshell -pa "$work/beam" -eval 'hello:start().' | tee beam.log
grep -E '^(100 sequential|unknown path|20 concurrent|stop returned)' native.log > native-results.log
grep -E '^(100 sequential|unknown path|20 concurrent|stop returned)' beam.log > beam-results.log
test "$(wc -l < native-results.log | tr -d ' ')" = 4
test "$(wc -l < beam-results.log | tr -d ' ')" = 4
diff -u beam-results.log native-results.log
