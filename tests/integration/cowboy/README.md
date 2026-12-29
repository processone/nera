# Cowboy plain-HTTP and HTTPS hello integration

This scoped comparison uses unmodified Cowboy 2.23.0, Ranch 2.5.0 and Cowlib
2.24.0 at the pins in `scripts/otp-coverage/corpus.txt`. It fetches each source
outside the checkout and builds the same `hello` handler on native Nera and
Erlang/OTP. The handler is served by two listeners at once:
`cowboy:start_clear/3` for plain HTTP and `cowboy:start_tls/3` for HTTPS, with
the test certificate and key from [`tests/ssl_fixtures`](../../ssl_fixtures).
`defer_undefined` permits calls outside the exercised paths to remain
unresolved; the test does not claim that those calls work.

## Run

With Git, Python 3, Erlang/OTP (`erl`, `erlc` and `escript`), and a native
linker:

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

On each listener, both engines must return the exact 200 body for 100
sequential requests on one connection, return 404 for an unknown path and
serve 20 simultaneous connected clients. Both `cowboy:stop_listener/1` calls
must return `ok`. All 42 established keep-alive connections must reach EOF and
new connections to either port must be refused after stop. The same assertions
run independently on each engine. The fixture explicitly halts each VM after
those checks; it does not measure application shutdown.

Both listeners set Cowboy's `request_timeout` to 60 seconds, above the run's
length. With the 5-second default, idle keep-alive connections could close on
their own before or during the stop, and the closure check would pass without
the stop. The stop itself can wait on Cowboy's 1-second `linger_timeout` for
each connection supervisor that holds an idle client, one supervisor after
another; the script prints how long it took and allows 60 seconds.

The HTTPS clients check the server certificate against the test CA and its
`127.0.0.1` address entry. The keep-alive connection offers ALPN `http/1.1`
and must have it selected; the 20 concurrent clients offer no ALPN and must
have none selected, so Cowboy takes its fallback to HTTP/1.1. Python reports
the TLS version its own TLS library negotiated, which can be TLS 1.2 only
(macOS's system Python links LibreSSL 2.8). So that both versions the server
offers are covered, [`tls_get.escript`](tls_get.escript) also sends one request
at exactly TLS 1.2 and one at exactly TLS 1.3 with Erlang/OTP's `ssl` client,
which must report that version and ALPN `http/1.1`.

This is not a full Cowboy or Ranch suite, an HTTP/2, WebSocket or
client-certificate test, a production TLS qualification, a load or resilience
test, or a qualification of other platforms. See the
[compatibility record](../../../COMPATIBILITY.md#cowboy-plain-http-and-https-hello--2026-12-29)
for the observed result.
