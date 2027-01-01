-module(gen_call_3_compat).
-export([test/0]).

test() ->
    Server = spawn(fun() ->
        receive
            {lookup, From, {get, cache}} -> gen:reply(From, {value, ready})
        end
    end),
    {ok, {value, ready}} = gen:call(Server, lookup, {get, cache}),
    try gen:call(self(), lookup, anything) of
        _ -> erlang:error(expected_calling_self)
    catch
        exit:calling_self -> ok
    end.
