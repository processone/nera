%% Intent: Nera and BEAM interoperate across runtimes for TLS server handshakes,
%% required client certificates and the ClientHello pause. Intent (NERA-824):
%% after ssl:shutdown(Socket, write) the socket stays readable, as Cowboy's
%% linger expects: setopts/2 returns ok and {ssl_closed, Socket} arrives once the
%% peer closes, at TLS 1.2 and TLS 1.3.
-module(ssl_cross_peer).
-export([main/0]).

main() ->
    ok = ssl:start(),
    Dir = os:getenv("SSL_E2E_DIR"),
    Mode = os:getenv("SSL_INTEROP_MODE"),
    case os:getenv("SSL_INTEROP_ROLE") of
        "server" -> server(Dir, Mode);
        "client" -> client(Dir, Mode, list_to_integer(os:getenv("SSL_INTEROP_PORT")))
    end.

path(Dir, Name) -> filename:join(Dir, Name).

server(Dir, Mode) ->
    Identity = [{certfile, path(Dir, "server.pem")}, {keyfile, path(Dir, "server_key.pem")}],
    Extra = case Mode of
        "auth" -> [{verify, verify_peer}, {cacertfile, path(Dir, "ca.pem")},
                   {fail_if_no_peer_cert, true}, {versions, ['tlsv1.2']}];
        "reject" -> [{verify, verify_peer}, {cacertfile, path(Dir, "ca.pem")},
                     {fail_if_no_peer_cert, true}, {versions, ['tlsv1.2']}];
        "auth13" -> [{verify, verify_peer}, {cacertfile, path(Dir, "ca.pem")},
                     {versions, ['tlsv1.3']}];
        "reject13" -> [{verify, verify_peer}, {cacertfile, path(Dir, "ca.pem")},
                       {versions, ['tlsv1.3']}];
        "pause" -> [{handshake, hello}];
        "halfclose12" -> [{versions, ['tlsv1.2']}];
        "halfclose13" -> [{versions, ['tlsv1.3']}];
        "basic" -> []
    end,
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}},
        {alpn_preferred_protocols, [<<"h2">>]} | Identity ++ Extra]),
    {ok, {_, Port}} = ssl:sockname(Listener),
    io:format("PORT ~p~n", [Port]),
    {ok, Transport} = ssl:transport_accept(Listener, 10000),
    Result = ssl:handshake(Transport, 10000),
    case {Mode, Result} of
        {"reject", {error, _}} -> io:format("SERVER reject~n");
        {"reject13", {error, _}} -> io:format("SERVER reject13~n");
        {"pause", {ok, Paused, #{sni := "localhost", alpn := <<2, "h2">>}}} ->
            {ok, Socket} = ssl:handshake_continue(Paused, [], 10000),
            exchange_server(Socket, Mode);
        {_, {ok, Socket}} when Mode =/= "reject", Mode =/= "reject13" -> exchange_server(Socket, Mode)
    end,
    ok = ssl:close(Listener).

exchange_server(Socket, Mode) ->
    case Mode of
        "auth" -> {ok, Der} = ssl:peercert(Socket), true = is_binary(Der);
        "auth13" ->
            {ok, Der} = ssl:peercert(Socket), true = is_binary(Der),
            {ok, [{protocol, 'tlsv1.3'}]} = ssl:connection_information(Socket, [protocol]);
        _ -> ok
    end,
    {ok, <<"h2">>} = ssl:negotiated_protocol(Socket),
    {ok, <<"ping">>} = ssl:recv(Socket, 0, 10000),
    ok = ssl:send(Socket, <<"pong">>),
    case half_close(Mode) of
        false -> ok;
        Version -> linger(Socket, Version)
    end,
    io:format("SERVER ~s~n", [Mode]),
    ok = ssl:close(Socket).

half_close("halfclose12") -> 'tlsv1.2';
half_close("halfclose13") -> 'tlsv1.3';
half_close(_) -> false.

%% What Cowboy does after its last response: shut the write side down, then
%% read until the client closes.
linger(Socket, Version) ->
    {ok, [{protocol, Version}]} = ssl:connection_information(Socket, [protocol]),
    ok = ssl:shutdown(Socket, write),
    ok = ssl:setopts(Socket, [{active, once}]),
    receive
        {ssl_closed, Socket} -> ok;
        Other -> erlang:error({linger, Other})
    after 10000 -> erlang:error(no_ssl_closed)
    end.

client(Dir, Mode, Port) ->
    Extra = case Mode of
        "auth" -> [{certfile, path(Dir, "client.pem")}, {keyfile, path(Dir, "client_key.pem")},
                   {versions, ['tlsv1.2']}];
        "reject" -> [{versions, ['tlsv1.2']}];
        "auth13" -> [{certfile, path(Dir, "client.pem")}, {keyfile, path(Dir, "client_key.pem")},
                     {versions, ['tlsv1.3']}];
        "reject13" -> [{versions, ['tlsv1.3']}];
        "halfclose12" -> [{versions, ['tlsv1.2']}];
        "halfclose13" -> [{versions, ['tlsv1.3']}];
        _ -> []
    end,
    Result = ssl:connect("localhost", Port,
        [binary, {active, false}, {verify, verify_peer}, {cacertfile, path(Dir, "ca.pem")},
         {alpn_advertised_protocols, [<<"h2">>]} | Extra], 10000),
    case {Mode, Result} of
        {"reject", {error, _}} -> io:format("CLIENT reject~n");
        {"reject13", {error, _}} -> io:format("CLIENT reject13~n");
        {"reject13", {ok, Socket}} ->
            {error, _} = ssl:recv(Socket, 0, 10000),
            ssl:close(Socket),
            io:format("CLIENT reject13~n");
        {_, {ok, Socket}} when Mode =/= "reject" ->
            {ok, <<"h2">>} = ssl:negotiated_protocol(Socket),
            ok = ssl:send(Socket, <<"ping">>),
            {ok, <<"pong">>} = ssl:recv(Socket, 0, 10000),
            case half_close(Mode) of
                false -> ok;
                _ -> {error, closed} = ssl:recv(Socket, 0, 10000)
            end,
            io:format("CLIENT ~s~n", [Mode]),
            ok = ssl:close(Socket)
    end.
