%% OTP parity: report abnormal gen_server termination with its last message,
%% state and reason, including a client's stacktrace for synchronous calls.
%% EXPECT: gen_server_termination_report_ok
%% EXPECT_STDERR_COUNT: 8 ** Generic server
%% EXPECT_STDERR: ** Generic server <
%% EXPECT_STDERR: ** Generic server failed_call_stop terminating
%% EXPECT_STDERR: ** Last message in was close_connection
%% EXPECT_STDERR: ** When Server state == connection_closed
%% EXPECT_STDERR: ** socket_reset
%% EXPECT_STDERR: ** Client report_client stacktrace
%% EXPECT_STDERR: ** [{gen_server,call,
%% EXPECT_STDERR: ** Generic server call_error_report terminating
%% EXPECT_STDERR: ** {shutdown,[{gen_server_termination_report,handle_call,
%% EXPECT_STDERR: ** Last message in was {'$gen_cast',exit_on_timeout}
%% EXPECT_STDERR: ** {read_timeout,[{gen_server_termination_report,handle_cast,
%% EXPECT_STDERR: ** Generic server info_stop_report terminating
%% EXPECT_STDERR: ** Last message in was disk_removed
%% EXPECT_STDERR: ** Generic server bad_return_report terminating
%% EXPECT_STDERR: ** {bad_return_value,invalid_callback_result}
%% EXPECT_STDERR: ** Generic server cleanup_error_report terminating
%% EXPECT_STDERR: ** {cleanup_failed,[{gen_server_termination_report,terminate,
%% EXPECT_STDERR: ** Generic server cleanup_exit_report terminating
%% EXPECT_STDERR: ** {shutdown,[{gen_server_termination_report,terminate,
%% EXPECT_STDERR: ** Generic server parent_exit_report terminating
%% EXPECT_STDERR: ** parent_failed
-module(gen_server_termination_report).
-export([test/0, init/1, handle_call/3, handle_cast/2, handle_info/2, terminate/2]).

test() ->
    ok = logger:set_handler_config(default, config, #{type => standard_error}),
    true = register(report_client, self()),
    Server = start(failed_call_stop, connection_open),
    Ref = monitor(process, Server),
    closed = gen_server:call(Server, close_connection),
    down(Server, Ref),
    call_crash(call_error_report, read_connection),
    call_crash(bad_return_report, invalid_read),
    async_stop(start(unnamed, awaiting_data), {cast, exit_on_timeout}),
    async_stop(start(info_stop_report, mounted), {info, disk_removed}),
    async_stop(start(cleanup_error_report, fail_on_cleanup), {cast, {stop, normal}}),
    async_stop(start(cleanup_exit_report, exit_on_cleanup), {cast, {stop, normal}}),
    parent_exit(),
    async_stop(start(normal_stop, idle), {cast, {stop, normal}}),
    async_stop(start(shutdown_stop, idle), {cast, {stop, shutdown}}),
    async_stop(start(tagged_shutdown_stop, idle), {cast, {stop, {shutdown, draining}}}),
    async_stop(start(callback_shutdown, idle), {cast, exit_for_shutdown}),
    true = unregister(report_client),
    io:format("gen_server_termination_report_ok~n").

start(unnamed, State) ->
    {ok, Server} = gen_server:start(?MODULE, State, []),
    Server;
start(Name, State) ->
    {ok, Server} = gen_server:start({local, Name}, ?MODULE, State, []),
    Server.

call_crash(Name, Request) ->
    Server = start(Name, connection_open),
    Ref = monitor(process, Server),
    try gen_server:call(Server, Request) of
        Reply -> error({unexpected_reply, Reply})
    catch
        exit:{_, {gen_server, call, _}} -> ok
    end,
    down(Server, Ref).

async_stop(Server, Action) ->
    Ref = monitor(process, Server),
    case Action of
        {cast, Cast} -> ok = gen_server:cast(Server, Cast);
        {info, Info} -> Server ! Info
    end,
    down(Server, Ref).

down(Server, Ref) ->
    receive {'DOWN', Ref, process, Server, _} -> ok
    after 5000 -> error({server_did_not_stop, Server})
    end.

parent_exit() ->
    Tester = self(),
    Parent = spawn(fun() ->
        {ok, Server} = gen_server:start_link({local, parent_exit_report}, ?MODULE, linked, []),
        Tester ! {started, Server},
        receive stop -> exit(parent_failed) end
    end),
    receive
        {started, Server} ->
            Ref = monitor(process, Server),
            Parent ! stop,
            down(Server, Ref)
    after 5000 -> error(linked_server_did_not_start)
    end.

init(linked) ->
    process_flag(trap_exit, true),
    {ok, linked};
init(State) ->
    {ok, State}.

handle_call(close_connection, {Pid, _}, connection_open) ->
    await_waiting_client(Pid),
    {stop, socket_reset, closed, connection_closed};
handle_call(read_connection, {Pid, _}, _State) ->
    await_waiting_client(Pid),
    error(shutdown);
handle_call(invalid_read, {Pid, _}, _State) ->
    await_waiting_client(Pid),
    invalid_callback_result.

%% A nonblocking snapshot may skip a busy caller. Wait for the actual call
%% receive so the cases that expect a rendered client stack are deterministic.
await_waiting_client(Pid) ->
    case process_info(Pid, status) of
        {status, waiting} -> ok;
        {status, _} -> await_waiting_client(Pid);
        undefined -> error(client_left_before_report)
    end.

handle_cast(exit_on_timeout, _State) -> exit(read_timeout);
handle_cast(exit_for_shutdown, _State) -> exit(shutdown);
handle_cast({stop, Reason}, State) -> {stop, Reason, State}.

handle_info(disk_removed, mounted) -> {stop, disk_unavailable, unmounted}.

terminate(_Reason, fail_on_cleanup) -> error(cleanup_failed);
terminate(_Reason, exit_on_cleanup) -> exit(shutdown);
terminate(_Reason, _State) -> ok.
