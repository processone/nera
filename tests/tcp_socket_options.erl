%% EXPECT: tcp_socket_options_ok
-module(tcp_socket_options).
-export([test/0, tos_probe/0]).

%% OTP 29.1.3 is the reference for IPv4 TCP option and local-close answers,
%% independently of how Nera waits on the sockets.

test() ->
    Cases = [{refused, fun (S, _, _) -> refused(S)
                end}, {malformed_list, fun (S, _, _) -> malformed_list(S)
                end}, {taken, fun (S, _, _) -> taken(S)
                end}, {defaults, fun (S, L, _) -> defaults(S, L)
                end}, {active_order, fun (S, _, _) -> active_order(S)
                end}, {option_order, fun (S, _, _) -> option_order(S)
                end}, {driver_readback, fun (S, _, _) -> driver_readback(S)
                end}, {kernel_readback, fun (S, _, _) -> kernel_readback(S)
                end}, {tos, fun (S, L, _) -> tos(S, L)
                end}, {after_close, fun (S, L, _) -> after_close(S, L)
                end}, {without_descriptor, fun without_descriptor/3}],
    [] = [Failure || {Name, Check} <- Cases, Failure <- check_case(Name, Check)],
    io:format("tcp_socket_options_ok~n").

%% Independent sockets let one bad answer neither change the next case's
%% state nor hide its result when verifying against the unchanged runtime.
check_case(Name, Check) ->
    try
        with_sockets(Check)
    of
        ok -> []
    catch
        Class:Reason -> [{Name, Class, Reason}]
    end.

with_sockets(Check) ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L),
    try
        Check(S, L, C)
    after
        ok = gen_tcp:close(S),
        ok = gen_tcp:close(C),
        ok = gen_tcp:close(L)
    end.

after_close(S, L) ->
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    {{error, einval}, {error, closed}, {error, einval}, {error, closed}} =
        {inet:port(S), gen_tcp:shutdown(S, write), inet:port(L), gen_tcp:shutdown(L, read)},
    ok.

without_descriptor(S, _L, C) ->
    ok = gen_tcp:shutdown(C, write),
    {error, closed} = gen_tcp:recv(S, 0, 2000),
    {{ok, []}, {error, einval}} = {inet:getopts(S, [ttl]), inet:setopts(S, [{ttl, 37}])},
    ok.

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
    Expected = {[{Opt, {error, einval}} || Opt <- InvalidValues], {ok, [{packet, 0}]}},
    Expected =
        {
            [{Opt, inet:setopts(S, [Opt, {packet, line}])} || Opt <- InvalidValues],
            inet:getopts(S, [packet])
        },
    ok.

malformed_list(S) ->
    {{bad_generator, invalid_options}, {bad_generator, invalid_tail}} =
        {generator_error(S, invalid_options), generator_error(S, [{packet, line} | invalid_tail])},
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

driver_readback(S) ->
    Defaults =
        [
            {reuseport, false},
            {show_econnreset, false},
            {read_ahead, true},
            {high_msgq_watermark, 8192}
        ],
    Before = read_individually(S, Defaults),
    Updated = [{show_econnreset, true}, {read_ahead, false}, {high_msgq_watermark, 12000}],
    ok = inet:setopts(S, Updated),
    After = read_individually(S, Updated),
    {Defaults, Updated} = {Before, After},
    ok.

kernel_readback(S) ->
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
            {Values, {ok, [{keepalive, false}]}} =
                {read_individually(S, Values), inet:getopts(S, [keepalive])},
            ok
    end.

read_individually(S, Options) -> [case inet:getopts(S, [K]) of
            {ok, [{K, Value}]} -> {K, Value};
            Error -> {K, Error}
        end || {K, _} <- Options].

tos(S, L) ->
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
    ok.

%% Keep this entry usable on a native OTP installation without Nera.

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
