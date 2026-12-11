%% EXPECT: map_user_atom_order_ok #{alpha => 2,mid => 3,zeta => 1}
%% On OTP 29, a small map visits atom keys by atom-table index. A map
%% literal introduces its new keys by name, not by their order in source.
-module(map_user_atom_order).
-export([test/0]).

test() ->
    Map = id(#{zeta => 1, alpha => 2, mid => 3}),
    [alpha, mid, zeta] = maps:keys(Map),
    Pairs = [{alpha, 2}, {mid, 3}, {zeta, 1}],
    Pairs = maps:to_list(Map),
    Pairs = drain(maps:iterator(Map)),
    "#{alpha => 2,mid => 3,zeta => 1}" = lists:flatten(io_lib:format("~p", [Map])),
    Pairs = maps:to_list(maps:from_list(id([{zeta, 1}, {alpha, 2}, {mid, 3}]))),

    %% A later literal cannot move atoms that already have indices.
    [alpha, mid, zeta, delta] = maps:keys(id(#{delta => 4, zeta => 1, alpha => 2, mid => 3})),

    %% Atoms first created at runtime keep creation order, not name or insertion order.
    ["cookie_secure", "cookie_domain", "cookie_path"] =
        dynamic_keys("cookie_secure", "cookie_domain", "cookie_path"),
    io:format("map_user_atom_order_ok ~p~n", [Map]),
    ok.

dynamic_keys(SecureName, DomainName, PathName) ->
    Secure = list_to_atom(SecureName),
    Domain = list_to_atom(DomainName),
    Path = list_to_atom(PathName),
    Map = maps:from_list([{Domain, "example.org"}, {Path, "/"}, {Secure, true}]),
    [atom_to_list(Key) || Key <- maps:keys(Map)].

drain(It) -> drain(maps:next(It), []).
drain(none, Acc) -> lists:reverse(Acc);
drain({K, V, Next}, Acc) -> drain(maps:next(Next), [{K, V} | Acc]).

id(X) -> X.
