%% Project-owned digraph_utils subset (no OTP source is vendored).
-module(digraph_utils).
-export([reachable/2, reachable_neighbours/2, reaching/2, reaching_neighbours/2,
         topsort/1, is_acyclic/1]).

%% Vertices reachable from Vs over paths of length zero or more.
reachable(Vs, G) -> walk(Vs, G, out, Vs, #{}, true).

%% Paths of length one or more: a start vertex appears only on a cycle.
reachable_neighbours(Vs, G) -> walk(Vs, G, out, Vs, #{}, false).

reaching(Vs, G) -> walk(Vs, G, in, Vs, #{}, true).
reaching_neighbours(Vs, G) -> walk(Vs, G, in, Vs, #{}, false).

walk(Starts, G, Dir, _, _, IncludeStarts) ->
    Seen0 = case IncludeStarts of
                true -> maps:from_keys(Starts, true);
                false -> #{}
            end,
    Seen = visit(Starts, G, Dir, Seen0),
    maps:keys(Seen).

visit([], _, _, Seen) -> Seen;
visit([V | Rest], G, Dir, Seen) ->
    Ns = case Dir of
             out -> digraph:out_neighbours(G, V);
             in -> digraph:in_neighbours(G, V)
         end,
    New = lists:usort([N || N <- Ns, not maps:is_key(N, Seen)]),
    visit(New ++ Rest, G, Dir, maps:merge(Seen, maps:from_keys(New, true))).

%% Kahn's algorithm; false when the graph has a cycle.
topsort(G) ->
    Vs = digraph:vertices(G),
    %% A self-loop does not stop a vertex from being ordered, as in OTP.
    Deg = maps:from_list([{V, digraph:in_degree(G, V) - length([W || W <- digraph:in_neighbours(G, V), W =:= V])}
                          || V <- Vs]),
    Ready = [V || V <- Vs, maps:get(V, Deg) =:= 0],
    kahn(Ready, Deg, G, [], length(Vs)).

kahn([], _, _, Acc, Total) ->
    case length(Acc) =:= Total of
        true -> lists:reverse(Acc);
        false -> false
    end;
kahn([V | Rest], Deg, G, Acc, Total) ->
    {Deg2, Newly} = lists:foldl(fun(W, {D, R}) ->
                                        N = maps:get(W, D) - 1,
                                        D2 = D#{W => N},
                                        case N of
                                            0 -> {D2, [W | R]};
                                            _ -> {D2, R}
                                        end
                                end, {Deg, []}, [W || W <- digraph:out_neighbours(G, V), W =/= V]),
    kahn(Rest ++ lists:reverse(Newly), Deg2, G, [V | Acc], Total).

is_acyclic(G) -> topsort(G) =/= false andalso
                     [V || V <- digraph:vertices(G), lists:member(V, digraph:out_neighbours(G, V))] =:= [].
