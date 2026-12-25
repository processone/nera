%% EXPECT: ok
%% array behaves as OTP 29's functional arrays.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_array).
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
    [{1, fun() -> array:size(array:new()) end, {ok,0}},
     {2, fun() -> array:size(array:new(5)) end, {ok,5}},
     {3, fun() -> array:size(array:new(5, {default, x})) end, {ok,5}},
     {4, fun() -> array:size(array:new([{size, 3}, fixed])) end, {ok,3}},
     {5, fun() -> array:is_array(array:new()) end, {ok,true}},
     {6, fun() -> array:is_array(foo) end, {ok,false}},
     {7, fun() -> array:is_fix(array:new()) end, {ok,false}},
     {8, fun() -> array:is_fix(array:new(3)) end, {ok,true}},
     {9, fun() -> array:is_fix(array:new(3, [])) end, {ok,true}},
     {10, fun() -> array:is_fix(array:fix(array:new())) end, {ok,true}},
     {11, fun() -> array:is_fix(array:relax(array:new(fixed))) end, {ok,false}},
     {12, fun() -> array:default(array:new({default, 7})) end, {ok,7}},
     {13, fun() -> array:default(array:new()) end, {ok,undefined}},
     {14, fun() -> array:get(2, array:new(5)) end, {ok,undefined}},
     {15, fun() -> array:get(2, array:new(5, {default, z})) end, {ok,z}},
     {16, fun() -> array:get(5, array:new(5)) end, {error,{error,badarg}}},
     {17, fun() -> array:get(-1, array:new(5)) end, {error,{error,badarg}}},
     {18, fun() -> array:to_list(array:set(2, a, array:new(4))) end, {ok,[undefined,undefined,a,undefined]}},
     {19, fun() -> array:to_list(array:set(1, a, array:new(2, {default, 0}))) end, {ok,[0,a]}},
     {20, fun() -> array:size(array:set(9, a, array:new())) end, {ok,10}},
     {21, fun() -> array:size(array:set(9, a, array:new(3))) end, {error,{error,badarg}}},
     {22, fun() -> array:set(9, a, array:new(3, fixed)) end, {error,{error,badarg}}},
     {23, fun() -> array:to_list(array:reset(1, array:set(1, a, array:set(0, b, array:new(2))))) end, {ok,[b,undefined]}},
     {24, fun() -> array:to_list(array:from_list([a,b,c])) end, {ok,[a,b,c]}},
     {25, fun() -> array:size(array:from_list([a,b,c])) end, {ok,3}},
     {26, fun() -> array:to_list(array:from_list([a,undefined,c])) end, {ok,[a,undefined,c]}},
     {27, fun() -> array:sparse_to_list(array:from_list([a,undefined,c])) end, {ok,[a,c]}},
     {28, fun() -> array:to_orddict(array:from_list([a,b])) end, {ok,[{0,a},{1,b}]}},
     {29, fun() -> array:sparse_to_orddict(array:from_list([a,undefined,c])) end, {ok,[{0,a},{2,c}]}},
     {30, fun() -> array:to_list(array:from_list([0,1,0], 0)) end, {ok,[0,1,0]}},
     {31, fun() -> array:sparse_to_list(array:from_list([0,1,0,2], 0)) end, {ok,[1,2]}},
     {32, fun() -> array:to_list(array:from_orddict([{0,a},{3,d}])) end, {ok,[a,undefined,undefined,d]}},
     {33, fun() -> array:size(array:from_orddict([{0,a},{3,d}])) end, {ok,4}},
     {34, fun() -> array:to_list(array:from_orddict([{1,a}], z)) end, {ok,[z,a]}},
     {35, fun() -> array:to_list(array:resize(2, array:from_list([a,b,c,d]))) end, {ok,[a,b]}},
     {36, fun() -> array:to_list(array:resize(5, array:from_list([a,b]))) end, {ok,[a,b,undefined,undefined,undefined]}},
     {37, fun() -> array:size(array:resize(array:set(3, x, array:new(10)))) end, {ok,4}},
     {38, fun() -> array:sparse_size(array:set(3, x, array:new(10))) end, {ok,4}},
     {39, fun() -> array:sparse_size(array:new(4)) end, {ok,0}},
     {40, fun() -> array:to_list(array:map(fun(I, V) -> {I, V} end, array:from_list([a,b]))) end, {ok,[{0,a},{1,b}]}},
     {41, fun() -> array:to_list(array:sparse_map(fun(_I, V) -> {V} end, array:set(1, x, array:new(3)))) end, {ok,[undefined,{x},undefined]}},
     {42, fun() -> array:foldl(fun(I, V, A) -> [{I, V} | A] end, [], array:from_list([a,b,c])) end, {ok,[{2,c},{1,b},{0,a}]}},
     {43, fun() -> array:foldr(fun(I, V, A) -> [{I, V} | A] end, [], array:from_list([a,b,c])) end, {ok,[{0,a},{1,b},{2,c}]}},
     {44, fun() -> array:sparse_foldl(fun(I, V, A) -> [{I, V} | A] end, [], array:set(2, x, array:set(0, y, array:new(4)))) end, {ok,[{2,x},{0,y}]}},
     {45, fun() -> array:sparse_foldr(fun(I, V, A) -> [{I, V} | A] end, [], array:set(2, x, array:set(0, y, array:new(4)))) end, {ok,[{0,y},{2,x}]}},
     {46, fun() -> begin A = lists:foldl(fun(I, Acc) -> array:set(I, I * I, Acc) end, array:new(), lists:seq(0, 99)), {array:size(A), array:get(50, A), array:get(99, A), array:sparse_size(A)} end end, {ok,{100,2500,9801,100}}},
     {47, fun() -> array:is_fix(array:new(0)) end, {ok,true}},
     {48, fun() -> array:is_fix(array:new([{size, 3}])) end, {ok,true}},
     {49, fun() -> array:is_fix(array:new([{fixed, false}, {size, 3}])) end, {ok,true}},
     {50, fun() -> array:is_fix(array:new([{size, 3}, {fixed, false}])) end, {ok,false}},
     {51, fun() -> array:is_fix(array:new(3, {fixed, false})) end, {ok,false}},
     {52, fun() -> array:is_fix(array:from_list([a])) end, {ok,false}},
     {53, fun() -> array:is_fix(array:from_orddict([{0, a}])) end, {ok,false}},
     {54, fun() -> array:size(array:set(9, a, array:new([{size, 3}, {fixed, false}]))) end, {ok,10}}
    ].
