-module(list_prefix_match).
-export([test/0]).

-define(HTTP_START, $H).

%% OTP 29 list-literal ++ patterns keep the unmatched tail, even if it is not a list.
%% EXPECT: list_prefix_match_ok
test() ->
    "bc" = strip_a("abc"),
    no_prefix = strip_a("xbc"),
    tail = strip_a([$a | tail]),
    "cd" = strip_ab("abcd"),
    tail = strip_marker([18446744073709551616 | tail]),
    {ok, value} = strip_empty({ok, value}),
    {"cd", "abcd"} = split_string("abcd"),
    {"body", "HTTP:body"} = split_header("HTTP:body"),
    "line" = strip_tag({line, "# line"}),
    [$t] = one_char_tail("at"),
    line = one_char_tail("abc"),
    [$x] ++ Rest = "xyz",
    "yz" = Rest,
    ["b", ""] = [Suffix || [$a] ++ Suffix <- ["ab", "other", "a"]],
    io:format("list_prefix_match_ok~n"),
    ok.

strip_a([$a] ++ Rest) -> Rest;
strip_a(_) -> no_prefix.

strip_ab([$a, 98] ++ Rest) -> Rest.

strip_marker([18446744073709551616] ++ Rest) -> Rest.

strip_empty([] ++ Value) -> Value.

split_string("ab" ++ Rest = Whole) -> {Rest, Whole}.

split_header([?HTTP_START, $T | "TP"] ++ [$:] ++ Rest = Whole) -> {Rest, Whole}.

strip_tag({line, [$#] ++ " " ++ Rest}) -> Rest.

one_char_tail([$a] ++ (Rest = [_])) -> Rest;
one_char_tail(_) -> line.
