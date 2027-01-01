#[cfg(target_env = "msvc")]
#[path = "../../nera-runtime/tests/support/msvc_metadata.rs"]
mod msvc_test_metadata;

use nera_fmt::{config::FormatConfig, format_source};
use nera_syntax::lexer::Lexer;
use std::{fs, path::Path};

fn format(source: &str) -> String {
    format_source(source, &FormatConfig::default()).unwrap()
}

// Already formatted code must come back unchanged, with every comment on the
// line of the code it follows.
fn assert_unchanged(source: &str) {
    assert_eq!(format(source), source);
}

fn comments(source: &str) -> Vec<String> {
    let lexed = Lexer::lex_all_with_comments(source).unwrap();
    // The formatter strips spaces at line ends, including a comment's.
    let mut texts: Vec<String> = lexed
        .comments
        .into_iter()
        .map(|(text, _)| text.trim_end().to_string())
        .collect();
    texts.sort();
    texts
}

#[test]
fn clause_comments_stay_with_their_clause() {
    // The shape of queue:split/2, whose comments used to trade clauses.
    assert_unchanged(
        "split(N, Q) ->
    if
        N < 1 -> % Lf >= 2
            a(N);
        N > 1 ->
            M = b(N),
            if
                M < 0 -> erlang:error(badarg, [N, Q]);
                true -> % M == 0
                    {Q, {[], []}}
            end;
        true -> % N == Lf
            {f2r(Q), r2f(Q)}
    end;
split(N, Q) -> erlang:error(badarg, [N, Q]).
",
    );
}

#[test]
fn comment_after_a_clause_separator_stays_on_its_clause() {
    assert_unchanged(
        "counter(N) ->
    receive
        {From, tick} ->
            From ! {self(), N}, %% (3)
            counter(N); %% (4)
        stop -> true
    end.
",
    );
}

// A comment after a comma in a guard describes the test before it. It used to
// wait for the next line break, inside a later test's call, and a second
// format then moved that call's layout again.
#[test]
fn comment_after_a_guard_comma_stays_on_its_test() {
    let expected = "f(T)
    when element(1, T) =:= 1, %% why
         element(2, T) =:= 2 -> ok.
";
    assert_eq!(
        format(
            "f(T) when element(1, T) =:= 1, %% why
       element(2, T) =:= 2 ->
    ok.
",
        ),
        expected,
    );
    assert_unchanged(expected);
}

#[test]
fn guard_comments_keep_their_lines_between_alternatives() {
    assert_unchanged(
        "kind(X)
    when is_integer(X), X > 0; % positive integers
         %% floats count when they are whole
         is_float(X), X == trunc(X) -> number.
",
    );
}

#[test]
fn comment_after_when_stays_before_the_first_test() {
    assert_unchanged(
        "handle(Msg, State)
    when % only while connected
         State =:= connected -> send(Msg).
",
    );
}

fn assert_comment_between_parameters(source: &str, before: &str, comment: &str, after: &str) {
    let output = format(source);
    let lines: Vec<_> = output.lines().map(str::trim).collect();
    assert!(
        lines.windows(3).any(|lines| lines[0].ends_with(before)
            && lines[1] == comment
            && lines[2].starts_with(after)),
        "expected {comment} on its own line between {before} and {after}:\n{output}"
    );
    assert_unchanged(&output);
}

// A standalone comment between clause parameters describes the head, not
// the guard or body that happens to be formatted next.
#[test]
fn standalone_comment_between_function_parameters_stays_in_the_head() {
    assert_comment_between_parameters(
        "params(A,
       %% B is optional
       B) -> {A, B}.\n",
        "A,",
        "%% B is optional",
        "B",
    );
}

#[test]
fn standalone_comment_between_anonymous_fun_parameters_stays_in_the_head() {
    assert_comment_between_parameters(
        "pair_builder() ->
    fun(Key,
        %% Value comes from the cache
        Value) -> {Key, Value} end.\n",
        "Key,",
        "%% Value comes from the cache",
        "Value",
    );
}

#[test]
fn standalone_comment_between_named_fun_parameters_stays_in_the_head() {
    assert_comment_between_parameters(
        "counter() ->
    fun Step(Total, 0) -> Total;
        Step(Total,
             %% Steps remaining
             Left) when Left > 0 -> Step(Total + 1, Left - 1)
    end.\n",
        "Total,",
        "%% Steps remaining",
        "Left",
    );
}

#[test]
fn every_element_keeps_its_comment() {
    assert_unchanged(
        "f() ->
    [
        1, % one
        2, % two
        3 % three
    ].
",
    );
}

// A comment between a list's last element and its closing bracket describes
// that list, so it stays before the bracket instead of moving into later code.
#[test]
fn comment_after_the_last_element_stays_in_the_list() {
    assert_eq!(
        format(
            "cases() ->
    run([{integer, 1},
         {byte_list, [1, 2]}
         %% Add new cases above this line.
        ], {timeout, 5000}).
",
        ),
        "cases() ->
    run(
        [
            {integer, 1},
            {byte_list, [1, 2]}
            %% Add new cases above this line.
        ],
        {timeout, 5000}
    ).
",
    );
}

#[test]
fn comment_on_the_last_element_stays_before_the_bracket() {
    assert_unchanged(
        "modes() ->
    [
        read,
        write % append is not supported
    ].
",
    );
}

