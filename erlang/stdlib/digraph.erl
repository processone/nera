%% Project-owned directed graphs (no OTP source is vendored), kept in three
%% ETS tables: vertices {V, Label}, edges {E, V1, V2, Label} and adjacency
%% {{out | in, V}, [EdgeId]}, plus the id counters '$vid' and '$eid' in the
%% adjacency table. Tables are private to the owner as for OTP's default
%% protected graphs, and must be freed with delete/1.
-module(digraph).
-export([new/0, new/1, delete/1,
         add_vertex/1, add_vertex/2, add_vertex/3, del_vertex/2, del_vertices/2,
         vertex/2, vertices/1, no_vertices/1,
         source_vertices/1, sink_vertices/1,
         in_degree/2, out_degree/2, in_neighbours/2, out_neighbours/2,
         add_edge/3, add_edge/4, add_edge/5, del_edge/2, del_edges/2,
         edge/2, edges/1, edges/2, no_edges/1, in_edges/2, out_edges/2,
         get_path/3]).

new() -> new([]).

new(Types) when is_list(Types) ->
    Cyclic = case {lists:member(cyclic, Types), lists:member(acyclic, Types)} of
                 {true, true} -> erlang:error(badarg, [Types]);
                 {_, true} -> acyclic;
                 _ -> cyclic
             end,
    [T =:= cyclic orelse T =:= acyclic orelse T =:= protected orelse T =:= private
         orelse erlang:error(badarg, [Types]) || T <- Types],
    V = ets:new(vertices, [set, public]),
    E = ets:new(edges, [set, public]),
    N = ets:new(neighbours, [set, public]),
    ets:insert(N, [{'$vid', 0}, {'$eid', 0}]),
    {digraph, V, E, N, Cyclic};
new(Types) -> erlang:error(badarg, [Types]).

delete({digraph, V, E, N, _}) ->
    ets:delete(V),
    ets:delete(E),
    ets:delete(N),
    true.

next_id(N, Key, Tag) ->
    [{Key, I}] = ets:lookup(N, Key),
    ets:insert(N, {Key, I + 1}),
    [Tag | I].

add_vertex({digraph, _, _, N, _} = G) -> add_vertex(G, next_id(N, '$vid', '$v')).
add_vertex(G, V) -> add_vertex(G, V, []).
add_vertex({digraph, VT, _, _, _}, V, Label) ->
    ets:insert(VT, {V, Label}),
    V.

vertex({digraph, VT, _, _, _}, V) ->
    case ets:lookup(VT, V) of
        [{_, Label}] -> {V, Label};
        [] -> false
    end.

vertices({digraph, VT, _, _, _}) -> [V || {V, _} <- ets:tab2list(VT)].
no_vertices({digraph, VT, _, _, _}) -> ets:info(VT, size).

adj({digraph, _, _, N, _}, Dir, V) ->
    case ets:lookup(N, {Dir, V}) of
        [{_, Es}] -> Es;
        [] -> []
    end.

set_adj({digraph, _, _, N, _}, Dir, V, []) -> ets:delete(N, {Dir, V});
set_adj({digraph, _, _, N, _}, Dir, V, Es) -> ets:insert(N, {{Dir, V}, Es}).

out_edges(G, V) -> adj(G, out, V).
in_edges(G, V) -> adj(G, in, V).
out_degree(G, V) -> length(adj(G, out, V)).
in_degree(G, V) -> length(adj(G, in, V)).

out_neighbours({digraph, _, ET, _, _} = G, V) ->
    [V2 || E <- adj(G, out, V), [{_, _, V2, _}] <- [ets:lookup(ET, E)]].
in_neighbours({digraph, _, ET, _, _} = G, V) ->
    [V1 || E <- adj(G, in, V), [{_, V1, _, _}] <- [ets:lookup(ET, E)]].

source_vertices(G) -> [V || V <- vertices(G), in_degree(G, V) =:= 0].
sink_vertices(G) -> [V || V <- vertices(G), out_degree(G, V) =:= 0].

