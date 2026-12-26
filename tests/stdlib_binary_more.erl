%% EXPECT: ok
%% binary matches, replace, join and friends, split_binary, phash, mime_decode and math:log2 match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_binary_more).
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
    [{1, fun() -> binary:compile_pattern(<<>>) end, {error,{error,badarg}}},
     {2, fun() -> binary:compile_pattern(foo) end, {error,{error,badarg}}},
     {3, fun() -> binary:matches(<<"abcabcab">>, [<<"ab">>, <<"bc">>]) end, {ok,[{0,2},{3,2},{6,2}]}},
     {4, fun() -> binary:matches(<<"aaaa">>, <<"aa">>) end, {ok,[{0,2},{2,2}]}},
     {5, fun() -> binary:matches(<<"abcabc">>, <<"bc">>, [{scope, {2, 4}}]) end, {ok,[{4,2}]}},
     {6, fun() -> binary:matches(<<"abc">>, <<"x">>) end, {ok,[]}},
     {7, fun() -> binary:matches(<<>>, <<"x">>) end, {ok,[]}},
     {8, fun() -> binary:matches(<<"abc">>, <<>>) end, {error,{error,badarg}}},
     {9, fun() -> binary:matches(<<"abcabc">>, binary:compile_pattern(<<"c">>)) end, {ok,[{2,1},{5,1}]}},
     {10, fun() -> binary:matches(<<"abcabc">>, binary:compile_pattern([<<"a">>, <<"c">>])) end, {ok,[{0,1},{2,1},{3,1},{5,1}]}},
     {11, fun() -> binary:replace(<<"abcabc">>, <<"b">>, <<"X">>) end, {ok,<<"aXcabc">>}},
     {12, fun() -> binary:replace(<<"abcabc">>, <<"b">>, <<"X">>, [global]) end, {ok,<<"aXcaXc">>}},
     {13, fun() -> binary:replace(<<"abcabc">>, [<<"b">>, <<"c">>], <<"[]">>, [global, {insert_replaced, 1}]) end, {ok,<<"a[b][c]a[b][c]">>}},
     {14, fun() -> binary:replace(<<"abcabc">>, <<"b">>, fun(M) -> <<"<", M/binary, ">">> end, [global]) end, {ok,<<"a<b>ca<b>c">>}},
     {15, fun() -> binary:replace(<<"abcabc">>, <<"b">>, <<"X">>, [{scope, {2, 4}}, global]) end, {ok,<<"abcaXc">>}},
     {16, fun() -> binary:replace(<<"abcabc">>, <<"b">>, <<"Y">>, [{insert_replaced, [0, 1]}]) end, {ok,<<"abYbcabc">>}},
     {17, fun() -> binary:replace(<<"abc">>, <<"x">>, <<"Y">>) end, {ok,<<"abc">>}},
     {18, fun() -> binary:replace(<<"abc">>, <<"abc">>, <<>>, [global]) end, {ok,<<>>}},
     {19, fun() -> binary:replace(<<"aaa">>, <<"aa">>, <<"b">>, [global]) end, {ok,<<"ba">>}},
     {20, fun() -> binary:encode_unsigned(0) end, {ok,<<0>>}},
     {21, fun() -> binary:encode_unsigned(258) end, {ok,<<1,2>>}},
     {22, fun() -> binary:encode_unsigned(1 bsl 70) end, {ok,<<64,0,0,0,0,0,0,0,0>>}},
     {23, fun() -> binary:encode_unsigned(255) end, {ok,<<"\x{ff}">>}},
     {24, fun() -> binary:encode_unsigned(-1) end, {error,{error,badarg}}},
     {25, fun() -> binary:encode_hex(<<255, 1>>, uppercase) end, {ok,<<"FF01">>}},
     {26, fun() -> binary:encode_hex(<<255, 1>>, lowercase) end, {ok,<<"ff01">>}},
     {27, fun() -> binary:encode_hex(<<>>, lowercase) end, {ok,<<>>}},
     {28, fun() -> binary:join([<<"a">>, <<"b">>], <<",">>) end, {ok,<<"a,b">>}},
     {29, fun() -> binary:join([], <<",">>) end, {ok,<<>>}},
     {30, fun() -> binary:join([<<"a">>], <<",">>) end, {ok,<<"a">>}},
     {31, fun() -> binary:join([<<"a">>, <<"b">>, <<"c">>], <<", ">>) end, {ok,<<"a, b, c">>}},
     {32, fun() -> binary:list_to_bin([1, <<2>>, [3]]) end, {ok,<<1,2,3>>}},
     {33, fun() -> binary:list_to_bin([]) end, {ok,<<>>}},
     {34, fun() -> binary:longest_common_suffix([<<"xabc">>, <<"yybc">>]) end, {ok,2}},
     {35, fun() -> binary:longest_common_suffix([<<"abc">>, <<"abc">>]) end, {ok,3}},
     {36, fun() -> binary:longest_common_suffix([<<"a">>, <<"b">>]) end, {ok,0}},
     {37, fun() -> binary:longest_common_suffix([<<"abc">>]) end, {ok,3}},
     {38, fun() -> binary:part(<<"abcdef">>, {1, 3}) end, {ok,<<"bcd">>}},
     {39, fun() -> binary:part(<<"abcdef">>, {4, -2}) end, {ok,<<"cd">>}},
     {40, fun() -> binary:part(<<"abc">>, {1, 9}) end, {error,{error,badarg}}},
     {41, fun() -> binary:part(<<"abc">>, {0, 0}) end, {ok,<<>>}},
     {42, fun() -> binary:part(<<"abc">>, foo) end, {error,{error,badarg}}},
     {43, fun() -> split_binary(<<1, 2, 3>>, 1) end, {ok,{<<1>>,<<2,3>>}}},
     {44, fun() -> split_binary(<<1, 2, 3>>, 0) end, {ok,{<<>>,<<1,2,3>>}}},
     {45, fun() -> split_binary(<<1, 2, 3>>, 3) end, {ok,{<<1,2,3>>,<<>>}}},
     {46, fun() -> split_binary(<<1, 2, 3>>, 4) end, {error,{error,badarg}}},
     {47, fun() -> split_binary(<<1, 2, 3>>, -1) end, {error,{error,badarg}}},
     {48, fun() -> split_binary(<<>>, 0) end, {ok,{<<>>,<<>>}}},
     {49, fun() -> erlang:phash(foo, 1) end, {ok,1}},
     {50, fun() -> begin H = erlang:phash({a, [1, 2]}, 100), H >= 1 andalso H =< 100 end end, {ok,true}},
     {51, fun() -> erlang:phash({a, 1}, 7) =:= erlang:phash({a, 1}, 7) end, {ok,true}},
     {52, fun() -> erlang:phash(a, 0) end, {error,{error,badarg}}},
     {53, fun() -> base64:mime_decode(<<"Zm9v\r\nYmFy">>) end, {ok,<<"foobar">>}},
     {54, fun() -> base64:mime_decode("Zm9v!!Ym Fy") end, {ok,<<"foobar">>}},
     {55, fun() -> base64:mime_decode(<<"Zg">>) end, {error,{error,missing_padding}}},
     {56, fun() -> base64:mime_decode(<<"Zm9vYg=">>) end, {ok,<<"foob">>}},
     {57, fun() -> base64:mime_decode(<<"Zg==">>) end, {ok,<<"f">>}},
     {58, fun() -> base64:mime_decode(<<>>) end, {ok,<<>>}},
     {59, fun() -> base64:mime_decode(<<"Zm9vYmE=">>) end, {ok,<<"fooba">>}},
     {60, fun() -> base64:mime_decode(<<"Zm9vYmFy">>) end, {ok,<<"foobar">>}},
     {61, fun() -> base64:mime_decode(<<"Z">>) end, {error,{error,function_clause}}},
     {62, fun() -> math:log2(8) end, {ok,3.0}},
     {63, fun() -> math:log2(1) end, {ok,0.0}},
     {64, fun() -> math:log2(1024.0) end, {ok,10.0}},
     {65, fun() -> math:log2(0.5) end, {ok,-1.0}},
     {66, fun() -> math:log2(0) end, {error,{error,badarith}}},
     {67, fun() -> math:log2(-1) end, {error,{error,badarith}}},
     {68, fun() -> math:log2(foo) end, {error,{error,badarg}}}
    ].
