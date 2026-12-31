%% EXPECT: tcp_socket_options_ok
-module(tcp_socket_options).
-export([test/0, tos_probe/0]).

%% OTP 29.1.3 is the reference for IPv4 TCP option and local-close answers,
%% independently of how Nera waits on the sockets.

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L),
    ok = refused(S),
    ok = malformed_list(S),
    ok = taken(S),
    ok = defaults(S, L),
    ok = active_order(S),
    ok = option_order(S),
    ok = readback(S),
    ok = tos(S, L),
    ok = gen_tcp:close(S),
    {error, einval} = inet:port(S),
    {error, closed} = gen_tcp:shutdown(S, write),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(L),
    {error, einval} = inet:port(L),
    {error, closed} = gen_tcp:shutdown(L, read),
    io:format("tcp_socket_options_ok~n").

refused(S) ->
    Refused =
        [
            {no_such_option, 1},
            no_such_option,
            inet,
            {ip, {127, 0, 0, 1}},
            {port, 0},
            {backlog, 5},
            {ifaddr, any},
            {tclass, 0},
            {ipv6_v6only, true},
            {sctp_nodelay, true},
            {raw, 1},
            {active},
            {a, b, c},
            42,
            "packet",
            {tos, true},
            {tos, foo}
        ],
    [{Option, {error, einval}} = {Option, inet:setopts(S, [{packet, line}, Option])} ||
        Option <- Refused],
    {ok, [{packet, 0}]} = inet:getopts(S, [packet]),
    InvalidValues = [{nodelay, foo}, {packet, bad}, {active, bad}, {keepalive, 1}, {sndbuf, x}],
    %% In this order the valid packet entry would apply first unless validation
    %% fails before the driver sees the list.
    [{Option, {error, einval}} = {Option, inet:setopts(S, [Option, {packet, line}])} ||
        Option <- InvalidValues],
    {ok, [{packet, 0}]} = inet:getopts(S, [packet]),
    ok.

malformed_list(S) ->
    {bad_generator, invalid_options} = generator_error(S, invalid_options),
    {bad_generator, invalid_tail} = generator_error(S, [{packet, line} | invalid_tail]),
    {ok, [{packet, 0}]} = inet:getopts(S, [packet]),
    ok.

generator_error(S, Options) ->
    try
        inet:setopts(S, Options)
    catch
        error:Reason -> Reason
    end.

taken(S) ->
    ok =
        inet:setopts(S, [
            binary,
            {mode, binary},
            {header, 0},
            {deliver, term},
            {packet_size, 0},
            {read_packets, 5},
            {delay_send, false},
            {high_watermark, 8192},
            {low_watermark, 4096},
            {send_timeout_close, false},
            {priority, 0}
        ]).

option_order(S) ->
    ok =
        inet:setopts(S, [
            {packet, line},
            {packet, raw},
            {send_timeout, 500},
            {send_timeout, infinity},
            {nodelay, true},
            {nodelay, false}
        ]),
    {ok, [{packet, line}, {send_timeout, 500}, {nodelay, true}]} =
        inet:getopts(S, [packet, send_timeout, nodelay]),
    ok.

readback(S) ->
    {
        ok,
        [
            {reuseport, false},
            {show_econnreset, false},
            {read_ahead, true},
            {high_msgq_watermark, 8192}
        ]
    } =
        inet:getopts(S, [reuseport, show_econnreset, read_ahead, high_msgq_watermark]),
    ok =
        inet:setopts(S, [
            {show_econnreset, true},
            {read_ahead, false},
            {high_msgq_watermark, 12000}
        ]),
    {ok, [{show_econnreset, true}, {read_ahead, false}, {high_msgq_watermark, 12000}]} =
        inet:getopts(S, [show_econnreset, read_ahead, high_msgq_watermark]),
    case os:type() of
        {win32, _} -> ok;
        {unix, _} ->
            Values =
                [
                    {reuseport, true},
                    {dontroute, true},
                    {broadcast, true},
                    {ttl, 37},
                    {keepcnt, 6},
                    {keepintvl, 11}
                ],
            ok = inet:setopts(S, Values),
            {ok, Values} = inet:getopts(S, [K || {K, _} <- Values]),
            {ok, [{keepalive, false}]} = inet:getopts(S, [keepalive]),
            ok
    end.

