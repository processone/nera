%% EXPECT: gen_server_missing_name_ok
%% OTP parity: callers catch an exit with the original call arguments when
%% a local name has no server, not an error from monitoring the lookup result.
-module(gen_server_missing_name).
-export([test/0]).

test() ->
    Name = gen_server_missing_name_cache,
    Request = get_status,
    Timeout = 250,
    undefined = whereis(Name),
    Default = call_result(fun() -> gen_server:call(Name, Request) end),
    Explicit = call_result(fun() -> gen_server:call(Name, Request, Timeout) end),
    io:format("call/2: ~w~ncall/3: ~w~n", [Default, Explicit]),
    {{exit, {noproc, {gen_server, call, [Name, Request]}}},
     {exit, {noproc, {gen_server, call, [Name, Request, Timeout]}}}} = {Default, Explicit},
    io:format("gen_server_missing_name_ok~n"),
    ok.

call_result(Call) ->
    try Call() of
        Reply -> {return, Reply}
    catch
        Class:Reason -> {Class, Reason}
    end.
