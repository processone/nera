-module(inet_res).
-export([getbyname/2, getbyname/3, nnslookup/5]).
-record(hostent, {h_name, h_aliases = [], h_addrtype, h_length, h_addr_list = []}).

%% Only address records resolve: the system resolver answers them and Nera
%% carries no DNS client of its own.
getbyname(Name, a) ->
    inet:gethostbyname(Name, inet);
getbyname(Name, Type) when is_atom(Type) ->
    _ = Name,
    {error, nxdomain};
getbyname(_Name, _Type) ->
    erlang:error(badarg).

getbyname(Name, a, Timeout) ->
    inet:gethostbyname(Name, inet, Timeout);
getbyname(Name, Type, Timeout) when Timeout =:= infinity; is_integer(Timeout), Timeout >= 0 ->
    getbyname(Name, Type);
getbyname(_Name, _Type, _Timeout) ->
    erlang:error(badarg).

%% Sending a query to a chosen nameserver needs the DNS wire protocol.
nnslookup(_Name, _Class, _Type, _Nameservers, _Timeout) ->
    {error, enotsup}.
