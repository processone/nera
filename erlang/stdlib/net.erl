-module(net).
-export([getaddrinfo/2]).

%% IPv4 results only, one entry per socket type, like the system resolver
%% returns them.
getaddrinfo(Host, Service) ->
    case service_ports(Service) of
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

service_ports(undefined) -> {ok, both(0)};
service_ports(Service) when is_list(Service), Service =/= [] ->
    case lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Service) of
        true ->
            case list_to_integer(Service) of
                Port when Port =< 65535 -> {ok, both(Port)};
                _ -> error
            end;
        false ->
            case [{Type, Protocol, Port}
                  || {Type, Protocol} <- [{dgram, udp}, {stream, tcp}],
                     {ok, Port} <- [nera_inet:service(Service, atom_to_list(Protocol))]] of
                [] -> error;
                Found -> {ok, Found}
            end
    end;
service_ports(_) -> error.

both(Port) -> [{dgram, udp, Port}, {stream, tcp, Port}].
