%% EXPECT: map_builtin_atom_order_ok
%% Regression: on BEAM a map of up to 32 keys iterates its atom keys by
%% atom-table index, and the atoms BEAM creates at startup have fixed
%% indices: false, then true, and error long before ok. Natively those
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
    [{false, 20}, {true, 10}] = maps:to_list(maps:map(fun(_, V) -> V * 10 end, M)),
    [{false, 2}, {true, 1}] = maps:to_list(maps:filter(fun(_, _) -> true end, M)),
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

    %% The other built-in atoms that BEAM has at startup follow BEAM's order.
    %% The first 29 of Startup are compiled into BEAM, in this relative order
    %% from OTP 26 to 29; modules loaded during startup create the last three.
    [error, ok] = maps:keys(id(#{ok => 1, error => 2})),
    [undefined, ok] = maps:keys(id(#{ok => 1, undefined => 2})),
    [infinity, normal, badarg] = maps:keys(id(#{badarg => 1, normal => 2, infinity => 3})),
    Startup = [false, true, infinity, normal, error, undefined, 'DOWN', 'EXIT',
               badarg, badarith, badmatch, closed, einval, fullsweep_after,
               function_clause, kill, killed, max_heap_size, message_queue_len,
               min_heap_size, monitor, noproc, ok, process, system_limit,
               timeout_value, trap_exit, link, hibernate, enoent, emfile,
               enotconn],
    32 = length(Startup),
    Startup = maps:keys(maps:from_list([{A, 0} || A <- lists:reverse(Startup)])),
    Startup = maps:keys(maps:from_list([{A, 0} || A <- Startup])),
    %% They come after other key types and before atoms created later, such
    %% as eacces, which BEAM creates when this module is loaded.
    [1, false, true, error, undefined, ok, map_builtin_atom_order_last] =
        maps:keys(id(#{map_builtin_atom_order_last => 0, ok => 1, true => 3,
                       1 => 4, error => 2, false => 5, undefined => 6})),
    [enotconn, eacces] = maps:keys(id(#{eacces => 1, enotconn => 2})),
    io:format("map_builtin_atom_order_ok~n"),
    ok.

drain(It) -> drain(maps:next(It), []).
drain(none, Acc) -> lists:reverse(Acc);
drain({K, V, Next}, Acc) -> drain(maps:next(Next), [{K, V} | Acc]).

id(X) -> X.
