%% SCRATCH_CWD
%% EXPECT: file_native_limits_ok
%% Where Nera is stricter than BEAM on purpose, so this test does not run on
%% BEAM: a raw file is usable only by the process that opened it, and the
%% `sync` open option is refused. It also holds what BEAM does not offer: a
%% fun as the sendfile sink, and checks on owner ids and chunk sizes.
-module(file_native_limits).
-export([test/0]).

test() ->
    F = "file_native_limits.dat",
    ok = file:write_file(F, <<"hello">>),
    {error, enotsup} = file:open(F, [read, sync]),
    {ok, Fd} = file:open(F, [read, binary]),
    Parent = self(),
    spawn_link(fun() ->
        Parent ! {other, file:read(Fd, 1), file:close(Fd)}
    end),
    receive {other, {error, einval}, {error, einval}} -> ok after 2000 -> exit(no_reply) end,
    {ok, <<"h">>} = file:read(Fd, 1),
    ok = file:close(Fd),
    ok = positional_write_in_append_mode(F),
    ok = metadata_and_sendfile(F),
    ok = file:delete(F),
    io:format("file_native_limits_ok~n"),
    ok.

%% pwrite writes at its offset even when the file was opened for append.
positional_write_in_append_mode(F) ->
    {ok, Fd} = file:open(F, [read, append, binary]),
    ok = file:pwrite(Fd, 0, <<"J">>),
    ok = file:close(Fd),
    {ok, <<"Jello">>} = file:read_file(F),
    ok.

metadata_and_sendfile(F) ->
    {error, einval} = file:change_owner(F, 4294967295),
    {error, einval} = file:change_owner(F, -5),
    {ok, Fd} = file:open(F, [read, binary]),
    Self = self(),
    Sink = fun(Data) -> Self ! {sunk, Data}, ok end,
    {ok, 4} = file:sendfile(Fd, Sink, 1, 4, []),
    receive {sunk, <<"ello">>} -> ok after 2000 -> exit(no_data) end,
    {error, badarg} = file:sendfile(Fd, Sink, 0, 4, [{chunk_size, 0}]),
    {error, badarg} = file:sendfile(Fd, Sink, 0, 4, [{chunk_size, -1}]),
    ok = file:close(Fd).
