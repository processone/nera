%% EXPECT: ok
%% io_lib write, print, fread, scan_format, build_text and printable checks match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_io_lib_more).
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
    [{1, fun() -> lists:flatten(io_lib:format("~p-~s", [foo, "bar"], [])) end, {ok,"foo-bar"}},
     {2, fun() -> io_lib:nl() end, {ok,"\n"}},
     {3, fun() -> lists:flatten(io_lib:write({a, 1, "s", [1,2]})) end, {ok,"{a,1,[115],[1,2]}"}},
     {4, fun() -> lists:flatten(io_lib:write([1,2,3,4,5,6], 3)) end, {ok,"[1,2|...]"}},
     {5, fun() -> lists:flatten(io_lib:write(foo, -1)) end, {ok,"foo"}},
     {6, fun() -> lists:flatten(io_lib:print({a, [1,2]})) end, {ok,"{a,[1,2]}"}},
     {7, fun() -> lists:flatten(io_lib:print([1,2,3,4,5,6], 1, 80, 3)) end, {ok,"[1,2|...]"}},
     {8, fun() -> lists:flatten(io_lib:print(foo, 1, 80, -1)) end, {ok,"foo"}},
     {9, fun() -> io_lib:deep_char_list([$a, [$b, [$c]], []]) end, {ok,true}},
     {10, fun() -> io_lib:deep_char_list([$a, foo]) end, {ok,false}},
     {11, fun() -> io_lib:deep_char_list([$a | b]) end, {ok,false}},
     {12, fun() -> io_lib:deep_char_list(abc) end, {ok,false}},
     {13, fun() -> io_lib:deep_char_list([]) end, {ok,true}},
     {14, fun() -> io_lib:deep_char_list([1114112]) end, {ok,false}},
     {15, fun() -> io_lib:printable_list("hello\n") end, {ok,true}},
     {16, fun() -> io_lib:printable_list([7]) end, {ok,false}},
     {17, fun() -> io_lib:printable_list([200]) end, {ok,true}},
     {18, fun() -> io_lib:printable_list([300]) end, {ok,false}},
     {19, fun() -> io_lib:printable_list([]) end, {ok,true}},
     {20, fun() -> io_lib:printable_list(foo) end, {ok,false}},
     {21, fun() -> io_lib:printable_latin1_list([$a, 160, 255, $\t]) end, {ok,true}},
     {22, fun() -> io_lib:printable_latin1_list([256]) end, {ok,false}},
     {23, fun() -> io_lib:printable_latin1_list([127]) end, {ok,false}},
     {24, fun() -> io_lib:printable_unicode_list([$a, 300, 16#1F600, $\n]) end, {ok,true}},
     {25, fun() -> io_lib:printable_unicode_list([7]) end, {ok,false}},
     {26, fun() -> io_lib:printable_unicode_list([16#D800]) end, {ok,false}},
     {27, fun() -> io_lib:printable_unicode_list([16#10FFFF + 1]) end, {ok,false}},
     {28, fun() -> io_lib:fread("~d ~f ~s", "12 3.5 abc rest") end, {ok,{ok,[12,3.5,"abc"]," rest"}}},
     {29, fun() -> io_lib:fread("~d", "  -42xyz") end, {ok,{ok,[-42],"xyz"}}},
     {30, fun() -> io_lib:fread("~d,~d", "1,2") end, {ok,{ok,[1,2],[]}}},
     {31, fun() -> io_lib:fread("~a ~c", "atom z") end, {ok,{ok,[atom,"z"],[]}}},
     {32, fun() -> io_lib:fread("~d", "abc") end, {ok,{error,{fread,integer}}}},
     {33, fun() -> io_lib:fread("~s", "word  more") end, {ok,{ok,["word"],"  more"}}},
     {34, fun() -> io_lib:fread("~f", "7") end, {ok,{error,{fread,float}}}},
     {35, fun() -> lists:flatten(io_lib:build_text(io_lib:scan_format("a~10.3ts ~w", ["x", foo]))) end, {ok,"a       x   foo"}},
     {36, fun() -> lists:flatten(io_lib:build_text(io_lib:scan_format("~-8s|~8s|", ["ab", "cd"]))) end, {ok,"ab      |      cd|"}},
     {37, fun() -> lists:flatten(io_lib:build_text(io_lib:scan_format("~*.*f ~~ ~n", [8, 2, 3.14159]))) end, {ok,"    3.14 ~ \n"}},
     {38, fun() -> lists:flatten(io_lib:build_text(io_lib:scan_format("~.5.0w", [42]))) end, {ok,"00042"}},
     {39, fun() -> lists:flatten(io_lib:build_text(io_lib:scan_format("no directives", []))) end, {ok,"no directives"}},
     {40, fun() -> [maps:get(control_char, M) || M <- io_lib:scan_format("a~10.3ts ~w~~~n~*.*f", ["x", foo, 5, 2, 1.5]), is_map(M)] end, {ok,"sw~nf"}},
     {41, fun() -> [maps:get(width, M) || M <- io_lib:scan_format("a~10.3ts ~w~~~n~*.*f", ["x", foo, 5, 2, 1.5]), is_map(M)] end, {ok,[10,none,none,none,5]}},
     {42, fun() -> [maps:get(precision, M) || M <- io_lib:scan_format("a~10.3ts ~w~~~n~*.*f", ["x", foo, 5, 2, 1.5]), is_map(M)] end, {ok,[3,none,none,none,2]}},
     {43, fun() -> [maps:get(args, M) || M <- io_lib:scan_format("a~10.3ts ~w~~~n~*.*f", ["x", foo, 5, 2, 1.5]), is_map(M)] end, {ok,[["x"],[foo],[],[],[1.5]]}},
     {44, fun() -> [maps:get(encoding, M) || M <- io_lib:scan_format("a~10.3ts ~w", ["x", foo]), is_map(M)] end, {ok,[unicode,latin1]}},
     {45, fun() -> [maps:get(adjust, M) || M <- io_lib:scan_format("~-8s ~8s", ["ab", "cd"]), is_map(M)] end, {ok,[left,right]}},
     {46, fun() -> [maps:get(pad_char, M) || M <- io_lib:scan_format("~10.5.0w", [1]), is_map(M)] end, {ok,"0"}},
     {47, fun() -> io_lib_format:fwrite_g(0.1) end, {ok,"0.1"}},
     {48, fun() -> io_lib_format:fwrite_g(1.0) end, {ok,"1.0"}},
     {49, fun() -> io_lib_format:fwrite_g(1.0e10) end, {ok,"1.0e10"}},
     {50, fun() -> io_lib_format:fwrite_g(-2.5) end, {ok,"-2.5"}},
     {51, fun() -> io_lib_format:fwrite_g(123456.789) end, {ok,"123456.789"}},
     {52, fun() -> io_lib_format:fwrite_g(1.0e-10) end, {ok,"1.0e-10"}}
    ].
