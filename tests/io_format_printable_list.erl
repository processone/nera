%% EXPECT: "hi\n" | ["\t\n",[7]] | {ok,"tab\there"} | io_format_printable_list_ok
%% ~p and ~tp write a list as a double-quoted string when OTP's
%% io_lib:printable_latin1_list/1 accepts it, as OTP 29 does with its default
%% +pc latin1 printable range. Nera printed every list as integers, so "hi\n"
%% read [104,105,10]. Expected values were taken from BEAM, where this module
%% also runs unchanged.
-module(io_format_printable_list).
-export([test/0]).

test() ->
    "\"abc\"" = render("~p", "abc"),
    "\"hi\\n\"" = render("~p", [104, 105, 10]),
    "\"\\t\\n\"" = render("~p", [9, 10]),
    %% The seven control characters a printable list may hold, escaped.
    "\"\\n\\r\\t\\v\\b\\f\\e\"" = render("~p", [10, 13, 9, 11, 8, 12, 27]),
    "\"a\\\"b\\\\c\"" = render("~p", "a\"b\\c"),
    "\"a'b ~n\"" = render("~p", "a'b ~n"),
    [$", 160, 233, 255, $"] = render("~p", [160, 233, 255]),
    "\" !\\\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\\\]^_`abcdefghijklmnopqrstuvwxyz{|}~\"" =
        render("~p", lists:seq(32, 126)),
    %% One code outside the printable Latin-1 set keeps the whole list numeric.
    "[0]" = render("~p", [0]),
    "[7]" = render("~p", [7]),
    "[31]" = render("~p", [31]),
    "[127]" = render("~p", [127]),
    "[128]" = render("~p", [128]),
    "[159]" = render("~p", [159]),
    "[256]" = render("~p", [256]),
    "[8364]" = render("~p", [8364]),
    "[-1]" = render("~p", [-1]),
    "[104,105,7]" = render("~p", [104, 105, 7]),
    "[97,a]" = render("~p", [97, a]),
    "[97,1.0]" = render("~p", [97, 1.0]),
    "[97,100000000000000000000]" = render("~p", [97, 100000000000000000000]),
    "[97|98]" = render("~p", [97 | 98]),
    "[]" = render("~p", ""),
    %% Each nested list is judged on its own.
    "[\"abc\",\"def\"]" = render("~p", ["abc", "def"]),
    "[[],\"a\"]" = render("~p", ["", "a"]),
    "[\"hi\\n\",120]" = render("~p", ["hi\n" | "x"]),
    "{ok,\"line\\n\"}" = render("~p", {ok, "line\n"}),
    "#{\"k\" => \"v\"}" = render("~p", #{"k" => "v"}),
    "[{key,\"val\"}]" = render("~p", [{key, "val"}]),
    %% ~tp uses the same Latin-1 range; ~lp and ~w keep lists numeric.
    "\"hi\\n\"" = render("~tp", "hi\n"),
    "[8364]" = render("~tp", [8364]),
    "[104,105,10]" = render("~lp", "hi\n"),
    "[104,105,10]" = render("~w", "hi\n"),
    io:format("~p | ~p | ~p | io_format_printable_list_ok~n", ["hi\n", ["\t\n", [7]], {ok, "tab\there"}]).

render(Format, Term) -> lists:flatten(io_lib:format(Format, [Term])).
