%% EXPECT: gen_server_cast_missing_name_ok
%% OTP parity: an asynchronous cast succeeds even when the local server is absent.
-module(gen_server_cast_missing_name).
-export([test/0]).

test() ->
    Name = gen_server_cast_missing_name_cache,
    undefined = whereis(Name),
    Results = [cast_result(Ref) || Ref <- local_refs(Name)],
    lists:foreach(fun(Result) -> ok = Result end, Results),
    io:format("gen_server_cast_missing_name_ok~n"),
    ok.

-ifdef(STOCK_OTP).
local_refs(Name) -> [Name].
-else.
%% OTP interprets a two-atom tuple as {RegisteredName, Node}.
local_refs(Name) -> [Name, {local, Name}].
-endif.

cast_result(Ref) ->
    Result = try gen_server:cast(Ref, flush)
    catch
        Class:Reason -> {Class, Reason}
    end,
    io:format("cast to ~w: ~w~n", [Ref, Result]),
    Result.
