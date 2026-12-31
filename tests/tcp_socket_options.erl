%% EXPECT: tcp_socket_options_ok
-module(tcp_socket_options).
-export([test/0]).

%% Intent: inet:setopts/2 and inet:getopts/2 on a connected TCP socket and its
%% listener answer as OTP's do: setopts refuses an option OTP does not take
%% with {error, einval} and changes nothing, sets tos on the descriptor, and
%% applies a list of active modes last to first, so the first one decides;
%% getopts answers buffer 9216 and leaves out read_packets, which OTP reports
%% only for UDP. Every expected value is what OTP 29.1.3 answers to the same
%% steps.

test() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127,0,0,1}}, binary, {active, false}]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    {ok, S} = gen_tcp:accept(L, 2000),
    ok = refused(S),
    ok = taken(S),
    ok = tos(S, L),
    ok = defaults(S, L),
    ok = active_order(S),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(L),
    io:format("tcp_socket_options_ok~n").

%% Names prim_inet does not encode, listen and connect options, IPv6 and SCTP
%% options, other shapes and a tos that is not an integer. The packet option
%% before each one is not applied either.
refused(S) ->
    Refused = [{no_such_option, 1}, no_such_option, inet, {ip, {127,0,0,1}}, {port, 0},
               {backlog, 5}, {ifaddr, any}, {tclass, 0}, {ipv6_v6only, true},
               {sctp_nodelay, true}, {raw, 1}, {active}, {a, b, c}, 42, "packet",
               {tos, true}, {tos, foo}],
    [{Option, {error, einval}} = {Option, inet:setopts(S, [{packet, line}, Option])}
     || Option <- Refused],
    {ok, [{packet, 0}]} = inet:getopts(S, [packet]),
    ok.

%% Options OTP takes that this runtime does not model are accepted.
taken(S) ->
    ok = inet:setopts(S, [binary, {mode, binary}, {header, 0}, {deliver, term},
                          {packet_size, 0}, {read_packets, 5}, {delay_send, false},
                          {high_watermark, 8192}, {low_watermark, 4096},
                          {send_timeout_close, false}, {priority, 0},
                          {show_econnreset, false}, {keepintvl, 10}]),
    ok.

%% The low 32 bits of a larger integer are set. Which values the system takes
%% is its own rule; these are taken on Linux and macOS.
tos(S, L) ->
    {ok, [{tos, 0}]} = inet:getopts(S, [tos]),
    ok = inet:setopts(S, [{tos, 16}]),
    {ok, [{tos, 16}]} = inet:getopts(S, [tos]),
    ok = inet:setopts(S, [{tos, (1 bsl 40) + 8}]),
    {ok, [{tos, 8}]} = inet:getopts(S, [tos]),
    {ok, [{tos, 0}]} = inet:getopts(L, [tos]),
    ok = inet:setopts(L, [{tos, 32}]),
    {ok, [{tos, 32}]} = inet:getopts(L, [tos]),
    ok.

defaults(S, L) ->
    {ok, [{buffer, 9216}]} = inet:getopts(S, [buffer]),
    {ok, [{buffer, 9216}]} = inet:getopts(L, [buffer]),
    {ok, []} = inet:getopts(S, [read_packets]),
    {ok, [{packet, 0}, {mode, binary}]} = inet:getopts(S, [packet, read_packets, mode]),
    ok.

active_order(S) ->
    Lists = [{[{active, true}, {active, false}], true},
             {[{active, false}, {active, true}], false},
             {[{active, once}, {active, true}], once},
             {[{active, true}, {active, once}], true},
             {[{active, false}, {active, once}, {active, true}], false}],
    [{Options, {ok, [{active, Mode}]}} =
         {Options, begin
                       ok = inet:setopts(S, Options),
                       Read = inet:getopts(S, [active]),
                       ok = inet:setopts(S, [{active, false}]),
                       Read
                   end}
     || {Options, Mode} <- Lists],
    ok.
