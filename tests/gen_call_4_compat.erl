-module(gen_call_4_compat).
-export([test/0]).

test() ->
    Server = spawn(fun() ->
        receive
            {lookup, From, {get, config}} -> gen:reply(From, {value, enabled})
        end
    end),
    {ok, {value, enabled}} = gen:call(Server, lookup, {get, config}, infinity),
    Silent = spawn(fun() -> receive stop -> ok end end),
    try gen:call(Silent, lookup, request, 0) of
        _ -> erlang:error(expected_timeout)
    catch
        exit:timeout -> ok
    after
        Silent ! stop
    end,
    try gen:call(nera_missing_gen_server, lookup, request, 0) of
        _ -> erlang:error(expected_noproc)
    catch
        exit:noproc -> ok
    end,
    try gen:call(self(), lookup, request, invalid_timeout) of
        _ -> erlang:error(expected_function_clause)
    catch
        error:function_clause -> ok
    end.
