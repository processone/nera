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
service_port(Service) when is_list(Service) ->
    try {ok, list_to_integer(Service)} catch error:badarg -> error end;
service_port(_) -> error.
