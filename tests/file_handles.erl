%% SCRATCH_CWD
%% EXPECT: file_handles_ok
%% Ranch and the libraries that follow it open raw files and read, write and
%% reposition them. Each expectation here is also asserted on BEAM: this
%% module runs unchanged under erlc and erl.
-module(file_handles).
-export([test/0]).

test() ->
    F = "file_handles.dat",
    modes(F),
    positions(F),
    reads(F),
    appends(F),
    errors(F),
    crlf(F),
    ok = file:delete(F),
    io:format("file_handles_ok~n"),
    ok.

modes(F) ->
    {ok, Fd} = file:open(F, [write, binary]),
    ok = file:write(Fd, [<<"hello\n">>, "wor", $l, <<"d\nlast">>]),
    ok = file:sync(Fd),
    ok = file:datasync(Fd),
    ok = file:close(Fd),
    {ok, <<"hello\nworld\nlast">>} = file:read_file(F),
    %% write alone truncates; read+write does not
    {ok, Fd2} = file:open(F, [read, write, binary]),
    {ok, <<"hello">>} = file:read(Fd2, 5),
    ok = file:close(Fd2),
    {ok, 16} = file_size(F),
    {ok, Fd3} = file:open(F, [write]),
    ok = file:close(Fd3),
    {ok, 0} = file_size(F),
    ok = file:write_file(F, <<"hello\nworld\nlast">>).

file_size(F) ->
    {ok, Fd} = file:open(F, [read]),
    {ok, Size} = file:position(Fd, eof),
    ok = file:close(Fd),
    {ok, Size}.

positions(F) ->
    {ok, Fd} = file:open(F, [read, write, binary]),
    {ok, 0} = file:position(Fd, bof),
    {ok, 6} = file:position(Fd, 6),
    {ok, <<"world">>} = file:read(Fd, 5),
    {ok, 11} = file:position(Fd, cur),
    {ok, 8} = file:position(Fd, {cur, -3}),
    {ok, 16} = file:position(Fd, eof),
    {ok, 14} = file:position(Fd, {eof, -2}),
    {ok, 3} = file:position(Fd, {bof, 3}),
    {error, einval} = file:position(Fd, {bof, -1}),
    {error, badarg} = file:position(Fd, sideways),
    ok = file:close(Fd).

reads(F) ->
    {ok, Fd} = file:open(F, [read, binary]),
    {ok, <<"hello\n">>} = file:read_line(Fd),
    {ok, <<"world\n">>} = file:read_line(Fd),
    {ok, <<"last">>} = file:read_line(Fd),
    eof = file:read_line(Fd),
    eof = file:read(Fd, 1),
    {ok, <<>>} = file:read(Fd, 0),
    {ok, <<"ello">>} = file:pread(Fd, 1, 4),
    eof = file:pread(Fd, 100, 4),
    {ok, [<<"he">>, <<"la">>, eof]} = file:pread(Fd, [{0, 2}, {12, 2}, {99, 1}]),
    ok = file:close(Fd),
    %% without binary, data comes back as a list
    {ok, Fd2} = file:open(F, [read]),
    {ok, "hello\n"} = file:read_line(Fd2),
    {ok, "wor"} = file:read(Fd2, 3),
    ok = file:close(Fd2),
    %% truncate cuts at the current position
    {ok, Fd3} = file:open(F, [read, write, binary]),
    ok = file:pwrite(Fd3, 0, <<"HE">>),
    ok = file:pwrite(Fd3, [{6, <<"WO">>}, {12, <<"LA">>}]),
    {ok, 5} = file:position(Fd3, 5),
    ok = file:truncate(Fd3),
    ok = file:close(Fd3),
    {ok, <<"HEllo">>} = file:read_file(F),
    ok = file:write_file(F, <<"hello\nworld\nlast">>).

appends(F) ->
    {ok, Fd} = file:open(F, [append, binary]),
    ok = file:write(Fd, <<"\nmore">>),
    ok = file:close(Fd),
    {ok, <<"hello\nworld\nlast\nmore">>} = file:read_file(F),
    {error, eexist} = file:open(F, [write, exclusive]),
    ok = file:write_file(F, <<"hello\nworld\nlast">>).

errors(F) ->
    {error, enoent} = file:open("file_handles_missing/none", [read]),
    {error, enoent} = file:open("file_handles_missing", [read]),
    {error, badarg} = file:open(1, [read]),
    {ok, Fd} = file:open(F, [read, binary, raw]),
    %% Windows refuses a write to a file opened for reading as access denied,
    %% and OTP passes that answer on.
    Refused = case os:type() of {win32, _} -> eacces; {unix, _} -> ebadf end,
    {error, Refused} = file:write(Fd, <<"x">>),
    ok = file:close(Fd),
    {error, einval} = file:close(Fd),
    {error, einval} = file:position(Fd, cur),
    {error, einval} = file:read(Fd, 1),
    {error, eisdir} = file:open(".", [read, raw]).

%% read_line turns a CRLF line end into LF.
crlf(F) ->
    ok = file:write_file(F, <<"one\r\ntwo\r\nthree">>),
    {ok, Fd} = file:open(F, [read, binary]),
    {ok, <<"one\n">>} = file:read_line(Fd),
    {ok, <<"two\n">>} = file:read_line(Fd),
    {ok, <<"three">>} = file:read_line(Fd),
    ok = file:close(Fd),
    ok = file:write_file(F, <<"hello\nworld\nlast">>).
