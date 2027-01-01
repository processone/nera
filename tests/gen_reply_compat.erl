-module(gen_reply_compat).
-export([test/0]).

test() ->
    ok = gen:reply({self(), response_tag}, {ok, received}),
    receive
        {response_tag, {ok, received}} -> ok
    after 0 ->
        erlang:error(no_reply)
    end,
    Server = spawn(fun() -> receive stop -> ok end end),
    Ref = erlang:monitor(process, Server, [{alias, demonitor}]),
    Tag = [[alias | Ref] | metadata],
    ok = gen:reply({self(), Tag}, alias_reply),
    receive
        {Tag, alias_reply} -> ok
    after 0 ->
        erlang:error(no_alias_reply)
    end,
    true = erlang:demonitor(Ref, [flush]),
    Server ! stop,
    ok = gen:reply({undefined, ignored}, message),
    try gen:reply(invalid, message) of
        _ -> erlang:error(expected_function_clause)
    catch
        error:function_clause -> ok
    end.
