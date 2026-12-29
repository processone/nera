#!/usr/bin/env escript
%% Usage: tls_get.escript CA_FILE PORT VERSION
%% Sends one GET over TLS at exactly VERSION (tlsv1.2 or tlsv1.3) to 127.0.0.1,
%% checking the server certificate against CA_FILE, and prints the response.
main([CaFile, Port, Version]) ->
    {ok, _} = application:ensure_all_started(ssl),
    V = list_to_atom(Version),
    {ok, Socket} = ssl:connect({127, 0, 0, 1}, list_to_integer(Port),
        [binary, {active, false}, {versions, [V]}, {verify, verify_peer}, {cacertfile, CaFile},
         {alpn_advertised_protocols, [<<"http/1.1">>]}], 10000),
    {ok, [{protocol, V}]} = ssl:connection_information(Socket, [protocol]),
    {ok, <<"http/1.1">>} = ssl:negotiated_protocol(Socket),
    ok = ssl:send(Socket, <<"GET / HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\n\r\n">>),
    io:put_chars(recv_all(Socket, [])).

recv_all(Socket, Acc) ->
    case ssl:recv(Socket, 0, 10000) of
        {ok, Data} -> recv_all(Socket, [Acc, Data]);
        {error, closed} -> Acc
    end.
