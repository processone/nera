%% EXPECT: map_builtin_atom_order_ok #{false => 2,true => 1}
%% Regression: on BEAM a map of up to 32 keys iterates its atom keys by
%% atom-table index, and the atoms BEAM has before it loads a program have
%% fixed indices: false, then true, and error long before ok. Natively those
%% built-in atoms were numbered in Nera's own order, so
%% maps:keys(#{true => 1, false => 2}) returned [true, false], and values,
%% to_list, fold, iterators, printing and term_to_binary listed true first.
%% The orders below were read from Erlang/OTP 29. Run this same fixture on
%% native Nera and BEAM.
-module(map_builtin_atom_order).
-export([test/0]).

test() ->
    %% Every view of a boolean-keyed map lists false first.
    M = id(#{true => 1, false => 2}),
    [false, true] = maps:keys(M),
    [2, 1] = maps:values(M),
    [{false, 2}, {true, 1}] = maps:to_list(M),
    [{true, 1}, {false, 2}] = maps:fold(fun(K, V, Acc) -> [{K, V} | Acc] end, [], M),
    [{false, 2}, {true, 1}] = drain(maps:iterator(M)),
    [false, true] = visits(fun(Note) -> maps:map(fun(K, V) -> Note(K), V end, M) end),
    [false, true] = visits(fun(Note) -> maps:filter(fun(K, _) -> Note(K), true end, M) end),
    [false, true] = visits(fun(Note) -> maps:foreach(fun(K, _) -> Note(K) end, M) end),
    "#{false => 2,true => 1}" = lists:flatten(io_lib:format("~w", [M])),
    "#{false => 2,true => 1}" = lists:flatten(io_lib:format("~p", [M])),
    <<131, 116, 0, 0, 0, 2, 119, 5, "false", 97, 2, 119, 4, "true", 97, 1>> =
        term_to_binary(M),
    %% Whichever key was written or inserted first.
    [false, true] = maps:keys(#{true => 1, false => 2}),
    [false, true] = maps:keys(id(#{false => 2, true => 1})),
    [false, true] = maps:keys(maps:put(false, 2, maps:put(true, 1, id(#{})))),
    [false, true] = maps:keys(maps:put(true, 1, maps:put(false, 2, id(#{})))),
    [false, true] = maps:keys(maps:from_list(id([{true, 1}, {false, 2}]))),
    [false, true] = maps:keys((id(#{true => 1}))#{false => 2}),
    %% Apply and fun references.
    [false, true] = apply(maps, keys, [M]),
    [{false, 2}, {true, 1}] = (fun maps:to_list/1)(M),

    %% The other built-in atoms that BEAM has before it loads a program
    %% follow BEAM's order.
    [error, ok] = maps:keys(id(#{ok => 1, error => 2})),
    [undefined, ok] = maps:keys(id(#{ok => 1, undefined => 2})),
    [infinity, normal, badarg] = maps:keys(id(#{badarg => 1, normal => 2, infinity => 3})),
    %% All 32 of them, typed last first: an atom that BEAM only created for
    %% this module would sort in the order typed here and fail the match.
    %% BEAM compiles in the 29 up to hibernate, in this relative order in the
    %% OTP 26 to 29 sources; modules it loads while starting create the rest.
    LastFirst = [enotconn, emfile, enoent, hibernate, link, trap_exit,
                 timeout_value, system_limit, process, ok, noproc, monitor,
                 min_heap_size, message_queue_len, max_heap_size, killed, kill,
                 function_clause, fullsweep_after, einval, closed, badmatch,
                 badarith, badarg, 'EXIT', 'DOWN', undefined, error, normal,
                 infinity, true, false],
    32 = length(LastFirst),
    Startup = lists:reverse(LastFirst),
    Startup = maps:keys(maps:from_list([{A, 0} || A <- LastFirst])),
    Startup = maps:keys(maps:from_list([{A, 0} || A <- Startup])),
    %% They come after other key types and before atoms created later: the
    %% atom only this module names, and eacces, a built-in that BEAM creates
    %% after emfile however it is started.
    [1, false, true, error, undefined, ok, map_builtin_atom_order_last] =
        maps:keys(id(#{map_builtin_atom_order_last => 0, ok => 1, true => 3,
                       1 => 4, error => 2, false => 5, undefined => 6})),
    [emfile, eacces] = maps:keys(id(#{eacces => 1, emfile => 2})),
    io:format("map_builtin_atom_order_ok ~w~n", [M]),
    ok.

drain(It) -> drain(maps:next(It), []).
drain(none, Acc) -> lists:reverse(Acc);
drain({K, V, Next}, Acc) -> drain(maps:next(Next), [{K, V} | Acc]).

%% The keys Walk passes to its argument, in call order.
visits(Walk) ->
    Self = self(),
    Ref = make_ref(),
    Walk(fun(K) -> Self ! {Ref, K} end),
    visited(Ref, []).

visited(Ref, Acc) ->
    receive
        {Ref, K} -> visited(Ref, [K | Acc])
    after 0 -> lists:reverse(Acc)
    end.

id(X) -> X.
