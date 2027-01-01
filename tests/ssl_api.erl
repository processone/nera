%% EXPECT: ssl_api_ok
%% The ssl client calls that need no TLS server: option checks, the suite
%% helpers, and what a peer that does not speak TLS does to connect. Results
%% are OTP's; the same module runs unchanged on BEAM.
-module(ssl_api).
-export([test/0]).

test() ->
    ok = ssl:start(),
    options(),
    suites(),
    not_tls(),
    io:format("ssl_api_ok~n").

options() ->
    %% OTP checks some options before it connects and some after, so each call
    %% has a listener to connect to.
    Port = sink(),
    {error, {options, incompatible, [{verify, verify_peer}, {cacerts, undefined}]}} =
        ssl:connect("127.0.0.1", Port, [{verify, verify_peer}], 1000),
    {error, {options, {verify, foo}}} = ssl:connect("127.0.0.1", Port, [{verify, foo}], 1000),
    {error, {options, {foo, {versions, [foo]}}}} =
        ssl:connect("127.0.0.1", Port, [{verify, verify_none}, {versions, [foo]}], 1000),
    CaFile = filename:absname("/nonexistent/ca.pem"),
    {error, {options, {cacertfile, CaFile, {error, enoent}}}} =
        ssl:connect("127.0.0.1", Port, [{cacertfile, CaFile}], 1000),
    %% Windows retries a refused loopback connect for about 2 s before it
    %% answers, so the wait leaves room for that; elsewhere the refusal is at once.
    {error, econnrefused} = ssl:connect("127.0.0.1", closed_port(), [{verify, verify_none}], 10000),
    %% A rejected upgrade leaves the TCP socket as it was.
    %% The listener keeps the connection open, so the socket is still usable
    %% when the upgrade is refused, and a mutated option would show.
    {ok, Hold} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, HoldPort} = inet:port(Hold),
    {ok, Tcp} = gen_tcp:connect("127.0.0.1", HoldPort, [binary, {active, false}, {nodelay, false}]),
    rejected = try ssl:connect(Tcp, [{verify, verify_none}, {nodelay, true}], -1) catch error:_ -> rejected end,
    {ok, [{nodelay, false}]} = inet:getopts(Tcp, [nodelay]),
    ok = gen_tcp:close(Tcp),
    ok = gen_tcp:close(Hold),
    %% A bad reading option fails the call before any socket is opened, so with
    %% nothing listening the answer is the option and not econnrefused.
    {error, {options, {active, bogus}}} =
        ssl:connect("127.0.0.1", closed_port(), [{verify, verify_none}, {active, bogus}], 2000),
    {error, {options, {mode, foo}}} =
        ssl:connect("127.0.0.1", closed_port(), [{verify, verify_none}, {mode, foo}], 2000),
    ok.

%% A listener that accepts connections and closes each at once.
sink() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    spawn(fun() -> sink_loop(L) end),
    Port.

sink_loop(L) ->
    case gen_tcp:accept(L) of
        {ok, C} -> gen_tcp:close(C), sink_loop(L);
        {error, _} -> ok
    end.

closed_port() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}]),
    {ok, Port} = inet:port(L),
    ok = gen_tcp:close(L),
    Port.

suites() ->
    [{ssl_app, _}, {supported, ['tlsv1.3', 'tlsv1.2']} | _] = ssl:versions(),
    All13 = ssl:cipher_suites(default, 'tlsv1.3'),
    Aes256 = #{key_exchange => any, cipher => aes_256_gcm, mac => aead, prf => sha384},
    true = lists:member(Aes256, All13),
    Ecdsa = #{key_exchange => ecdhe_ecdsa, cipher => aes_128_gcm, mac => aead, prf => sha256},
    Ecdsa = ssl:str_to_suite("ECDHE-ECDSA-AES128-GCM-SHA256"),
    {error, {not_recognized, "NOPE"}} = ssl:str_to_suite("NOPE"),
    Only13 = ssl:filter_cipher_suites(All13, [{key_exchange, fun(any) -> true; (_) -> false end}]),
    true = lists:member(Aes256, Only13),
    false = lists:member(Ecdsa, Only13),
    All = ssl:filter_cipher_suites(All13, []),
    All = All13,
    "TLS connection is closed" = ssl:format_error(closed),
    "Invalid TLS option: {verify,foo}" = ssl:format_error({options, {verify, foo}}),
    "Unexpected error: timeout" = ssl:format_error(timeout),
    %% A connection that has exited answers any call that gets through with
    %% {error, closed}, so only a rejected argument raises.
    Gone = spawn(fun() -> ok end),
    erlang:yield(),
    Bad = [-1, foo, 4294967296, 1.5],
    [rejected = try ssl:recv({sslsocket, undefined, Gone}, 0, T) catch error:_ -> rejected end || T <- Bad],
    ok.

%% A listener that accepts, runs Behaviour on the connection and goes away.
peer(Behaviour) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    Self = self(),
    spawn(fun() ->
        {ok, C} = gen_tcp:accept(L),
        Behaviour(C),
        Self ! done,
        receive stop -> ok after 5000 -> ok end,
        gen_tcp:close(C),
        gen_tcp:close(L)
    end),
    Port.

not_tls() ->
    Verify = [{verify, verify_none}, binary, {active, false}],
    Garbage = peer(fun(C) -> gen_tcp:send(C, <<"HTTP/1.0 400 Bad Request\r\n\r\n">>) end),
    {error, {tls_alert, {Alert, Text}}} = ssl:connect("127.0.0.1", Garbage, Verify, 3000),
    true = lists:member(Alert, [unexpected_message, protocol_version, record_overflow, decode_error]),
    true = is_list(Text),
    Closing = peer(fun(C) -> gen_tcp:close(C) end),
    {error, closed} = ssl:connect("127.0.0.1", Closing, Verify, 3000),
    Silent = peer(fun(_) -> receive after 1000 -> ok end end),
    T0 = erlang:monotonic_time(millisecond),
    {error, timeout} = ssl:connect("127.0.0.1", Silent, Verify, 300),
    true = erlang:monotonic_time(millisecond) - T0 < 900,
    ok.
