%% EXPECT: ok
%% uri_string quote, percent_decode, dissect_query and normalize/2 match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_uri_string_more).
-export([test/0]).

test() ->
    Bad = [{N, run(F), Expected} || {N, F, Expected} <- cases(), run(F) =/= Expected],
    case Bad of
        [] -> io:format("ok~n");
        _ -> io:format("mismatches: ~p~n", [Bad]), erlang:error(mismatch)
    end.

run(F) ->
    try {ok, F()} catch Class:Reason -> {error, tag(Class, Reason)} end.

%% Only the exception class and an atom reason are compared; other reasons collapse to their class.
tag(Class, Reason) when is_atom(Reason) -> {Class, Reason};
tag(Class, {Tag, _}) when is_atom(Tag) -> {Class, Tag};
tag(Class, _) -> Class.

cases() ->
    [{1, fun() -> uri_string:dissect_query("a=1&b=%20x&c&d=1;e=2") end, {ok,[{"a","1"},{"b"," x"},{"c",true},{"d","1;e=2"}]}},
     {2, fun() -> uri_string:dissect_query(<<"a=1&b=%20x+y">>) end, {ok,[{<<"a">>,<<"1">>},{<<"b">>,<<" x y">>}]}},
     {3, fun() -> uri_string:dissect_query("a=1&&b") end, {ok,[{"a","1"},{[],true},{"b",true}]}},
     {4, fun() -> uri_string:dissect_query("a=b=c") end, {ok,[{"a","b=c"}]}},
     {5, fun() -> uri_string:dissect_query("a=%zz") end, {ok,{error,invalid_percent_encoding,"%zz"}}},
     {6, fun() -> uri_string:dissect_query("") end, {ok,[]}},
     {7, fun() -> uri_string:dissect_query(<<"k%C3%A9=v%C3%A9">>) end, {ok,[{<<"k\x{c3}\x{a9}">>,<<"v\x{c3}\x{a9}">>}]}},
     {8, fun() -> uri_string:dissect_query("a=%C3%A9") end, {ok,[{"a","\x{e9}"}]}},
     {9, fun() -> uri_string:percent_decode("a%20b%zz") end, {ok,{error,invalid_percent_encoding,<<"%zz">>}}},
     {10, fun() -> uri_string:percent_decode("a%20b+c") end, {ok,"a b+c"}},
     {11, fun() -> uri_string:percent_decode(<<"%C3%A9">>) end, {ok,<<"\x{c3}\x{a9}">>}},
     {12, fun() -> uri_string:percent_decode("%C3%A9") end, {ok,"\x{e9}"}},
     {13, fun() -> uri_string:percent_decode("%2") end, {ok,"%2"}},
     {14, fun() -> uri_string:percent_decode("") end, {ok,[]}},
     {15, fun() -> uri_string:percent_decode(<<"plain">>) end, {ok,<<"plain">>}},
     {16, fun() -> uri_string:quote("a b/\x{e9}~") end, {ok,"a%20b%2F%C3%A9~"}},
     {17, fun() -> uri_string:quote(<<"a b/", 195, 169>>) end, {ok,<<"a%20b%2F%C3%A9">>}},
     {18, fun() -> uri_string:quote("AZaz09-._~") end, {ok,"AZaz09-._~"}},
     {19, fun() -> uri_string:quote("") end, {ok,[]}},
     {20, fun() -> uri_string:quote("%?#&=+") end, {ok,"%25%3F%23%26%3D%2B"}},
     {21, fun() -> uri_string:normalize("HTTP://EX.com/%7efoo/./a/../b", [return_map]) end, {ok,#{scheme => "http",path => "/~foo/b",host => "ex.com"}}},
     {22, fun() -> uri_string:normalize("HTTP://EX.com/%7efoo", []) end, {ok,"http://ex.com/~foo"}},
     {23, fun() -> uri_string:normalize("http://a/b/../c", [return_map]) end, {ok,#{scheme => "http",path => "/c",host => "a"}}}
    ].
