%% The resolver settings Nera's native resolver reports. Lookups go through the
%% system resolver, so these hold the values programs read and set.
-module(inet_db).
-export([add_ns/1, gethostname/0, res_option/1]).

add_ns(Address) ->
    case inet:is_ipv4_address(Address) orelse inet:is_ipv6_address(Address) of
        true ->
            Known = persistent_term:get({?MODULE, nameservers}, []),
            persistent_term:put({?MODULE, nameservers}, Known ++ [{Address, 53}]),
            ok;
        false ->
            erlang:error(badarg)
    end.

gethostname() ->
    {ok, Name} = inet:gethostname(),
    Name.

res_option(nameservers) -> persistent_term:get({?MODULE, nameservers}, []);
res_option(inet6) -> false;
res_option(lookup) -> [native];
res_option(timeout) -> 2000;
res_option(retry) -> 3;
res_option(usevc) -> false;
res_option(recurse) -> true;
res_option(edns) -> 0;
res_option(_Other) -> undefined.
