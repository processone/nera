%% SCRATCH_CWD
%% EXPECT: file_sendfile_ok
%% file:sendfile/5 streams part of a raw file to a connected socket, the call
%% cowboy_static makes. Each expectation is also asserted on BEAM: this module
%% runs unchanged under erlc and erl.
-module(file_sendfile).
-export([test/0]).

test() ->
    Data = iolist_to_binary([<<I:16>> || I <- lists:seq(1, 5000)]),
    ok = file:write_file("sendfile.bin", Data),
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}, binary]),
    {ok, S} = gen_tcp:accept(L, 2000),
    {ok, Fd} = file:open("sendfile.bin", [read, raw, binary]),
    {ok, 10000} = file:sendfile(Fd, C, 0, 10000, []),
    {ok, Data} = gen_tcp:recv(S, 10000, 2000),
    {ok, 100} = file:sendfile(Fd, C, 500, 100, [{chunk_size, 32}]),
    Slice = binary:part(Data, 500, 100),
    {ok, Slice} = gen_tcp:recv(S, 100, 2000),
    {ok, 2} = file:sendfile(Fd, C, 9998, 100, []),
    Tail = binary:part(Data, 9998, 2),
    {ok, Tail} = gen_tcp:recv(S, 2, 2000),
    ok = file:close(Fd),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    io:format("file_sendfile_ok~n"),
    halt(0).
