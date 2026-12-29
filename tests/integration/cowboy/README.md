# Cowboy plain-HTTP hello integration

This scoped comparison uses unmodified Cowboy 2.23.0, Ranch 2.5.0 and Cowlib
2.24.0 at the pins in `scripts/otp-coverage/corpus.txt`. It fetches each source
outside the checkout and builds the same `hello` handler on native Nera and
Erlang/OTP. `defer_undefined` permits calls outside the exercised plain-HTTP
path to remain unresolved; the test does not claim that those calls work.

## Run

With Git, Python 3, Erlang/OTP (`erl` and `erlc`), and a native linker:

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
bash tests/integration/cowboy/verify.sh "$PWD/target/release/nera"
```

The script uses a disposable directory, fetches and verifies each pinned Git
revision, builds with `--src` and `--deps-dir`, and removes its files on exit.
This comparison is not yet a CI job. It prints the native executable size and
one elapsed startup-to-ready sample per engine; neither is a benchmark. It requires a loopback TCP interface. A
separate ephemeral control socket signals shutdown and confirms that the
process is still alive while client socket closure is checked.

Both engines must return the exact 200 body for 100 sequential requests on one
connection, return 404 for an unknown path, serve 20 simultaneous connected
clients, and return `ok` from `cowboy:stop_listener/1`. All 21 established
keep-alive connections must reach EOF and new connections must be refused after
stop. The same assertions run independently on each engine. The fixture
explicitly halts each VM after those checks; it does not measure application
shutdown.

This is not a full Cowboy or Ranch suite, a TLS, HTTP/2 or WebSocket test, a
load or resilience test, or a qualification of other platforms. See the
[compatibility record](../../../COMPATIBILITY.md#cowboy-plain-http-hello--2026-12-28)
for the observed result.
