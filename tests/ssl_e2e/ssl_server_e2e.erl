%% Intent (NERA-742 and review NERA-813): server handshakes preserve ownership,
%% reject missing client identities by default, hide keys and allow a deferred
%% server identity during the hello pause.
-module(ssl_server_e2e).
-export([main/0]).

main() ->
    ok = ssl:start(),
    {error, {options, incompatible, [{verify, verify_none}, {fail_if_no_peer_cert, true}]}} =
        ssl:listen(0, [{verify, verify_none}, {fail_if_no_peer_cert, true}]),
    Dir = os:getenv("SSL_E2E_DIR"),
    Cert = filename:join(Dir, "server.pem"),
    Key = filename:join(Dir, "server_key.pem"),
    Ca = filename:join(Dir, "ca.pem"),
    {ok, CertPem} = file:read_file(Cert),
    [{'Certificate', CertDer, not_encrypted}] = public_key:pem_decode(CertPem),
    {ok, KeyPem} = file:read_file(Key),
    [{KeyType, KeyDer, not_encrypted}] = public_key:pem_decode(KeyPem),
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}},
                                    {cert, CertDer}, {key, {KeyType, KeyDer}},
                                    {alpn_preferred_protocols, [<<"h2">>]}]),
    ok = no_key_in_handle(Listener, KeyDer),
    {ok, {_, Port}} = ssl:sockname(Listener),
    ok = ssl:setopts(Listener, [{nodelay, true}]),
    {ok, [{nodelay, true}]} = ssl:getopts(Listener, [nodelay]),
    Parent = self(),
    spawn(fun() ->
        {ok, Transport} = ssl:transport_accept(Listener, 5000),
        ok = no_key_in_handle(Transport, KeyDer),
        {error, notsup_on_transport_accept_socket} = ssl:setopts(Transport, [{nodelay, true}]),
        {error, notsup_on_transport_accept_socket} = ssl:getopts(Transport, [nodelay]),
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
    io:format("proof: ownership transfer, h2 and bidirectional data~n"),
    certificate_case(Dir, "ca.pem", true, true, accepted),
    certificate_case(Dir, "ca.pem", true, false, rejected),
    certificate_case(Dir, "ca.pem", default, false, rejected),
    certificate_case(Dir, "ca.pem", false, false, accepted_without_cert),
    certificate_case(Dir, "other_ca.pem", true, true, rejected),
    hello_case(Dir, continue),
    hello_case(Dir, deferred),
    hello_case(Dir, cancel),
    missing_identity(),
    oversized_hello(Dir),
    io:format("ssl_server_e2e ok~n").

no_key_in_handle(Handle, Key) ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            Text = lists:flatten(io_lib:format("~p", [Handle])),
            Prefix = lists:flatten(io_lib:format("~p", [binary:part(Key, 0, 8)])),
            Needle = lists:sublist(Prefix, length(Prefix) - 2),
            nomatch = string:find(Text, Needle),
            ok
    end.

missing_identity() ->
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}}]),
    {ok, {_, Port}} = ssl:sockname(Listener),
    Parent = self(),
    spawn(fun() -> Parent ! {no_identity_client,
        ssl:connect("localhost", Port, [{verify, verify_none}, {active, false}], 5000)} end),
    {ok, Transport} = ssl:transport_accept(Listener, 5000),
    Result = ssl:handshake(Transport, 5000),
    case os:getenv("SSL_E2E_NATIVE") of
        false -> {error, _} = Result;
        _ -> {error, {options, {certs_keys, cert_and_key_required}}} = Result
    end,
    ssl:close(Transport),
    receive {no_identity_client, _} -> ok after 6000 -> erlang:error(no_identity_client) end,
    ssl:close(Listener),
    io:format("proof: missing identity reported~n").

oversized_hello(Dir) ->
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}},
        {certfile, filename:join(Dir, "server.pem")},
        {keyfile, filename:join(Dir, "server_key.pem")}, {handshake, hello}]),
    {ok, {_, Port}} = ssl:sockname(Listener),
    Parent = self(),
    spawn(fun() ->
        {ok, Transport} = ssl:transport_accept(Listener, 5000),
        {error, _} = ssl:handshake(Transport, 5000),
        Parent ! oversized_rejected
    end),
    {ok, Client} = gen_tcp:connect("localhost", Port, [binary, {active, false}], 5000),
    Body = binary:copy(<<0>>, 18433),
    _ = gen_tcp:send(Client, <<22, 3, 3, 18433:16, Body/binary>>),
    receive oversized_rejected -> ok after 6000 -> erlang:error(oversized_hello) end,
    gen_tcp:close(Client),
    ssl:close(Listener),
    io:format("proof: oversized record rejected~n").

