-module(gen_server_report_legacy).
-export([init/1, handle_cast/2, format_status/2]).

init(active) ->
    put(report_account, customer_account_fixture),
    {ok, {active, customer_account_fixture}}.

handle_cast(close, State) -> {stop, connection_closed, State}.

format_status(terminate, [Dictionary, {active, Account}]) ->
    {report_account, Account} = lists:keyfind(report_account, 1, Dictionary),
    throw(legacy_account_hidden).
