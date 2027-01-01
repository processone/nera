%% SCRATCH_CWD
%% EXPECT: inet_sockets_ok
%% The inet and gen_tcp calls Ranch, Cowboy and the HTTP clients make beyond
%% listen/accept/send/recv: addresses, options, counters, half-close, unread
%% data, accept and connect timeouts, name lookup and timers. Each expectation
%% is also asserted on BEAM except the cases whose comment says Nera only.
-module(inet_sockets).
-export([test/0]).

test() ->
    ok = connection(),
    ok = accept_timeout(),
    ok = lookups(),
    ok = timers(),
    ok = misc(),
    ok = addresses(),
    ok = counters(),
    ok = queued_accept(),
    ok = connect_expiry(),
    ok = connect_deadline_cleanup(),
    ok = connect_race_cleanup(),
    ok = udp_ownership(),
    ok = option_errors(),
    io:format("inet_sockets_ok~n"),
    halt(0).

connection() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, {{127, 0, 0, 1}, Port}} = inet:sockname(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}, binary], 2000),
    {ok, S} = gen_tcp:accept(L, 2000),
    {ok, {{127, 0, 0, 1}, Port}} = inet:peername(C),
    {ok, {{127, 0, 0, 1}, ClientPort}} = inet:peername(S),
    {ok, {{127, 0, 0, 1}, ClientPort}} = inet:sockname(C),
    {ok, [{active, false}, {packet, 0}, {mode, binary}]} =
        inet:getopts(S, [active, packet, mode]),
    ok = inet:setopts(S, [{nodelay, true}, {keepalive, true}]),
    {ok, [{nodelay, true}, {keepalive, true}]} = inet:getopts(S, [nodelay, keepalive]),
    {error, einval} = inet:getopts(S, [no_such_option]),
    ok = gen_tcp:send(C, <<"hello">>),
    {ok, <<"hello">>} = gen_tcp:recv(S, 5, 2000),
    {ok, Sent} = inet:getstat(C, [send_oct, send_cnt]),
    [{send_oct, 5}, {send_cnt, 1}] = Sent,
    {ok, [{recv_oct, 5}, {recv_cnt, RecvCnt}]} = inet:getstat(S, [recv_oct, recv_cnt]),
    true = RecvCnt >= 1,
    {ok, All} = inet:getstat(S),
    [recv_oct, recv_cnt, recv_max, recv_avg, recv_dvi,
     send_oct, send_cnt, send_max, send_avg, send_pend] = [K || {K, _} <- All],
    ok = gen_tcp:unrecv(S, <<"ab">>),
    {ok, <<"ab">>} = gen_tcp:recv(S, 2, 2000),
    ok = gen_tcp:shutdown(C, write),
    ok = gen_tcp:send(S, <<"late">>),
    {ok, <<"late">>} = gen_tcp:recv(C, 4, 2000),
    {error, closed} = gen_tcp:recv(S, 1, 2000),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    {error, _} = inet:peername(L),
    ok.