tos(S, L) ->
    case os:type() of
        {win32, _} -> io:format("tcp_socket_options_tos: ~p~n", [tos_results(S, L)]);
        {unix, _} ->
            #{
                initial := {ok, [{tos, 0}]},
                repeated := {ok, {ok, [{tos, 16}]}},
                wide := {ok, {ok, [{tos, 8}]}},
                listener := {ok, {ok, [{tos, 32}]}},
                inherited := {{ok, [{tos, 40}]}, {ok, [{tos, 40}]}},
                connect3 := {ok, [{tos, 24}]},
                connect4 := {ok, [{tos, 48}]}
            } =
                tos_results(S, L),
            ok
    end.

%% OTP delegates IP_TOS to Winsock. This entry isolates its native answer
%% from the rest of the fixture until that answer can be pinned on Windows.
tos_probe() ->
    Ip = {127, 0, 0, 1},
    {ok, L} = gen_tcp:listen(0, [{ip, Ip}, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, S} = gen_tcp:connect(Ip, Port, [{active, false}]),
    Results = tos_results(S, L),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    io:format("~p~n", [Results]).

tos_results(S, L) ->
    Ip = {127, 0, 0, 1},
    {ok, Port} = inet:port(L),
    Initial = inet:getopts(S, [tos]),
    Repeated = set_tos(S, [{tos, 16}, {tos, 24}]),
    Wide = set_tos(S, [{tos, 1 bsl 80 + 8}]),
    Listener = set_tos(L, [{tos, 32}]),
    Connect3 = tos_call(fun () -> gen_tcp:connect(Ip, Port, [{active, false}, {tos, 24}])
            end),
    C3 = tos_client(Connect3, L),
    Connect4 = tos_call(fun () -> gen_tcp:connect(Ip, Port, [{active, false}, {tos, 48}], 2000)
            end),
    #{
        initial => Initial,
        repeated => Repeated,
        wide => Wide,
        listener => Listener,
        connect3 => C3,
        connect4 => tos_client(Connect4, L),
        inherited => tos_inherited(Ip)
    }.

set_tos(S, Options) ->
    Set = inet:setopts(S, Options),
    {Set, inet:getopts(S, [tos])}.

tos_inherited(Ip) ->
    case tos_call(fun () -> gen_tcp:listen(0, [{ip, Ip}, {active, false}, {tos, 40}])
        end) of
        {ok, L} ->
            {ok, Port} = inet:port(L),
            {ok, C} = gen_tcp:connect(Ip, Port, [{active, false}]),
            {ok, A} = gen_tcp:accept(L),
            Result = {inet:getopts(L, [tos]), inet:getopts(A, [tos])},
            ok = gen_tcp:close(C),
            ok = gen_tcp:close(A),
            ok = gen_tcp:close(L),
            Result;
        Error -> Error
    end.

tos_client({ok, C}, L) ->
    {ok, A} = gen_tcp:accept(L),
    Client = inet:getopts(C, [tos]),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(A),
    Client;
tos_client(Error, _L) -> Error.

tos_call(Fun) ->
    try
        Fun()
    catch
        Class:Reason -> {raised, Class, Reason}
    end.

defaults(S, L) ->
    {ok, [{buffer, 9216}]} = inet:getopts(S, [buffer]),
    {ok, [{buffer, 9216}]} = inet:getopts(L, [buffer]),
    {ok, []} = inet:getopts(S, [read_packets]),
    {ok, [{packet, 0}, {mode, binary}]} = inet:getopts(S, [packet, read_packets, mode]),
    ok.

active_order(S) ->
    Lists =
        [
            {[{active, true}, {active, false}], true},
            {[{active, false}, {active, true}], false},
            {[{active, once}, {active, true}], once},
            {[{active, true}, {active, once}], true},
            {[{active, false}, {active, once}, {active, true}], false}
        ],
    [{Options, {ok, [{active, Mode}]}} = {Options, begin
                    ok = inet:setopts(S, Options),
                    Read = inet:getopts(S, [active]),
                    ok = inet:setopts(S, [{active, false}]),
                    Read
                end} || {Options, Mode} <- Lists],
    ok.
