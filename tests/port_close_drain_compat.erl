-module(port_close_drain_compat).
-export([test/0]).

test() ->
    Base = "port_close_drain_" ++ os:getpid(),
    Explicit = Base ++ "_explicit.txt",
    OwnerExit = Base ++ "_owner.txt",
    try
        Port = open_output(Explicit),
        true = erlang:port_command(Port, <<"first\nsecond\nthird\n">>),
        true = erlang:port_close(Port),
        ExplicitResult = await_output(Explicit, 200),
        Parent = self(),
        {Owner, Ref} = spawn_monitor(fun() ->
            ChildPort = open_output(OwnerExit),
            true = erlang:port_command(ChildPort, <<"first\nsecond\nthird\n">>),
            Parent ! queued
        end),
        receive queued -> ok end,
        receive {'DOWN', Ref, process, Owner, normal} -> ok end,
        OwnerResult = await_output(OwnerExit, 200),
        {ok, ok} = {ExplicitResult, OwnerResult}
    after
        file:delete(Explicit),
        file:delete(OwnerExit)
    end,
    ok.

open_output(Path) ->
    Command = case os:type() of
        {win32, _} -> "more > " ++ Path;
        _ -> "cat > " ++ Path
    end,
    open_port({spawn, Command}, [binary]).

await_output(Path, Attempts) when Attempts > 0 ->
    case file:read_file(Path) of
        {ok, Bytes} ->
            case binary:replace(Bytes, <<"\r">>, <<>>, [global]) of
                <<"first\nsecond\nthird\n">> -> ok;
                _ -> receive after 10 -> await_output(Path, Attempts - 1) end
            end;
        _ -> receive after 10 -> await_output(Path, Attempts - 1) end
    end;
await_output(Path, 0) ->
    {incomplete_port_output, Path, file:read_file(Path)}.
