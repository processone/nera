-module(gen_start_5_compat).
-export([test/0, init_it/6]).

test() ->
    {ok, Pid} = gen:start(?MODULE, nolink, ?MODULE, {cache, ready}, []),
    Pid ! {read, self()},
    receive {state, {cache, ready}} -> ok end,
    Pid ! stop,
    ok.

init_it(Starter, self, Name, ?MODULE, State, []) ->
    Name = self(),
    proc_lib:init_ack(Starter, {ok, self()}),
    receive {read, From} -> From ! {state, State} end,
    receive stop -> ok end.
