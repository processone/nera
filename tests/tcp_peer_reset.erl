%% SKIP: standalone fixture driven by a loopback peer that aborts with SO_LINGER
%% NERA-622: distinguish passive reset errors and active close notifications.
-module(tcp_peer_reset).
-export([test/0]).

test() ->
    Port = list_to_integer(os:getenv("NERA_TEST_TCP_RESET_PORT")),
    Expected = case os:getenv("NERA_TEST_TCP_RESET_MACOS_FALLBACK") of
        "1" -> einval;
        false -> econnreset
    end,
    ok = passive_reset(Port, Expected),
    ok = active_reset(Port),
    io:format("tcp_peer_reset_ok~n").

passive_reset(Port, Expected) ->
    Socket = connect(Port),
    Parent = self(),
    Reader = spawn_link(fun() -> Parent ! {received, self(), gen_tcp:recv(Socket, 0, 5000)} end),
    try
        ok = await_waiting(Reader, erlang:monotonic_time(millisecond) + 2000),
        %% The external peer does not abort until it reads this byte.
        ok = gen_tcp:send(Socket, <<"P">>),
        receive
            {received, Reader, Result} ->
                {error, Expected} = Result,
                io:format("passive_reset ~w~n", [Result])
        after 5000 -> erlang:error(passive_reset_missing)
        end,
        ok
    after
        gen_tcp:close(Socket)
    end.

active_reset(Port) ->
    Socket = connect(Port),
    try
        ok = inet:setopts(Socket, [{active, once}]),
        ok = gen_tcp:send(Socket, <<"A">>),
        receive
            {tcp_closed, Socket} -> ok;
            Other -> erlang:error({active_reset, Other})
        after 5000 -> erlang:error(active_reset_missing)
        end
    after
        gen_tcp:close(Socket)
    end.

connect(Port) ->
    {ok, Socket} = gen_tcp:connect({127,0,0,1}, Port, [binary, {active, false}]),
    Socket.

await_waiting(Reader, Deadline) ->
    case process_info(Reader, status) of
        {status, waiting} -> ok;
        _ ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true -> erlang:error(reset_reader_did_not_park);
                false -> await_waiting(Reader, Deadline)
            end
    end.
