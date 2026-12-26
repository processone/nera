%% EXPECT: core_bif_re_ok
%% Regression for re:run/2,3, split/2,3, replace/3,4 and compile/1,2 added
%% in NERA-719; every expected value was taken from BEAM's output.
-module(core_bif_re).
-export([test/0]).

test() ->
    [<<"a">>, <<"b">>, <<>>, <<"c">>] = re:split("a b  c", " "),
    ["a", "b", "c"] = re:split(<<"a b c">>, " ", [{return, list}]),
    [<<"a">>, <<"b2c">>] = re:split(<<"a1b2c">>, "[0-9]", [{parts, 2}]),
    [<<"a">>, <<"b">>] = re:split(<<"a,b,,">>, ",", [trim]),
    [<<"a">>, <<",">>, <<"b">>] = re:split(<<"a,b">>, "(,)", []),
    [<<"a">>, <<"b">>, <<"c">>, <<>>] = re:split(<<"abc">>, "", []),
    <<"hell0 world">> = iolist_to_binary(re:replace(<<"hello world">>, "o", "0")),
    <<"hell0 w0rld">> = iolist_to_binary(re:replace(<<"hello world">>, "o", "0", [global])),
    "hell0 w0rld" = re:replace("hello world", "o", "0", [global, {return, list}]),
    <<"he[llll]o world">> = re:replace(<<"hello world">>, "(l+)", "[\\1&]", [{return, binary}]),
    <<"-a-b-c-">> = re:replace(<<"abc">>, "", "-", [global, {return, binary}]),
    {match, [{1, 1}]} = re:run("abc", "b"),
    {match, ["b", "b"]} = re:run("abc", "(b)(x)?", [{capture, all, list}]),
    {match, [<<"b">>]} = re:run("abc", "(?<n>b)", [{capture, [n], binary}]),
    {match, [<<"b">>]} = re:run("abc", "(?<n>b)", [{capture, all_names, binary}]),
    {match, [[{1, 1}], [{3, 1}]]} = re:run("abcb", "b", [global]),
    nomatch = re:run("abc", "x", []),
    {match, ["b"]} = re:run("abc", "B", [caseless, {capture, first, list}]),
    {match, ["a", "a"]} = re:run("abc", "(a)|(b)", [{capture, all, list}]),
    {match, ["b", [], "b"]} = re:run("b", "(a)|(b)", [{capture, all, list}]),
    match = re:run("abc", "b", [{capture, none}]),
    nomatch = re:run("abc", "c", [{offset, 3}]),
    {match, []} = re:run("ab", "a.", [{capture, all_but_first}]),
    {match, [{0, 1}, {1, 1}]} = re:run("ab", "(a)(b)", [{capture, all_but_first, index}]),
    {match, [{1, 1}]} = re:run("aXb", "x", [caseless, {capture, first, index}]),
    {ok, {re_pattern, 2, 0, 0, _}} = re:compile("(a)(?<x>b)"),
    {ok, MP} = re:compile("^[a-z]+$"),
    match = re:run("hello", MP, [{capture, none}]),
    nomatch = re:run("Hello", MP),
    {error, {_, _}} = re:compile("("),
    {match, [{0, 2}]} = re:run(<<"é"/utf8>>, ".", [unicode, {capture, first, index}]),
    {match, [{0, 1}]} = re:run(<<"é"/utf8>>, ".", [{capture, first, index}]),
    {match, [{0, 1}]} = re:run("ab", "a(?=b)", [{capture, first, index}]),
    {match, [{0, 4}]} = re:run("abab", "(ab)\\1", [{capture, first, index}]),
    io:format("core_bif_re_ok~n").
