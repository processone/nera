-module(net).
-export([getaddrinfo/2, service_ports/2]).

%% IPv4 results only, one entry per socket type, like the system resolver
%% returns them.
getaddrinfo(Host, Service) ->
    case service_ports(Service, fun(Name, Protocol) -> nera_inet:service(Name, Protocol) end) of
        {ok, Ports} -> addrinfo(Host, Ports);
        error -> {error, service}
    end.

%% Ports is the {Type, Protocol, Port} triples the service has: a number serves
%% both protocols, a name only those the system lists it for.
addrinfo(Host, Ports) ->
    case inet:getaddrs(Host, inet) of
        {ok, Addresses} ->
            {ok, [#{family => inet, socktype => Type, protocol => Protocol,
                    addr => #{family => inet, addr => Address, port => Port}}
                  || Address <- Addresses,
                     {Type, Protocol, Port} <- Ports]};
        {error, _} -> {error, nxdomain}
    end.

%% service_ports(Service, Lookup) -> {ok, [{Type, Protocol, Port}]} | error.
%% Lookup(Name, "tcp" | "udp") answers {ok, Port} or {error, service}; it is a
%% parameter so the per-protocol result can be checked against a chosen service
%% table.
service_ports(undefined, _Lookup) -> {ok, both(0)};
service_ports(Service, Lookup) when is_list(Service), Service =/= [] ->
    case lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Service) of
        true ->
            case list_to_integer(Service) of
                Port when Port =< 65535 -> {ok, both(Port)};
                _ -> error
            end;
        false ->
            case [{Type, Protocol, Port}
                  || {Type, Protocol} <- [{dgram, udp}, {stream, tcp}],
                     {ok, Port} <- [Lookup(Service, atom_to_list(Protocol))]] of
                [] -> error;
                Found -> {ok, Found}
            end
    end;
service_ports(_, _) -> error.

both(Port) -> [{dgram, udp, Port}, {stream, tcp, Port}].
