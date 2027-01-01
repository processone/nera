//! Regression for NERA-408: standalone comments must not cross block keywords.

#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source, syntax_errors};

#[test]
fn comments_stay_before_receive_boundaries() {
    keeps_keyword_comments(
        "receive_message() -> receive\n\
         done -> ok\n\
         %% No message arrived in time.\n\
         after 100 -> timeout\n\
         %% Return the receive result.\n\
         end.\n\
         wait() -> receive % No messages are matched here.\n\
         %% Limit the wait to one second.\n\
         after 1000 -> ok\n\
         end.\n",
        &[
            "done -> ok\n%% No message arrived in time.\nafter",
            "100 -> timeout\n%% Return the receive result.\nend.\nwait() ->",
            "receive % No messages are matched here.\n%% Limit the wait to one second.\nafter",
        ],
    );
}

#[test]
fn comments_stay_before_try_sections_and_nested_end() {
    keeps_keyword_comments(
        "read_value(Input) -> try case Input of\n\
         <<>> -> missing;\n\
         _ -> binary_to_integer(Input)\n\
         %% A nonempty input should be a number.\n\
         \n\
         %% End of the input check.\n\
         end\n\
         %% A malformed value is treated as missing.\n\
         catch % Keep this note on the keyword line.\n\
         error:badarg -> missing\n\
         %% Perform cleanup on success or failure.\n\
         after\n\
         (flush())\n\
         %% Return the value or the fallback.\n\
         end.\n",
        &[
            "_ -> binary_to_integer(Input)\n%% A nonempty input should be a number.\n\n%% End of the input check.\nend",
            "end\n%% A malformed value is treated as missing.\ncatch % Keep this note on the keyword line.",
            "error:badarg -> missing\n%% Perform cleanup on success or failure.\nafter",
            "flush()\n%% Return the value or the fallback.\nend.",
        ],
    );
}

#[test]
fn comments_stay_before_else_and_end_in_maybe() {
    keeps_keyword_comments(
        "lookup(Value) -> maybe\n\
         {ok, Result} ?= Value,\n\
         Result\n\
         %% Supply a default on a failed lookup.\n\
         else\n\
         _ -> missing\n\
         %% Return the lookup result.\n\
         end.\n",
        &[
            "Result\n%% Supply a default on a failed lookup.\nelse",
            "_ -> missing\n%% Return the lookup result.\nend.",
        ],
    );
}

#[test]
fn comments_stay_inside_fun_if_and_begin() {
    keeps_keyword_comments(
        "handler() -> fun(Name) -> if\n\
         is_atom(Name) -> begin\n\
         log(Name), ok\n\
         %% Logging is complete.\n\
         end;\n\
         true -> ignored\n\
         %% Ignore non-atoms.\n\
         end\n\
         %% Return the handler result.\n\
         end.\n",
        &[
            "ok\n%% Logging is complete.\nend;",
            "true -> ignored\n%% Ignore non-atoms.\nend",
            "end\n%% Return the handler result.\nend.",
        ],
    );
}

fn keeps_keyword_comments(source: &str, expected_boundaries: &[&str]) {
    let config = FormatConfig::default();
    let formatted = format_source(source, &config).unwrap();
    assert_ne!(formatted, source, "the formatter must process the function");
    assert!(syntax_errors(&formatted).is_empty(), "{formatted}");
    let lines = formatted
        .lines()
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("\n");
    for &expected in expected_boundaries {
        assert_eq!(
            lines.matches(expected).count(),
            1,
            "missing boundary {expected:?} in:\n{formatted}"
        );
    }
    let comment_lines = |text: &str| {
        text.lines()
            .filter_map(|line| line.split_once('%').map(|(_, comment)| comment.to_owned()))
            .collect::<Vec<_>>()
    };
    assert_eq!(comment_lines(&formatted), comment_lines(source));
    assert_eq!(format_source(&formatted, &config).unwrap(), formatted);
}
