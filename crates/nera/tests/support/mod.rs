use std::process::Command;

pub fn plain_nera() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nera"));
    // These fixtures assert on diagnostic text and spans, not terminal styling.
    command.env("NO_COLOR", "1");
    command
}
