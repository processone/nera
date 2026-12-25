%% Crash logging must cap work and output without changing a server's exit.
%% Repeated cache subtrees share terms but would expand on display. A long
%% printable state likewise bypasses an ordinary pretty-printer depth limit.
%% A cache summary within the caps must keep its text and escapes.
%% EXPECT: gen_server_report_budget_ok
%% EXPECT_STDERR_COUNT: 4 ** Generic server
%% EXPECT_STDERR_COUNT: 2 ** When Server state == <truncated>
%% EXPECT_STDERR_COUNT: 4 <truncated>
%% EXPECT_STDERR: ** When Server state == "Cache refresh queued:
%% EXPECT_STDERR: last=\"snapshot\\current\"\tready"
%% EXPECT_STDERR: ** cache_expired
%% EXPECT_STDERR: : error:<truncated>
-module(gen_server_report_budget).
-export([test/0, broken_sink/0, shared_broken_sink/0, broken_stdout/0, init/1, handle_cast/2]).

test() ->
    ok = to_stderr(),
    cache_expired = stop(shared_cache_report, expire_shared_tree),
    cache_expired = stop(text_cache_report, expire_text),
    cache_expired = stop(cache_summary_report, expire_summary),
    ok = original_error_reason(),
    io:format("gen_server_report_budget_ok~n").

%% The native launcher check runs this with a pipe whose read end is closed.
broken_sink() ->
    ok = to_stderr(),
    ok = original_error_reason(),
    io:format("gen_server_broken_sink_ok~n").

shared_broken_sink() ->
    %% Both executable instances must reach this barrier before the log reader closes.
    io:format("gen_server_shared_sink_ready~n"),
    {ok, <<"go">>} = file:read_file("/dev/stdin"),
    broken_sink().

broken_stdout() ->
    ok = to_stderr(),
    ok = expect_stdout_error(format_flush, fun() -> io:format("closed output pipe") end),
    ok = expect_stdout_error(format_write, fun() -> io:format("closed ~s pipe~n", ["output"]) end),
    ok = expect_stdout_error(fwrite, fun() -> io:fwrite("closed ~s pipe~n", ["output"]) end),
    ok = expect_stdout_error(put_chars, fun() -> io:put_chars("closed output pipe\n") end),
    error_logger:info_msg("gen_server_broken_stdout_reported~n", []).

to_stderr() ->
    logger:set_handler_config(default, config, #{type => standard_error}).

expect_stdout_error(Writer, Write) ->
    try Write() of
        ok -> error({unexpected_stdout_success, Writer})
    catch
        error:badarg -> ok
    end.

original_error_reason() ->
    {{invalid_record, Record}, [{?MODULE, handle_cast, 2, _} | _]} =
        stop(invalid_record_report, reject_record),
    20000 = length(Record),
    ok.

stop(Name, Action) ->
    {ok, Server} = gen_server:start({local, Name}, ?MODULE, cold, []),
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, Action),
    receive {'DOWN', Ref, process, Server, Reason} -> Reason
    after 5000 -> error(server_did_not_stop)
    end.

init(cold) -> {ok, cold}.

handle_cast(expire_shared_tree, cold) ->
    {stop, cache_expired, cache_tree(7, entry)};
handle_cast(expire_text, cold) ->
    {stop, cache_expired, lists:duplicate(20000, $a)};
handle_cast(expire_summary, cold) ->
    Pending = lists:append(lists:duplicate(10, " namespace=orders region=eu-west reason=miss;")),
    Summary = "Cache refresh queued:" ++ Pending ++ " last=\"snapshot\\current\"\tready",
    {stop, cache_expired, Summary};
handle_cast(reject_record, cold) ->
    error({invalid_record, lists:duplicate(20000, $a)}).

cache_tree(0, Entry) -> Entry;
cache_tree(N, Entry) ->
    cache_tree(N - 1, #{north => Entry, south => Entry, east => Entry, west => Entry}).