hello_case(Dir, Action) ->
    Path = fun(Name) -> filename:join(Dir, Name) end,
    {ok, CertPem} = file:read_file(Path("server.pem")),
    [{'Certificate', CertDer, not_encrypted}] = public_key:pem_decode(CertPem),
    {ok, KeyPem} = file:read_file(Path("server_key.pem")),
    [{KeyType, KeyDer, not_encrypted}] = public_key:pem_decode(KeyPem),
    Identity = [{cert, CertDer}, {key, {KeyType, KeyDer}}],
    InitialIdentity = case Action of deferred -> []; _ -> Identity end,
    {ok, Listener} = ssl:listen(0, [binary, {active, false}, {ip, {127,0,0,1}},
        {handshake, hello}, {alpn_preferred_protocols, [<<"h2">>]} | InitialIdentity]),
    {ok, {_, Port}} = ssl:sockname(Listener),
    Parent = self(),
    spawn(fun() ->
        {ok, Transport} = ssl:transport_accept(Listener, 5000),
        {ok, Paused, #{sni := "localhost", alpn := <<2, "h2">>}} = ssl:handshake(Transport, 5000),
        ok = no_key_in_handle(Paused, KeyDer),
        {ok, {_, _}} = ssl:sockname(Paused),
        {ok, {_, _}} = ssl:peername(Paused),
        case Action of
            continue ->
                {ok, Server} = ssl:handshake_continue(Paused, [], 5000),
                ok = ssl:send(Server, <<"continued">>),
                ssl:close(Server);
            deferred ->
                {ok, Server} = ssl:handshake_continue(Paused, Identity, 5000),
                ok = ssl:send(Server, <<"continued">>),
                ssl:close(Server);
            cancel -> ok = ssl:handshake_cancel(Paused)
        end,
        Parent ! {hello_done, Action}
    end),
    Result = ssl:connect("localhost", Port,
        [binary, {active, false}, {verify, verify_peer}, {cacertfile, Path("ca.pem")},
         {alpn_advertised_protocols, [<<"h2">>]}], 5000),
    case {Action, Result} of
        {continue, {ok, Client}} ->
            {ok, <<"continued">>} = ssl:recv(Client, 0, 5000),
            ssl:close(Client);
        {deferred, {ok, Client}} ->
            {ok, <<"continued">>} = ssl:recv(Client, 0, 5000),
            ssl:close(Client);
        {cancel, {error, {tls_alert, {user_canceled, _}}}} -> ok
    end,
    receive {hello_done, Action} -> ok after 5000 -> erlang:error({hello_case, Action}) end,
    ok = ssl:close(Listener),
    io:format("proof: hello ~p~n", [Action]).

certificate_case(Dir, TrustFile, Required, SendCert, Expected) ->
    Path = fun(Name) -> filename:join(Dir, Name) end,
    {ok, CaPem} = file:read_file(Path(TrustFile)),
    [{'Certificate', CaDer, not_encrypted}] = public_key:pem_decode(CaPem),
    RequiredOption = case Required of default -> []; _ -> [{fail_if_no_peer_cert, Required}] end,
    Options = [binary, {active, false}, {ip, {127,0,0,1}},
               {certfile, Path("server.pem")}, {keyfile, Path("server_key.pem")},
               {verify, verify_peer}, {cacerts, [CaDer]},
               {versions, ['tlsv1.2']} | RequiredOption],
    {ok, Listener} = ssl:listen(0, Options),
    {ok, {_, Port}} = ssl:sockname(Listener),
    Parent = self(),
    spawn(fun() ->
        {ok, Transport} = ssl:transport_accept(Listener, 5000),
        Result = case ssl:handshake(Transport, 5000) of
            {ok, Server} ->
                Peer = case ssl:peercert(Server) of
                    {ok, Der} when is_binary(Der) -> accepted;
                    {error, no_peercert} -> accepted_without_cert
                end,
                ssl:close(Server),
                Peer;
            {error, _} -> rejected
        end,
        Parent ! {certificate_result, Result}
    end),
    Identity = case SendCert of
        true -> [{certfile, Path("client.pem")}, {keyfile, Path("client_key.pem")}];
        false -> []
    end,
    Client = ssl:connect("localhost", Port,
        [binary, {active, false}, {verify, verify_peer}, {cacertfile, Path("ca.pem")},
         {versions, ['tlsv1.2']} | Identity], 5000),
    case Client of {ok, Socket} -> ssl:close(Socket); {error, _} -> ok end,
    receive {certificate_result, Expected} -> ok after 5000 -> erlang:error({certificate_case, Expected}) end,
    ok = ssl:close(Listener),
    io:format("proof: trust ~s required ~p client cert ~p result ~p~n", [TrustFile, Required, SendCert, Expected]).
