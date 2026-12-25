%% OTP termination reports use format_status/1 if both hooks exist, or
%% format_status(terminate, [Dictionary, State]) for a legacy callback.
%% A broken modern redactor must not expose the original report fields.
%% MODULES: _gen_server_report_legacy.erl
%% EXPECT: gen_server_report_redaction_ok
%% EXPECT_STDERR_COUNT: 4 ** Generic server
%% EXPECT_STDERR: ** Last message in was request_hidden
%% EXPECT_STDERR: ** When Server state == account_hidden
%% EXPECT_STDERR: ** reason_hidden
%% EXPECT_STDERR: ** When Server state == legacy_account_hidden
%% EXPECT_STDERR_COUNT: 2 ** Last message in was redacted
%% EXPECT_STDERR_COUNT: 2 ** When Server state == redacted
%% EXPECT_STDERR_COUNT: 2 ** format_status_failed
%% EXPECT_STDERR_COUNT: 0 customer_account_fixture
%% EXPECT_STDERR_COUNT: 0 private_request_fixture
%% EXPECT_STDERR_COUNT: 0 private_reason_fixture
%% EXPECT_STDERR_COUNT: 0 wrong_hook
-module(gen_server_report_redaction).
-export([test/0, init/1, handle_cast/2, format_status/1, format_status/2]).

test() ->
    ok = logger:set_handler_config(default, config, #{type => standard_error}),
    Reason = {connection_closed, private_reason_fixture},
    stop(modern_redaction, ?MODULE, active, {close, private_request_fixture}, Reason),
    stop(invalid_redactor, ?MODULE, invalid, {close, private_request_fixture}, Reason),
    stop(crashing_redactor, ?MODULE, crashing, {close, private_request_fixture}, Reason),
    stop(legacy_redaction, gen_server_report_legacy, active, close, connection_closed),
    io:format("gen_server_report_redaction_ok~n").

stop(Name, Mod, Mode, Request, Reason) ->
    {ok, Server} = gen_server:start({local, Name}, Mod, Mode, []),
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, Request),
    receive
        {'DOWN', Ref, process, Server, Reason} -> ok;
        {'DOWN', Ref, process, Server, _} -> error(report_replaced_exit_reason)
    after 5000 -> error(server_did_not_stop)
    end.

init(Mode) -> {ok, {Mode, customer_account_fixture}}.

handle_cast({close, private_request_fixture}, State) ->
    {stop, {connection_closed, private_reason_fixture}, State}.

format_status(#{log := [], state := {active, _},
                message := {'$gen_cast', {close, _}}, reason := {connection_closed, _}} = Status) ->
    Status#{state := account_hidden, message := request_hidden, reason := reason_hidden};
format_status(#{state := {invalid, _}}) -> invalid_report;
format_status(#{state := {crashing, _}}) -> error(redactor_failed).

format_status(terminate, _) -> wrong_hook.