#[test]
fn comment_before_a_list_expression_tail_stays_before_the_bar() {
    let expected = "expr_tail(A, T) ->
    [
        A
        %% the rest
        | T
    ].
";
    assert_eq!(
        format(
            "expr_tail(A, T) ->
    [A
     %% the rest
     | T].
",
        ),
        expected,
    );
    assert_unchanged(expected);
}

#[test]
fn comment_before_an_explicit_list_tail_keeps_the_bar() {
    assert_unchanged(
        "add_header(Header, Value) ->
    [
        Header
        %% | starts the optional fields
        | [Value]
    ].

finish(Marker) ->
    [
        Marker
        %% End of the current frame
        | []
    ].
",
    );
}

#[test]
fn comment_in_an_empty_list_stays_in_it() {
    assert_unchanged(
        "pending() ->
    [
        %% Nothing is pending yet.
    ].
",
    );
}

// A comment between the elements of a list or tuple pattern describes that
// pattern, so it stays in it instead of moving into the clause body.
#[test]
fn comment_between_list_pattern_elements_stays_in_the_pattern() {
    assert_eq!(
        format(
            "route([<<\"api\">>, % versioned API
       %% the version segment
       Version | Rest], Req) ->
    dispatch(Version, Rest, Req).
",
        ),
        "route(
    [
        <<\"api\">>, % versioned API
        %% the version segment
        Version | Rest
    ],
    Req
) -> dispatch(Version, Rest, Req).
",
    );
}

#[test]
fn comment_before_a_list_pattern_tail_stays_before_the_bar() {
    assert_unchanged(
        "parse_args(
    [
        Command
        %% options follow the command
        | Options
    ]
) -> {Command, Options}.
",
    );
}

#[test]
fn comment_between_tuple_pattern_elements_stays_in_the_pattern() {
    assert_unchanged(
        "status(Reply) ->
    case Reply of
        {
            ok,
            %% the body is already decoded
            Body
        } -> Body;
        {error, Reason} -> erlang:error(Reason)
    end.
",
    );
}

#[test]
fn comment_after_the_last_pattern_element_stays_before_the_bracket() {
    assert_unchanged(
        "header(
    [
        Version,
        Flags
        %% no payload in a header-only frame
    ]
) -> {Version, Flags}.
",
    );
}

// A comment after a list comprehension's last qualifier describes the
// qualifiers, so it stays before the closing bracket instead of moving after
// the form.
#[test]
fn comment_after_the_last_qualifier_stays_in_the_comprehension() {
    assert_eq!(
        format(
            "active_users(Users) ->
    [Name || #{name := Name, active := true} <- Users
     %% suspended accounts are filtered by the caller
    ].
",
        ),
        "active_users(Users) ->
    [Name ||
        #{name := Name, active := true} <- Users
        %% suspended accounts are filtered by the caller
    ].
",
    );
}

#[test]
fn comment_on_the_last_qualifier_stays_before_the_bracket() {
    assert_unchanged(
        "evens(L) ->
    [X ||
        X <- L,
        X rem 2 =:= 0 % zero counts as even
    ].
",
    );
}

#[test]
fn commented_binary_keeps_its_lines() {
    assert_unchanged(
        "packet() ->
    <<
        %% IPv4 header (20 bytes)
        69, 0, 0, 60, %% ver=4, ihl=5, len=60
        28, 70, 64, 0, %% id, flags=DF, frag=0
        %% TCP header (20 bytes)
        192, 1, 0, 80 %% src_port=49153, dst_port=80
    >>.
",
    );
}

#[test]
fn comments_stay_after_block_keywords() {
    assert_unchanged(
        "a(X) -> % after arrow
    try % after try
        X
    of % after of
        1 -> one; % clause one
        _ -> % other
            other
    catch % after catch
        error:_ -> err % caught
    after % after after
        ok % done
    end,
    case X of % after case
        1 ->
            foo(a, % first arg
                b); % second arg
        2 ->
            [Y ||
                Y <- [1], % generator
                Y > 0] % filter
    end,
    receive % waiting
        z -> ok % zed
    after
        10 -> % timer
            ok
    end.
",
    );
}

#[test]
fn attributes_keep_comments_between_their_tokens() {
    assert_unchanged(
        "-export([a/0, % first export
         b/0]). % second export
-record(r, {x, % field x
            y = 1 % field y
           }).
-type t() :: a | % alternative a
             b.
",
    );
}

#[test]
fn comment_holding_a_dot_stays_after_its_form() {
    assert_unchanged("-define(X, 1). % see section 4.2. Do not change.\n");
}

#[test]
fn repository_sources_keep_comments_and_format_stably() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "demo/serverless/handler.erl",
        "erlang/stdlib/queue.erl",
        "erlang/stdlib/rand.erl",
        "examples/jaerlang2/counter3.erl",
        "examples/jaerlang2/multi_server.erl",
        "examples/jaerlang2/socket_examples.erl",
        "examples/jaerlang2/wordcount.erl",
    ] {
        let source = fs::read_to_string(root.join(file)).unwrap();
        let formatted = format(&source);
        assert_eq!(
            format(&formatted),
            formatted,
            "{file}: a second format changed it"
        );
        assert_eq!(
            comments(&formatted),
            comments(&source),
            "{file}: comments changed"
        );
    }
}
