%% EXPECT: "hi\n" | ["abc",[...]|...] | io_format_depth_printable_list_ok
%% ~P and ~tP write a list as a double-quoted string when OTP's
%% io_lib:printable_latin1_list/1 accepts it and more than one level of depth
%% remains, as OTP 29's io_lib_pretty does. The string is written whole, however
%% little depth remains. Nera wrote these lists as integers, so
%% io:format("~P", ["hi\n", 5]) printed [104,105,10]. Expected values were
%% taken from BEAM, where this module also runs unchanged.
-module(io_format_depth_printable_list).
-export([test/0]).

test() ->
    "\"hi\\n\"" = f("~P", ["hi\n", 5]),
    "\"hi\\n\"|[\"abc\",[...]|...]" = f("~P|~P", ["hi\n", 5, ["abc", "def", "ghi"], 3]),
    %% Depth 1 elides the list; any other depth writes the whole string.
    "..." = f("~P", ["abc", 0]),
    "[...]" = f("~P", ["abc", 1]),
    "\"abc\"" = f("~P", ["abc", 2]),
    "\"abc\"" = f("~P", ["abc", -1]),
    "\"abcdefgh\"" = f("~P", ["abcdefgh", 2]),
    "\"a\\\"b\\\\c\"" = f("~P", ["a\"b\\c", 2]),
    %% Lists that are not printable keep their numeric, depth-limited form.
    "[104,105,7]" = f("~P", [[104, 105, 7], 5]),
    "[104|...]" = f("~P", [[104, 105, 7], 2]),
    "[97|98]" = f("~P", [[97 | 98], 5]),
    "[97,a]" = f("~P", [[97, a], 5]),
    %% Each nested list is judged at the depth it is written at.
    "[[...]]" = f("~P", [["a"], 2]),
    "[\"a\"]" = f("~P", [["a"], 3]),
    "[[],[...]]" = f("~P", [["", "a"], 3]),
    "[\"abc\",\"def\"]" = f("~P", [["abc", "def"], 9]),
    "{ok,[...]}" = f("~P", [{ok, "line\n"}, 3]),
    "{ok,\"line\\n\"}" = f("~P", [{ok, "line\n"}, 4]),
    "{a,[\"b\",{c,...}]}" = f("~P", [{a, ["b", {c, ["d"]}]}, 6]),
    "#{1 => [...]}" = f("~P", [#{1 => "ab"}, 2]),
    "#{1 => \"ab\"}" = f("~P", [#{1 => "ab"}, 3]),
    %% ~tP uses the same Latin-1 range; ~lP and ~W keep lists numeric.
    "\"hi\\n\"" = f("~tP", ["hi\n", 2]),
    "[8364]" = f("~tP", [[8364], 5]),
    "[97,98,99]" = f("~lP", ["abc", 5]),
    "[[97,98],{ok,[99,100]}]" = f("~lP", [["ab", {ok, "cd"}], 9]),
    "[97,98,99]" = f("~W", ["abc", 5]),
    io:format("~P | ~P | io_format_depth_printable_list_ok~n", ["hi\n", 5, ["abc", "def", "ghi"], 3]).

f(Format, Args) -> lists:flatten(io_lib:format(Format, Args)).
