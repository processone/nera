%% SCRATCH_CWD
%% EXPECT: file_iodata_domain_ok
-module(file_iodata_domain).
-export([test/0]).
test() ->
    Path = "nera_file_iodata_domain_test.txt",
    ok = file:write_file(Path, <<"unchanged">>),
    Write = fun file:write_file/2,
    lists:foreach(fun (Data) ->
            {error, badarg} = file:write_file(Path, Data),
            {error, badarg} = apply_file(write_file, [Path, Data]),
            {error, badarg} = Write(Path, Data),
            {ok, <<"unchanged">>} = file:read_file(Path)
        end, [[256], [-1], [65, invalid], [65 | 7], 65, invalid, [<<1:1>>]]),
    ok = file:write_file(Path, [0, [255, <<"AB">>, []], [67 | <<"D">>]]),
    {ok, <<0, 255, 65, 66, 67, 68>>} = file:read_file(Path),
    ok = file:write_file(Path, []),
    {ok, <<>>} = file:read_file(Path),
    ok = file:delete(Path),
    lists:foreach(fun bad_filename/1, [
        {bad, filename},
        [$a | 7],
        [16#110000],
        <<1:1>>,
        [$a, 0, $b],
        <<"a", 0, "b">>
    ]),
    io:format("file_iodata_domain_ok~n"),
    ok.

bad_filename(Name) ->
    Read = fun file:read_file/1,
    Write = fun file:write_file/2,
    List = fun file:list_dir/1,
    {error, badarg} = file:read_file(Name),
    {error, badarg} = file:write_file(Name, <<"data">>),
    {error, badarg} = file:list_dir(Name),
    {error, badarg} = apply_file(read_file, [Name]),
    {error, badarg} = apply_file(write_file, [Name, <<"data">>]),
    {error, badarg} = apply_file(list_dir, [Name]),
    {error, badarg} = Read(Name),
    {error, badarg} = Write(Name, <<"data">>),
    {error, badarg} = List(Name),
    ok.

apply_file(Function, Args) -> erlang:apply(file, Function, Args).
