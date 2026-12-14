#!/usr/bin/env bash
set -euo pipefail

nera=${1:?usage: bash verify.sh /absolute/path/to/nera}
cd "$(dirname "$0")"
work=$(mktemp -d "${TMPDIR:-/tmp}/nera-poolboy-XXXXXX")
trap 'rm -rf "$work"' EXIT
cp -R nera.toml src "$work/"
cd "$work"
"$nera" deps get
"$nera" build -o poolboy_test
./poolboy_test | tee native.log
grep -qFx 'poolboy lifecycle: all tests passed' native.log

erlc -o . .nera/deps/poolboy/src/*.erl src/*.erl
erl +S 1 -noshell -pa . \
    -kernel logger '[{handler,default,logger_std_h,#{config => #{type => standard_error}}}]' \
    -eval 'ok = poolboy_test:test(), halt().' | tee otp.log
diff -u otp.log native.log
