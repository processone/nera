# Poolboy worker pool integration

The check runs the same lifecycle assertions against the unmodified
[Poolboy 1.5.2](https://github.com/devinus/poolboy/tree/29be47db8c2be38b18c908e43a80ebb7b9b6116b)
sources on native Nera and Erlang/OTP. `nera.toml` pins the commit, not a
moving tag. The local worker is named `poolboy_probe_worker` because the
upstream dependency already defines a module named `poolboy_worker`.

## Reproduce the comparison

From the Nera checkout with `erl` and `erlc` installed:

```sh
cargo build --release --locked -p nera-runtime
cargo build --release --locked -p nera
bash tests/integration/poolboy/verify.sh "$PWD/target/release/nera"
```

The script fetches Poolboy once in a disposable directory, builds the native
executable, and compiles the same dependency and fixture sources for BEAM.
Both must exit successfully and print `poolboy lifecycle: all tests passed`.
The script compares their assertion output; OTP's supervisor diagnostic for
the deliberately killed worker goes to stderr. Linux x86-64 and macOS arm64
CI require the comparison when the Poolboy job is selected.

## What the assertions cover

- A named pool starts with two workers; checkout, checkin, and a transaction
  use real workers that answer requests.
- Two base workers and one overflow worker saturate the pool. Another
  nonblocking checkout returns `full`. Returning the overflow worker retires
  it, and its monitor and supervisor entries disappear.
- A borrower exit makes its worker available again. Killing a checked-out
  worker produces a different worker that answers a request.
- A monitored stop exits the pool and all three checked-out workers and
  clears the registered pool name.

For the previously failing build and the exact OTP subset, see the
[compatibility record](../../../COMPATIBILITY.md#poolboy-152-worker-lifecycle).
This is not a run of the full upstream EUnit or QuickCheck suites.
