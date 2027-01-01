-module(gen_start_6_compat).
-export([test/0, init_it/6]).

test() ->
    Name = {local, nera_gen_start_fixture},
    {ok, Pid} = gen:start(?MODULE, nolink, Name, ?MODULE, ready, []),
    Pid = whereis(nera_gen_start_fixture),
    {error, {already_started, Pid}} = gen:start(?MODULE, nolink, Name, ?MODULE, ready, []),
    Ref = monitor(process, Pid),
    Pid ! stop,
    receive {'DOWN', Ref, process, Pid, normal} -> ok end,
    undefined = whereis(nera_gen_start_fixture),
    ok.

init_it(Starter, self, {local, nera_gen_start_fixture}, ?MODULE, ready, []) ->
    proc_lib:init_ack(Starter, {ok, self()}),
    receive stop -> ok end.
