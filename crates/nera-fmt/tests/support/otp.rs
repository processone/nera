//! OTP's `erl_scan` + `erl_parse` as a second opinion on what code means,
//! reached through one long-running `escript` so a shrinking proptest does
//! not pay a VM start per case.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Mutex, OnceLock};

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Same,
    /// OTP cannot parse the input, so there is nothing to compare.
    InputRejected,
    OutputRejected,
    TreeDiffers,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

/// A usable helper, or `None` (with a notice on stderr) when `erl` is absent.
/// `NERA_FMT_REQUIRE_OTP=1` turns absence into a failure, as CI sets it.
fn helper() -> Option<&'static Mutex<Helper>> {
    static HELPER: OnceLock<Option<Mutex<Helper>>> = OnceLock::new();
    HELPER
        .get_or_init(|| {
            let script = concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/support/otp_oracle.escript"
            );
            match Command::new("escript")
                .arg(script)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
            {
                Ok(mut child) => {
                    let stdin = child.stdin.take().unwrap();
                    let stdout = BufReader::new(child.stdout.take().unwrap());
                    Some(Mutex::new(Helper {
                        child,
                        stdin,
                        stdout,
                    }))
                }
                Err(e) => {
                    if std::env::var_os("NERA_FMT_REQUIRE_OTP").is_some() {
                        panic!("NERA_FMT_REQUIRE_OTP is set but escript cannot start: {e}");
                    }
                    eprintln!("NOTICE: escript not found ({e}); skipping the OTP parser checks");
                    None
                }
            }
        })
        .as_ref()
}

pub fn available() -> bool {
    helper().is_some()
}

/// Ask OTP whether `input` and `output` (both whole modules) parse to the
/// same forms once annotations are cleared. `None` when OTP is not installed.
pub fn compare(input: &str, output: &str) -> Option<Verdict> {
    let mut h = helper()?.lock().unwrap();
    writeln!(h.stdin, "{} {}", hex(input), hex(output)).expect("write to OTP helper");
    h.stdin.flush().unwrap();
    let mut line = String::new();
    h.stdout.read_line(&mut line).expect("read from OTP helper");
    Some(match line.trim() {
        "same" => Verdict::Same,
        "input_bad" => Verdict::InputRejected,
        "output_bad" => Verdict::OutputRejected,
        "differs" => Verdict::TreeDiffers,
        other => panic!("unexpected OTP helper answer {other:?}"),
    })
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}
