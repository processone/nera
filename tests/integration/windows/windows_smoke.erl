%% Stage 1 exercises small native programs without claiming Windows parity.
-module(windows_smoke).
-export([start/0]).

start() ->
    io:format("Hello from nera!~n"),
    #{host := <<"example.test">>} = uri_string:parse(<<"https://example.test/status">>),
    Parent = self(),
    Pid = spawn_link(fun() -> Parent ! {started, self()} end),
    receive {started, Pid} -> io:format("process message received~n")
    after 5000 -> error(no_process_message) end,
    Started = erlang:monotonic_time(millisecond),
    receive after 25 -> ok end,
    true = erlang:monotonic_time(millisecond) - Started >= 15,
    io:format("receive timeout fired~n"),
    ok = file:write_file("status.txt", <<"ready\n">>),
    {ok, <<"ready\n">>} = file:read_file("status.txt"),
    io:format("file round trip: ready~n"),
    ok = echo(),
    io:format("tcp echo: STATUS~n").

echo() ->
    Payload = <<"STATUS\r\n">>,
    Opts = [binary, {active, false}],
    {ok, Listener} = gen_tcp:listen(0, [{ip, {127,0,0,1}} | Opts]),
    {ok, Port} = inet:port(Listener),
    {ok, Client} = gen_tcp:connect({127,0,0,1}, Port, Opts),
    {ok, Server} = gen_tcp:accept(Listener),
    try
        ok = gen_tcp:send(Client, Payload),
        {ok, Payload} = gen_tcp:recv(Server, byte_size(Payload), 5000),
        ok = gen_tcp:send(Server, Payload),
        {ok, Payload} = gen_tcp:recv(Client, byte_size(Payload), 5000),
        ok
    after
        gen_tcp:close(Server),
        gen_tcp:close(Client),
        gen_tcp:close(Listener)
    end.
