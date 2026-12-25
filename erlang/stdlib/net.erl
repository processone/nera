-module(net).
-export([getaddrinfo/2]).

%% IPv4 results only, one entry per socket type, like the system resolver
%% returns them.
getaddrinfo(Host, Service) ->
    case service_port(Service) of
        {ok, Port} -> addrinfo(Host, Port);
        error -> {error, service}
    end.

addrinfo(Host, Port) ->
    case inet:getaddrs(Host, inet) of
        {ok, Addresses} ->
            {ok, [#{family => inet, socktype => Type, protocol => Protocol,
                    addr => #{family => inet, addr => Address, port => Port}}
                  || Address <- Addresses,
                     {Type, Protocol} <- [{dgram, udp}, {stream, tcp}]]};
        {error, _} -> {error, nxdomain}
    end.

service_port(undefined) -> {ok, 0};
service_port(Service) when is_list(Service), Service =/= [] ->
    case lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Service) of
        true ->
            case list_to_integer(Service) of
                Port when Port =< 65535 -> {ok, Port};
                _ -> error
            end;
        false ->
            case nera_inet:service(Service) of
                {ok, Port} -> {ok, Port};
                {error, _} -> error
            end
    end;
service_port(_) -> error.
