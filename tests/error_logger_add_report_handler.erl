-module(error_logger_add_report_handler).
-export([test/0, init/1, handle_event/2, terminate/2]).

test() ->
    true = register(nera_error_logger_listener, self()),
    ok = error_logger:add_report_handler(?MODULE),
    ok = error_logger:error_report([{storage, full}]),
    GroupLeader = group_leader(),
    Pid = self(),
    receive
        {legacy_event, {error_report, GroupLeader, {Pid, std_error, [{storage, full}]}}} -> ok
    end,
    removed = error_logger:delete_report_handler(?MODULE),
    true = unregister(nera_error_logger_listener),
    ok.

init([]) -> {ok, whereis(nera_error_logger_listener)}.
handle_event(Event, Listener) -> Listener ! {legacy_event, Event}, {ok, Listener}.
terminate([], _) -> removed.
