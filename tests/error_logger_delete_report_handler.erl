-module(error_logger_delete_report_handler).
-export([test/0, init/1, handle_event/2, terminate/2]).

test() ->
    ok = error_logger:delete_report_handler(?MODULE),
    ok = apply(error_logger, add_report_handler, [?MODULE]),
    removed = error_logger:delete_report_handler(?MODULE),
    ok = error_logger:delete_report_handler(?MODULE),
    try error_logger:delete_report_handler({invalid, handler}) of
        _ -> erlang:error(expected_function_clause)
    catch
        error:function_clause -> ok
    end.

init([]) -> {ok, none}.
handle_event(_, State) -> {ok, State}.
terminate([], _) -> removed.