del_vertex({digraph, VT, _, _, _} = G, V) ->
    del_edges(G, out_edges(G, V) ++ in_edges(G, V)),
    ets:delete(VT, V),
    true.

del_vertices(G, Vs) -> lists:foreach(fun(V) -> del_vertex(G, V) end, Vs), true.

add_edge({digraph, _, _, N, _} = G, V1, V2) ->
    add_edge(G, next_id(N, '$eid', '$e'), V1, V2, []).
add_edge(G, V1, V2, Label) ->
    {digraph, _, _, N, _} = G,
    add_edge(G, next_id(N, '$eid', '$e'), V1, V2, Label).

add_edge({digraph, VT, ET, _, Cyclic} = G, E, V1, V2, Label) ->
    case {ets:member(VT, V1), ets:member(VT, V2)} of
        {false, _} -> {error, {bad_vertex, V1}};
        {_, false} -> {error, {bad_vertex, V2}};
        _ ->
            case Cyclic =:= acyclic andalso (V1 =:= V2 orelse get_path(G, V2, V1) =/= false) of
                true ->
                    {error, {bad_edge, case V1 =:= V2 of
                                           true -> [V1, V2];
                                           false -> get_path(G, V2, V1)
                                       end}};
                false ->
                    case ets:lookup(ET, E) of
                        [{_, Old1, Old2, _}] -> unlink(G, E, Old1, Old2);
                        [] -> ok
                    end,
                    ets:insert(ET, {E, V1, V2, Label}),
                    set_adj(G, out, V1, [E | lists:delete(E, adj(G, out, V1))]),
                    set_adj(G, in, V2, [E | lists:delete(E, adj(G, in, V2))]),
                    E
            end
    end.

unlink(G, E, V1, V2) ->
    set_adj(G, out, V1, lists:delete(E, adj(G, out, V1))),
    set_adj(G, in, V2, lists:delete(E, adj(G, in, V2))).

edge({digraph, _, ET, _, _}, E) ->
    case ets:lookup(ET, E) of
        [{_, V1, V2, Label}] -> {E, V1, V2, Label};
        [] -> false
    end.

edges({digraph, _, ET, _, _}) -> [E || {E, _, _, _} <- ets:tab2list(ET)].
edges(G, V) -> out_edges(G, V) ++ [E || E <- in_edges(G, V), not lists:member(E, out_edges(G, V))].
no_edges({digraph, _, ET, _, _}) -> ets:info(ET, size).

del_edge({digraph, _, ET, _, _} = G, E) ->
    case ets:lookup(ET, E) of
        [{_, V1, V2, _}] ->
            unlink(G, E, V1, V2),
            ets:delete(ET, E);
        [] -> true
    end.

del_edges(G, Es) -> lists:foreach(fun(E) -> del_edge(G, E) end, Es), true.

%% A path of length zero or more from V1 to V2 as a vertex list, else false;
%% a path from a vertex to itself needs a cycle, so get_path(G, V, V) is false
%% unless V lies on one.
get_path(G, V1, V2) -> bfs(G, [V1], [], V2, V1, #{V1 => start}).

bfs(_, [], [], _, _, _) -> false;
bfs(G, [], Next, Target, Start, Prev) -> bfs(G, lists:reverse(Next), [], Target, Start, Prev);
bfs(G, [V | Rest], Next, Target, Start, Prev) ->
    Ws = out_neighbours(G, V),
    case lists:member(Target, Ws) of
        true -> lists:reverse([Target | chain(V, Prev)]);
        false ->
            New = [W || W <- lists:usort(Ws), not maps:is_key(W, Prev)],
            Prev2 = lists:foldl(fun(W, P) -> P#{W => V} end, Prev, New),
            bfs(G, Rest, lists:reverse(New, Next), Target, Start, Prev2)
    end.

%% The path from the start vertex to V, last vertex first.
chain(V, Prev) ->
    case maps:get(V, Prev) of
        start -> [V];
        P -> [V | chain(P, Prev)]
    end.
