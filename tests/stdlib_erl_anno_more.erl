%% EXPECT: ok
%% erl_anno predicates, accessors and setters match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_erl_anno_more).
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
    [{1, fun() -> erl_anno:is_anno(5) end, {ok,true}},
     {2, fun() -> erl_anno:is_anno(0) end, {ok,true}},
     {3, fun() -> erl_anno:is_anno(-1) end, {ok,false}},
     {4, fun() -> erl_anno:is_anno({3, 4}) end, {ok,true}},
     {5, fun() -> erl_anno:is_anno({0, 1}) end, {ok,true}},
     {6, fun() -> erl_anno:is_anno({3, 0}) end, {ok,false}},
     {7, fun() -> erl_anno:is_anno([{location, 1}]) end, {ok,true}},
     {8, fun() -> erl_anno:is_anno([{location, {1, 2}}, {generated, true}, {file, "a.erl"}, {record, true}, {text, "t"}]) end, {ok,true}},
     {9, fun() -> erl_anno:is_anno([{foo, 1}]) end, {ok,false}},
     {10, fun() -> erl_anno:is_anno([]) end, {ok,false}},
     {11, fun() -> erl_anno:is_anno(foo) end, {ok,false}},
     {12, fun() -> erl_anno:is_anno([{generated, 1}]) end, {ok,false}},
     {13, fun() -> erl_anno:line(7) end, {ok,7}},
     {14, fun() -> erl_anno:line({7, 8}) end, {ok,7}},
     {15, fun() -> erl_anno:line([{location, {2, 3}}, {file, "a"}]) end, {ok,2}},
     {16, fun() -> erl_anno:line([{generated, true}]) end, {ok,0}},
     {17, fun() -> erl_anno:location(7) end, {ok,7}},
     {18, fun() -> erl_anno:location({7, 8}) end, {ok,{7,8}}},
     {19, fun() -> erl_anno:location([{location, {2, 3}}, {file, "a"}]) end, {ok,{2,3}}},
     {20, fun() -> erl_anno:location([{generated, true}]) end, {ok,0}},
     {21, fun() -> erl_anno:set_line(5, {3, 4}) end, {ok,{5,4}}},
     {22, fun() -> erl_anno:set_line(5, 3) end, {ok,5}},
     {23, fun() -> erl_anno:set_line(5, [{location, {1, 9}}, {generated, true}]) end, {ok,[{location,{5,9}},{generated,true}]}},
     {24, fun() -> erl_anno:set_line(5, [{generated, true}]) end, {ok,[{location,5},{generated,true}]}},
     {25, fun() -> erl_anno:set_line(0, [{generated, true}, {location, 3}]) end, {ok,[{generated,true},{location,0}]}},
     {26, fun() -> erl_anno:set_line(0, {3, 4}) end, {ok,{0,4}}},
     {27, fun() -> erl_anno:set_generated(true, 1) end, {ok,[{generated,true},{location,1}]}},
     {28, fun() -> erl_anno:set_generated(false, 1) end, {ok,1}},
     {29, fun() -> erl_anno:set_generated(true, {1, 2}) end, {ok,[{generated,true},{location,{1,2}}]}},
     {30, fun() -> erl_anno:set_generated(false, [{location, 1}, {generated, true}]) end, {ok,1}},
     {31, fun() -> erl_anno:set_generated(true, [{location, 1}, {generated, false}]) end, {ok,[{location,1},{generated,true}]}},
     {32, fun() -> erl_anno:set_generated(true, [{file, "x"}, {location, 4}]) end, {ok,[{generated,true},{file,"x"},{location,4}]}},
     {33, fun() -> erl_anno:new(0) end, {ok,0}},
     {34, fun() -> erl_anno:new({1, 2}) end, {ok,{1,2}}},
     {35, fun() -> erl_anno:new(-1) end, {error,{error,badarg}}}
    ].
