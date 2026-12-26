%% EXPECT: ok
%% digraph and digraph_utils behave as OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_digraph).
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
    [{1, fun() -> begin G = digraph:new(), V1 = digraph:add_vertex(G, a), V2 = digraph:add_vertex(G, b, lbl), R = {V1, V2, digraph:vertex(G, a), digraph:vertex(G, b), digraph:vertex(G, z), lists:sort(digraph:vertices(G)), digraph:no_vertices(G)}, digraph:delete(G), R end end, {ok,{a,b,{a,[]},{b,lbl},false,[a,b],2}}},
     {2, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b,c]], E = digraph:add_edge(G, a, b), E2 = digraph:add_edge(G, b, c, lbl), R = {digraph:edge(G, E) =:= {E, a, b, []}, element(4, digraph:edge(G, E2)), digraph:no_edges(G), lists:sort(digraph:out_neighbours(G, a)), digraph:in_neighbours(G, c), digraph:out_degree(G, b), digraph:in_degree(G, a), length(digraph:out_edges(G, a)), length(digraph:in_edges(G, b))}, digraph:delete(G), R end end, {ok,{true,lbl,2,[b],[b],1,0,1,1}}},
     {3, fun() -> begin G = digraph:new(), digraph:add_vertex(G, a), R = digraph:add_edge(G, a, nope), digraph:delete(G), R end end, {ok,{error,{bad_vertex,nope}}}},
     {4, fun() -> begin G = digraph:new(), digraph:add_vertex(G, a), R = digraph:add_edge(G, nope, a), digraph:delete(G), R end end, {ok,{error,{bad_vertex,nope}}}},
     {5, fun() -> begin G = digraph:new(), digraph:add_vertex(G, a), digraph:add_vertex(G, b), digraph:add_edge(G, e1, a, b, x), R = {digraph:add_edge(G, e1, a, b, y), digraph:edge(G, e1), digraph:no_edges(G)}, digraph:delete(G), R end end, {ok,{e1,{e1,a,b,y},1}}},
     {6, fun() -> begin G = digraph:new([acyclic]), [digraph:add_vertex(G, X) || X <- [a,b,c]], digraph:add_edge(G, a, b), digraph:add_edge(G, b, c), R = {element(1, digraph:add_edge(G, c, a)), element(1, digraph:add_edge(G, a, a))}, digraph:delete(G), R end end, {ok,{error,error}}},
     {7, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b,c]], digraph:add_edge(G, a, b), digraph:add_edge(G, b, c), digraph:del_vertex(G, b), R = {lists:sort(digraph:vertices(G)), digraph:no_edges(G), digraph:out_neighbours(G, a)}, digraph:delete(G), R end end, {ok,{[a,c],0,[]}}},
     {8, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b]], E = digraph:add_edge(G, a, b), digraph:del_edge(G, E), R = {digraph:no_edges(G), digraph:out_neighbours(G, a), digraph:edge(G, E)}, digraph:delete(G), R end end, {ok,{0,[],false}}},
     {9, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b,c,d]], digraph:add_edge(G, a, b), digraph:add_edge(G, b, c), R = {digraph:get_path(G, a, c), digraph:get_path(G, c, a), digraph:get_path(G, a, d), lists:sort(digraph:source_vertices(G)), lists:sort(digraph:sink_vertices(G))}, digraph:delete(G), R end end, {ok,{[a,b,c],false,false,[a,d],[c,d]}}},
     {10, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b]], digraph:add_edge(G, a, b), digraph:add_edge(G, b, a), R = {digraph:get_path(G, a, a), length(digraph:edges(G)), length(digraph:edges(G, a))}, digraph:delete(G), R end end, {ok,{[a,b,a],2,2}}},
     {11, fun() -> begin G = digraph:new(), V = digraph:add_vertex(G), V2 = digraph:add_vertex(G), R = {V =/= V2, digraph:no_vertices(G), digraph:vertex(G, V)}, digraph:delete(G), R end end, {ok,{true,2,{['$v'|0],[]}}}},
     {12, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b,c,d,e]], [digraph:add_edge(G, X, Y) || {X, Y} <- [{a,b},{b,c},{a,d},{d,c},{c,e}]], R = {lists:sort(digraph_utils:reachable([a], G)), lists:sort(digraph_utils:reachable([d], G)), lists:sort(digraph_utils:reachable_neighbours([a], G)), lists:sort(digraph_utils:reaching([c], G)), lists:sort(digraph_utils:reaching_neighbours([c], G)), lists:sort(digraph_utils:reachable([e], G))}, digraph:delete(G), R end end, {ok,{[a,b,c,d,e],[c,d,e],[b,c,d,e],[a,b,c,d],[a,b,d],[e]}}},
     {13, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b,c,d,e]], [digraph:add_edge(G, X, Y) || {X, Y} <- [{a,b},{b,c},{a,d},{d,c},{c,e}]], Order = digraph_utils:topsort(G), Pos = fun(V) -> length(lists:takewhile(fun(X) -> X =/= V end, Order)) end, R = {lists:sort(Order), [Pos(X) < Pos(Y) || {X, Y} <- [{a,b},{b,c},{a,d},{d,c},{c,e}]], digraph_utils:is_acyclic(G)}, digraph:delete(G), R end end, {ok,{[a,b,c,d,e],[true,true,true,true,true],true}}},
     {14, fun() -> begin G = digraph:new(), [digraph:add_vertex(G, X) || X <- [a,b]], digraph:add_edge(G, a, b), digraph:add_edge(G, b, a), R = {digraph_utils:topsort(G), digraph_utils:is_acyclic(G), lists:sort(digraph_utils:reachable([a], G)), lists:sort(digraph_utils:reachable_neighbours([a], G))}, digraph:delete(G), R end end, {ok,{false,false,[a,b],[a,b]}}},
     {15, fun() -> begin G = digraph:new(), digraph:add_vertex(G, a), digraph:add_edge(G, a, a), R = {digraph_utils:is_acyclic(G), digraph_utils:topsort(G)}, digraph:delete(G), R end end, {ok,{false,[a]}}},
     {16, fun() -> begin G = digraph:new([private, cyclic]), digraph:add_vertex(G, a), R = digraph:vertices(G), digraph:delete(G), R end end, {ok,[a]}},
     {17, fun() -> digraph:new([foo]) end, {error,{error,badarg}}}
    ].
