%% Intent: the TLS server accepts a connection, transfers ownership before
%% handshake/3, and exchanges data with a verified client as OTP does.
-module(ssl_server_e2e).
-export([main/0]).

main() ->
    ok = ssl:start(),
    Dir = os:getenv("SSL_E2E_DIR"),
    Cert = filename:join(Dir, "server.pem"),
    Key = filename:join(Dir, "server_key.pem"),
    Ca = filename:join(Dir, "ca.pem"),
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}},
                                    {certfile, Cert}, {keyfile, Key},
                                    {alpn_preferred_protocols, [<<"h2">>]}]),
    {ok, {_, Port}} = ssl:sockname(Listener),
    Parent = self(),
    spawn(fun() ->
        {ok, Transport} = ssl:transport_accept(Listener, 5000),
        Worker = spawn(fun() ->
            receive {socket, Accepted} ->
                {ok, Server} = ssl:handshake(Accepted, [], 5000),
                {ok, <<"request">>} = ssl:recv(Server, 0, 5000),
                ok = ssl:send(Server, <<"response">>),
                {ok, <<"h2">>} = ssl:negotiated_protocol(Server),
                Parent ! server_ok,
                ok = ssl:close(Server)
            end
        end),
        ok = ssl:controlling_process(Transport, Worker),
        Worker ! {socket, Transport}
    end),
    {ok, Client} = ssl:connect("localhost", Port,
        [binary, {active, false}, {verify, verify_peer}, {cacertfile, Ca},
         {alpn_advertised_protocols, [<<"h2">>]}], 5000),
    ok = ssl:send(Client, <<"request">>),
    {ok, <<"response">>} = ssl:recv(Client, 0, 5000),
    {ok, <<"h2">>} = ssl:negotiated_protocol(Client),
    receive server_ok -> ok after 5000 -> erlang:error(server_timeout) end,
    ok = ssl:close(Client),
    ok = ssl:close(Listener),
    io:format("ssl_server_e2e ok~n").