accept_timeout() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {error, timeout} = gen_tcp:accept(L, 50),
    Parent = self(),
    spawn_link(fun() ->
        receive after 100 -> ok end,
        {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
        ok = gen_tcp:send(C, <<"x">>),
        Parent ! {sent, self()},
        receive stop -> gen_tcp:close(C) end
    end),
    {ok, S} = gen_tcp:accept(L, 5000),
    {ok, <<"x">>} = gen_tcp:recv(S, 1, 2000),
    ok = gen_tcp:controlling_process(S, self()),
    Client = receive {sent, Pid} -> Pid after 2000 -> exit(no_client) end,
    {error, timeout} = gen_tcp:accept(L, 0),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    {error, closed} = gen_tcp:accept(L, 10),
    Client ! stop,
    %% Nothing listens any more. macOS sometimes answers a connect that races
    %% the listener's teardown with a reset instead of a refusal; both reject it.
    %% Windows retries a refused loopback connect for about 2 s before it
    %% answers, so the wait leaves room for that.
    {error, Why} = gen_tcp:connect({127, 0, 0, 1}, Port, [], 10000),
    true = lists:member(Why, [econnrefused, econnreset]),
    ok.

lookups() ->
    {ok, {127, 0, 0, 1}} = inet:getaddr("127.0.0.1", inet),
    {ok, {1, 2, 3, 4}} = inet:getaddr({1, 2, 3, 4}, inet),
    {ok, [{1, 2, 3, 4}]} = inet:getaddrs({1, 2, 3, 4}, inet),
    {ok, Local} = inet:getaddrs("localhost", inet),
    true = lists:member({127, 0, 0, 1}, Local),
    {ok, {127, 0, 0, 1}} = inet:getaddr(localhost, inet),
    {error, nxdomain} = inet:getaddr("no-such-host.invalid", inet),
    {ok, Host} = inet:gethostbyname("localhost"),
    hostent = element(1, Host),
    true = lists:member({127, 0, 0, 1}, element(6, Host)),
    ok = unhinted_addrinfo("80", 80),
    ok = unhinted_addrinfo("0", 0),
    ok = unhinted_addrinfo("65535", 65535),
    ok = unhinted_addrinfo(undefined, 0),
    ok.

unhinted_addrinfo(Service, Port) ->
    Addr = #{family => inet, addr => {127, 0, 0, 1}, port => Port},
    {ok, Infos} = net:getaddrinfo("127.0.0.1", Service),
    case os:type() of
        {win32, _} -> [#{family := inet, socktype := any, protocol := ip, addr := Addr}] = Infos;
        _ ->
            [#{protocol := tcp, addr := Addr}] =
                [Info || #{family := inet, socktype := stream} = Info <- Infos]
    end,
    ok.

timers() ->
    false = inet:start_timer(infinity),
    infinity = inet:timeout(false),
    false = inet:stop_timer(false),
    Timer = inet:start_timer(60000),
    Left = inet:timeout(Timer),
    true = is_integer(Left) andalso Left > 0 andalso Left =< 60000,
    Cancelled = inet:stop_timer(Timer),
    true = is_integer(Cancelled) andalso Cancelled > 0 andalso Cancelled =< 60000,
    0 = inet:timeout(Timer),
    %% a delivered timeout is flushed by stop_timer; a stopped one never arrives
    Fired = inet:start_timer(0),
    receive after 50 -> ok end,
    false = inet:stop_timer(Fired),
    receive {timeout, Fired, inet} -> exit(timeout_not_flushed) after 0 -> ok end,
    Second = inet:start_timer(10),
    true = is_integer(inet:stop_timer(Second)),
    receive {timeout, Second, inet} -> exit(stopped_timer_fired) after 100 -> ok end,
    Delivered = inet:start_timer(10),
    {timeout, Delivered, inet} = receive {timeout, Delivered, inet} = M -> M after 2000 -> exit(no_timeout) end,
    ok.

misc() ->
    "connection refused" = inet:format_error(econnrefused),
    "invalid port state" = inet:format_error(exbadport),
    {ok, [_ | _]} = inet:gethostname(),
    [_ | _] = inet_db:gethostname(),
    [native] = inet_db:res_option(lookup),
    {ok, Interfaces} = inet:getifaddrs(),
    [Loopback] = [Fields || {_, Fields} <- Interfaces,
                            lists:member({addr, {127, 0, 0, 1}}, Fields)],
    %% As in OTP, the loopback interface lists ::1 beside 127.0.0.1, and each
    %% interface lists its flags first and any hardware address last.
    true = lists:member({addr, {0, 0, 0, 0, 0, 0, 0, 1}}, Loopback),
    true = lists:all(fun({_, [{flags, _} | Fields]}) ->
                             {_, Hwaddrs} = lists:splitwith(fun({Key, _}) -> Key =/= hwaddr end,
                                                            Fields),
                             lists:all(fun({Key, _}) -> Key =:= hwaddr end, Hwaddrs)
                     end, Interfaces),
    true = lists:any(fun({_, Fields}) -> lists:keymember(hwaddr, 1, Fields) end, Interfaces),
    Data = binary:copy(<<"nera interop ">>, 100),
    Zlib = zlib:compress(Data),
    true = byte_size(Zlib) < byte_size(Data),
    Data = inflate(Zlib, 15),
    Gzip = zlib:gzip(Data),
    %% A gzip member is a 10-byte header, raw deflate data and an 8-byte trailer
    %% ending in the input size.
    <<16#1f, 16#8b, 8, _:7/binary, Rest/binary>> = Gzip,
    Deflated = binary:part(Rest, 0, byte_size(Rest) - 8),
    Size = byte_size(Data),
    <<_:4/binary, Size:32/little>> = binary:part(Rest, byte_size(Rest), -8),
    Data = inflate(Deflated, -15),
    ok.

inflate(Compressed, WindowBits) ->
    Z = zlib:open(),
    ok = zlib:inflateInit(Z, WindowBits),
    Out = iolist_to_binary(zlib:inflate(Z, Compressed)),
    ok = zlib:inflateEnd(Z),
    zlib:close(Z),
    Out.

%% Strict and scoped address parsing, as OTP does it.
addresses() ->
    {ok, {1, 2, 3, 4}} = inet:parse_ipv4_address("1.2.3.4"),
    {ok, {1, 2, 0, 3}} = inet:parse_ipv4_address("1.2.3"),
    {error, einval} = inet:parse_ipv4_address("1.2.3.4.5"),
    {error, einval} = inet:parse_ipv4_address("1.2.3.256"),
    {ok, {0, 0, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("::1"),
    {ok, {0, 0, 0, 0, 0, 65535, 258, 772}} = inet:parse_ipv6_address("1.2.3.4"),
    {ok, {0, 0, 0, 0, 0, 65535, 258, 772}} = inet:parse_ipv6_address("::ffff:1.2.3.4"),
    {error, einval} = inet:parse_ipv6_address("1::2::3"),
    {error, einval} = inet:parse_ipv6_address("12345::"),
    {ok, {16#fe80, 0, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("fe80::1%"),
    {ok, {16#fe80, 0, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("fe80::1%eth0"),
    {ok, {16#fe80, 0, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("fe80::1%7"),
    {ok, {16#fe80, 7, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("fe80::1%07"),
    {ok, {16#ff02, 300, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6strict_address("ff02::1%0300"),
    {ok, {16#fe80, 7, 0, 0, 0, 0, 0, 1}} = inet:parse_address("fe80::1%007"),
    {error, einval} = inet:parse_ipv6_address("fe80::1%0eth"),
    {error, einval} = inet:parse_ipv6_address("fe80::1%065536"),
    {error, einval} = inet:parse_ipv6_address("fe90::1%01"),
    {error, einval} = inet:parse_ipv6_address("fe80:1::1%07"),
    {error, einval} = inet:parse_ipv6strict_address("fe80:1::1%eth0"),
    {error, einval} = inet:parse_address("ff02:5::1%"),
    {ok, {16#fe80, 1, 0, 0, 0, 0, 0, 1}} = inet:parse_ipv6_address("fe80:1::1"),
    {error, einval} = inet:parse_ipv6_address("::1%1"),
    "fe80::1%07" = inet:ntoa({16#fe80, 7, 0, 0, 0, 0, 0, 1}),
    "ff02::1%0300" = inet:ntoa({16#ff02, 300, 0, 0, 0, 0, 0, 1}),
    "fe80::%03" = inet:ntoa({16#fe80, 3, 0, 0, 0, 0, 0, 0}),
    "fe80::1" = inet:ntoa({16#fe80, 0, 0, 0, 0, 0, 0, 1}),
    "fe81:1::1" = inet:ntoa({16#fe81, 1, 0, 0, 0, 0, 0, 1}),
    "::1" = inet:ntoa({0, 0, 0, 0, 0, 0, 0, 1}),
    "1.2.3.4" = inet:ntoa({1, 2, 3, 4}),
    {error, eafnosupport} = inet:getaddrs({1, 2, 3, 4}, inet6),
    {error, einval} = inet:getaddrs({1, 2, 3, 4, 5}, inet),
    {ok, [{0, 0, 0, 0, 0, 0, 0, 1}]} = inet:getaddrs({0, 0, 0, 0, 0, 0, 0, 1}, inet6),
    ok = tcp_modules(),
    ok.

%% Counters hold the bytes of each direction, summed across several reads.
counters() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}, binary]),
    {ok, S} = gen_tcp:accept(L, 2000),
    ok = gen_tcp:send(C, <<"abcdef">>),
    {ok, <<"abc">>} = gen_tcp:recv(S, 3, 2000),
    {ok, <<"def">>} = gen_tcp:recv(S, 3, 2000),
    {ok, [{recv_oct, 6}]} = inet:getstat(S, [recv_oct]),
    {ok, [{send_oct, 6}, {send_cnt, 1}]} = inet:getstat(C, [send_oct, send_cnt]),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    ok.

%% Connections that finished before accept is called are taken in order.
queued_accept() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, C1} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    {ok, C2} = gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}]),
    ok = gen_tcp:send(C1, <<"1">>),
    ok = gen_tcp:send(C2, <<"2">>),
    {ok, S1} = gen_tcp:accept(L, 2000),
    {ok, S2} = gen_tcp:accept(L, 2000),
    {ok, <<"1">>} = gen_tcp:recv(S1, 1, 2000),
    {ok, <<"2">>} = gen_tcp:recv(S2, 1, 2000),
    {error, timeout} = gen_tcp:accept(L, 0),
    [ok = gen_tcp:close(X) || X <- [C1, C2, S1, S2, L]],
    ok.

%% A connect that nobody answers ends at its deadline with timeout. A loopback
%% listener with a backlog of 0 that never accepts stops answering once its
%% queue is full. Linux drops the attempts, so there a connect must expire
%% near the 300 ms asked for and a reset fails the test. macOS runners have
%% shown both a drop and a reset, so there either is valid: a drop must still
%% expire near the deadline, and a reset is a refusal, not an expiry.
connect_expiry() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {backlog, 0}, {active, false}]),
    {ok, Port} = inet:port(L),
    {Held, Outcome} = fill_queue(Port, [], 400),
    case {Outcome, filelib:is_dir("/proc/self")} of
        {{timeout, Elapsed}, _} -> true = Elapsed >= 250 andalso Elapsed < 5000;
        {{error, econnreset}, false} -> ok
    end,
    [ok = gen_tcp:close(C) || C <- Held],
    ok = gen_tcp:close(L),
    ok.

%% A connect that gives up at its deadline leaves nothing open: one the kernel
%% finishes afterwards is closed, so the listener's peer sees EOF. With a zero
%% deadline the call usually returns before the connect starts, so the
%% listener may see no connection at all; a connect that finishes first is a
%% valid result and is closed here.
connect_deadline_cleanup() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    case gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}], 0) of
        {ok, C} -> ok = gen_tcp:close(C);
        {error, timeout} ->
            case gen_tcp:accept(L, 500) of
                {error, timeout} -> ok;
                {ok, S} ->
                    {error, closed} = gen_tcp:recv(S, 1, 5000),
                    ok = gen_tcp:close(S)
            end
    end,
    ok = gen_tcp:close(L),
    ok.

fill_queue(_Port, _Held, 0) -> exit(queue_never_filled);
fill_queue(Port, Held, Left) ->
    Start = erlang:monotonic_time(millisecond),
    case gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}], 300) of
        {ok, C} -> fill_queue(Port, [C | Held], Left - 1);
        {error, timeout} -> {Held, {timeout, erlang:monotonic_time(millisecond) - Start}};
        {error, econnreset} -> {Held, {error, econnreset}}
    end.

%% Only the owner hands a datagram socket over, and only to a live process.
udp_ownership() ->
    {ok, A} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    {ok, B} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    {ok, {_, PortB}} = inet:sockname(B),
    {error, enotconn} = inet:peername(A),
    ok = gen_udp:connect(A, {127, 0, 0, 1}, PortB),
    {ok, {{127, 0, 0, 1}, PortB}} = inet:peername(A),
    Dead = spawn(fun() -> ok end),
    Ref = erlang:monitor(process, Dead),
    receive {'DOWN', Ref, _, _, _} -> ok end,
    {error, _} = gen_udp:controlling_process(A, Dead),
    Parent = self(),
    spawn_link(fun() ->
        Parent ! {other, gen_udp:controlling_process(A, self())}
    end),
    receive {other, {error, _}} -> ok after 2000 -> exit(no_reply) end,
    ok = gen_udp:close(A),
    ok = gen_udp:close(B),
    ok = udp_owner_exit(),
    ok = udp_idle_waiters(),
    ok = udp_handoff_races_exit(100).

%% A socket handed to a process closes when that process exits.
udp_owner_exit() ->
    {ok, S} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    Owner = spawn(fun() -> receive stop -> ok end end),
    ok = gen_udp:controlling_process(S, Owner),
    {error, _} = gen_udp:controlling_process(S, self()),
    Ref = erlang:monitor(process, Owner),
    Owner ! stop,
    receive {'DOWN', Ref, _, _, _} -> ok end,
    {error, closed} = gen_udp:recv(S, 0, 1000),
    ok.

%% Connects raced against tiny deadlines, so the result lands before, on or
%% after the deadline. Whatever the outcome, a connect that returned timeout
%% leaves no open connection behind (the listener sees it closed) and each one
%% that returned ok is a live connection the caller owns.
connect_race_cleanup() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary, {backlog, 256}]),
    {ok, Port} = inet:port(L),
    Results = [gen_tcp:connect({127, 0, 0, 1}, Port, [binary, {active, false}], T)
               || T <- lists:duplicate(20, 0) ++ lists:duplicate(20, 1) ++ lists:duplicate(20, 3)],
    Live = [S || {ok, S} <- Results],
    [{error, timeout} = R || R <- Results, element(1, R) =/= ok],
    Accepted = accept_all(L, []),
    Open = [A || A <- Accepted, gen_tcp:recv(A, 0, 50) =:= {error, timeout}],
    Count = length(Live),
    Count = length(Open),
    [ok = gen_tcp:close(X) || X <- Live ++ Accepted],
    ok = gen_tcp:close(L),
    ok.

accept_all(L, Acc) ->
    case gen_tcp:accept(L, 200) of
        {ok, A} -> accept_all(L, [A | Acc]);
        {error, timeout} -> Acc
    end.

%% Many idle infinite receives hold no worker: file and timed socket calls
%% still answer, and killing the waiters closes their sockets, owner-exit
%% cleanup included. A waiting process is killed while inside recv.
udp_idle_waiters() ->
    Parent = self(),
    Waiters = [begin
        {ok, S} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
        {ok, {_, Port}} = inet:sockname(S),
        Pid = spawn(fun() ->
            Parent ! {ready, self()},
            Parent ! {result, self(), gen_udp:recv(S, 0, infinity)}
        end),
        ok = gen_udp:controlling_process(S, Pid),
        {Pid, S, Port}
    end || _ <- lists:seq(1, 80)],
    [receive {ready, Pid} -> ok after 5000 -> exit(no_waiter) end || {Pid, _, _} <- Waiters],
    {ok, Probe} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    {error, timeout} = gen_udp:recv(Probe, 0, 50),
    ProbeFile = "udp_idle_probe.dat",
    ok = file:write_file(ProbeFile, <<"x">>),
    {ok, <<"x">>} = file:read_file(ProbeFile),
    ok = file:delete(ProbeFile),
    {Pid1, S1, Port1} = hd(Waiters),
    ok = gen_udp:send(Probe, {127, 0, 0, 1}, Port1, <<"ping">>),
    receive
        {result, Pid1, {ok, {{127, 0, 0, 1}, _, <<"ping">>}}} -> ok;
        {result, Pid1, Other} -> exit({waiter_got, Other})
    after 2000 -> exit(waiter_kept_waiting) end,
    [begin
         R = erlang:monitor(process, Pid),
         exit(Pid, kill),
         receive {'DOWN', R, _, _, _} -> ok after 2000 -> exit(not_killed) end
     end || {Pid, _, _} <- tl(Waiters)],
    %% the killed waiters' sockets are gone: their ports can be bound again.
    %% DOWN announces the owner's exit; the readiness thread drops the
    %% descriptor afterwards, so the port is free some time after DOWN and the
    %% rebind waits for it, up to a deadline.
    [rebind(Port, erlang:monotonic_time(millisecond) + 2000) || {_, _, Port} <- tl(Waiters)],
    _ = S1,
    ok = gen_udp:close(Probe),
    ok.

rebind(Port, Deadline) ->
    case gen_udp:open(Port, [binary, {ip, {127, 0, 0, 1}}, {active, false}]) of
        {ok, Again} -> ok = gen_udp:close(Again);
        {error, eaddrinuse} ->
            true = erlang:monotonic_time(millisecond) < Deadline,
            timer:sleep(5),
            rebind(Port, Deadline)
    end.

%% Options asked for at listen time and with setopts take effect, and a socket
%% that is gone reports einval. Nera does not turn reuseaddr on for Windows
%% sockets, where it would let another process take a port in use, so only
%% the other platforms are asked to show it.
option_errors() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {reuseaddr, false}, {active, false}]),
    case os:getenv("OS") of
        "Windows_NT" -> ok;
        _ ->
            {ok, [{reuseaddr, false}]} = inet:getopts(L, [reuseaddr]),
            ok = inet:setopts(L, [{reuseaddr, true}]),
            {ok, [{reuseaddr, true}]} = inet:getopts(L, [reuseaddr])
    end,
    ok = gen_tcp:close(L),
    {error, einval} = inet:setopts(L, [{nodelay, true}]),
    ok.

%% Explicit family choices beat the family of an address; without one the last
%% {ip, Address} or {ifaddr, Address} decides, and the Address argument comes
%% first.
tcp_modules() ->
    V4 = {1, 2, 3, 4},
    V6 = {0, 0, 0, 0, 0, 0, 0, 1},
    {inet_tcp, [{ip, V6}]} = inet:tcp_module([{ip, V6}, inet]),
    {inet_tcp, [{ip, V6}]} = inet:tcp_module([inet, {ip, V6}]),
    {inet6_tcp, [{ip, V6}]} = inet:tcp_module([{ip, V6}]),
    {inet6_tcp, [{ip, V4}, {ip, V6}]} = inet:tcp_module([{ip, V4}, {ip, V6}]),
    {inet_tcp, [{ip, V6}, {ip, V4}]} = inet:tcp_module([{ip, V6}, {ip, V4}]),
    {inet6_tcp, [{ifaddr, V4}, {ip, V6}]} = inet:tcp_module([{ifaddr, V4}, {ip, V6}]),
    {inet6_tcp, []} = inet:tcp_module([inet6, inet]),
    {inet_tcp, []} = inet:tcp_module([inet, inet6]),
    {local_tcp, []} = inet:tcp_module([local]),
    {foo, []} = inet:tcp_module([inet, {tcp_module, foo}]),
    {b, []} = inet:tcp_module([{tcp_module, a}, {tcp_module, b}]),
    {inet_tcp, [{ip, any}]} = inet:tcp_module([{ip, any}], V6),
    {inet6_tcp, [binary]} = inet:tcp_module([binary], V6),
    {local_tcp, [binary]} = inet:tcp_module([binary], {local, "x"}),
    {inet_tcp, [binary]} = inet:tcp_module([binary], V4),
    {inet_tcp, [{ip, V4}]} = inet:tcp_module([{ip, V4}], V6),
    Map6 = #{family => inet6, addr => V6, port => 0},
    Map4 = #{family => inet, addr => V4, port => 0},
    {inet6_tcp, []} = inet:tcp_module([], Map6),
    {inet_tcp, []} = inet:tcp_module([], Map4),
    {inet6_tcp, [{ifaddr, Map6}]} = inet:tcp_module([{ifaddr, Map6}]),
    {inet_tcp, [{ifaddr, Map4}]} = inet:tcp_module([{ifaddr, Map4}], V6),
    {inet_tcp, [{ifaddr, Map6}]} = inet:tcp_module([inet, {ifaddr, Map6}]),
    ok.

handoff_closed_errors() ->
    case code:which(nera_wait) of
        non_existing -> [closed, einval];
        _ -> [closed]
    end.

%% A socket handed to a process that is exiting is either refused or closed
%% with it, never left open under a dead owner. Each round hands it over while
%% the target exits and then looks at the socket.
udp_handoff_races_exit(0) -> ok;
udp_handoff_races_exit(N) ->
    {ok, S} = gen_udp:open(0, [binary, {ip, {127, 0, 0, 1}}, {active, false}]),
    Target = spawn(fun() -> receive stop -> ok end end),
    Ref = erlang:monitor(process, Target),
    spawn(fun() -> Target ! stop end),
    Handed = gen_udp:controlling_process(S, Target),
    receive {'DOWN', Ref, _, _, _} -> ok end,
    case Handed of
        ok ->
            %% Only BEAM may answer einval for a port closed by its owner's
            %% exit; Nera promises closed, as udp_owner_exit/0 checks.
            {error, Why} = gen_udp:recv(S, 0, 1000),
            true = lists:member(Why, handoff_closed_errors());
        {error, _} -> ok = gen_udp:close(S)
    end,
    udp_handoff_races_exit(N - 1).
