-module(tcp_reset_windows).
-export([test/0]).

%% A peer's reset on Windows, as OTP 29 answers it: a waiting receive, a
%% receive beside a parked send and a send after the reset all answer
%% {error, closed}. The peer resets the connection by closing with data it has
%% not read, which Windows answers with a reset rather than a FIN. Other systems
%% answer a reset with econnreset, so the check runs on Windows only.
%% EXPECT: tcp_reset_windows_ok

test() ->
    case os:type() of
        {win32, _} ->
            waiting_receive(),
            receive_beside_parked_send(),
            send_after_reset();
        _ ->
            ok
    end,
    io:format("tcp_reset_windows_ok~n", []),
    ok.

pair() ->
    Options = [binary, {active, false}, {packet, raw}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}} | Options]),
    {ok, Port} = inet:port(Listener),
    {ok, Peer} = gen_tcp:connect({127, 0, 0, 1}, Port, Options),
    {ok, Sock} = gen_tcp:accept(Listener),
    ok = gen_tcp:close(Listener),
    {Peer, Sock}.

%% Closing a socket that holds unread data resets the connection. The
%% parked send below already leaves its peer's buffer unread.
reset(Peer) ->
    ok = gen_tcp:close(Peer).

waiting_receive() ->
    {Peer, Sock} = pair(),
    Parent = self(),
    spawn_link(fun() -> Parent ! {received, gen_tcp:recv(Sock, 0, 5000)} end),
    timer:sleep(200),
    ok = gen_tcp:send(Sock, <<"x">>),
    timer:sleep(100),
    reset(Peer),
    receive
        {received, Result} -> {error, closed} = Result
    after 5000 -> erlang:error(recv_did_not_answer_the_reset)
    end,
    ok = gen_tcp:close(Sock).

%% The peer does not read, so a 64 MiB send parks on the socket; a receive
%% started beside it waits, and the reset answers it.
receive_beside_parked_send() ->
    {Peer, Sock} = pair(),
    Parent = self(),
    spawn_link(fun() -> Parent ! {sent, gen_tcp:send(Sock, binary:copy(<<0>>, 64 * 1024 * 1024))} end),
    timer:sleep(300),
    spawn_link(fun() -> Parent ! {received, gen_tcp:recv(Sock, 0, 5000)} end),
    timer:sleep(200),
    reset(Peer),
    receive
        {received, Result} -> {error, closed} = Result
    after 5000 -> erlang:error(recv_beside_send_did_not_answer_the_reset)
    end,
    %% OTP answers this send ok; its bytes are lost either way, so only the
    %% wait's end is checked here.
    receive {sent, _} -> ok after 5000 -> erlang:error(send_did_not_end) end,
    ok = gen_tcp:close(Sock).

send_after_reset() ->
    {Peer, Sock} = pair(),
    ok = gen_tcp:send(Sock, <<"x">>),
    timer:sleep(100),
    reset(Peer),
    {error, closed} = send_until_closed(Sock, erlang:monotonic_time(millisecond) + 5000),
    ok = gen_tcp:close(Sock).

%% Writes succeed until the reset reaches the socket.
send_until_closed(Sock, Until) ->
    case gen_tcp:send(Sock, binary:copy(<<1>>, 1024)) of
        ok ->
            case erlang:monotonic_time(millisecond) < Until of
                true -> timer:sleep(10), send_until_closed(Sock, Until);
                false -> erlang:error(reset_never_reached_the_socket)
            end;
        Other ->
            Other
    end.
