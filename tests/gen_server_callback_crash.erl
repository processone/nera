%% EXPECT: gen_server_callback_crash_ok
%% Regression: when handle_call/3, handle_cast/2 or handle_info/2 raises an
%% error, exits, or returns a value gen_server does not accept, OTP's
%% gen_server runs terminate/2 with the state from before that callback, then
%% exits. After an error, terminate/2 gets {Reason, Stacktrace} and the server
%% exits with the callback's error and stack trace; after an exit, both get
%% the exit reason; after a bad return, both get {bad_return_value, Value}. A
%% caller of gen_server:call/2 exits with that reason, and an exception raised
%% by terminate/2 itself becomes the server's exit reason. Before the fix,
%% native Nera skipped terminate/2, and a bad return ended the server with
%% {{case_clause, Value}, Stacktrace}.
%% Run this same fixture on native Nera and BEAM.
-module(gen_server_callback_crash).
-export([test/0]).
-export([init/1, handle_call/3, handle_cast/2, handle_info/2, terminate/2]).

test() ->
    %% handle_call/3
    {{exit, {{{badmatch, 2}, CallStack}, {gen_server, call, [_, error]}}},
     {terminated, {{badmatch, 2}, CallStack}, before_callback},
     {{badmatch, 2}, CallStack}} = run({call, error}),
    true = in_stack(handle_call, 3, CallStack),
    {{exit, {boom, {gen_server, call, [_, exit]}}},
     {terminated, boom, before_callback},
     boom} = run({call, exit}),
    {{exit, {normal, {gen_server, call, [_, exit_normal]}}},
     {terminated, normal, before_callback},
     normal} = run({call, exit_normal}),
    {{exit, {{bad_return_value, bad}, {gen_server, call, [_, {return, bad}]}}},
     {terminated, {bad_return_value, bad}, before_callback},
     {bad_return_value, bad}} = run({call, {return, bad}}),

    %% handle_cast/2, where a reply is a bad return
    {ok,
     {terminated, {{badmatch, 2}, CastStack}, before_callback},
     {{badmatch, 2}, CastStack}} = run({cast, error}),
    true = in_stack(handle_cast, 2, CastStack),
    {ok, {terminated, boom, before_callback}, boom} = run({cast, exit}),
    {ok,
     {terminated, {bad_return_value, {reply, r, s}}, before_callback},
     {bad_return_value, {reply, r, s}}} = run({cast, {return, {reply, r, s}}}),

    %% handle_info/2, where a stop with a reply is a bad return
    {ok,
     {terminated, {{badmatch, 2}, InfoStack}, before_callback},
     {{badmatch, 2}, InfoStack}} = run({info, error}),
    true = in_stack(handle_info, 2, InfoStack),
    {ok, {terminated, boom, before_callback}, boom} = run({info, exit}),
    %% An undef raised inside an exported handle_info/2 is a crash, unlike a
    %% missing handle_info/2 (gen_server_no_handle_info).
    {ok,
     {terminated, {undef, UndefStack}, before_callback},
     {undef, UndefStack}} = run({info, undef}),
    true = in_stack(handle_info, 2, UndefStack),
    {ok,
     {terminated, {bad_return_value, {stop, normal, r, s}}, before_callback},
     {bad_return_value, {stop, normal, r, s}}} =
        run({info, {return, {stop, normal, r, s}}}),

    %% An exception raised by terminate/2 replaces the callback's reason.
    {{exit, {{{badmatch, 4}, TerminateStack},
             {gen_server, call, [_, error_then_error_in_terminate]}}},
     {terminated, {{badmatch, 2}, _}, before_callback},
     {{badmatch, 4}, TerminateStack}} =
        run({call, error_then_error_in_terminate}),
    true = in_stack(terminate, 2, TerminateStack),
    {ok,
     {terminated, {bad_return_value, bad}, before_callback},
     from_terminate} = run({cast, bad_return_then_exit_in_terminate}),

    io:format("gen_server_callback_crash_ok~n"),
    ok.

%% Starts a server, gives it the state before_callback, sends it Op, and
%% returns what the sender got, what terminate/2 got and the exit reason.
run(Op) ->
    {ok, Server} = gen_server:start(?MODULE, self(), []),
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, {set, before_callback}),
    Sent = send(Server, Op),
    Terminated = receive
        {terminated, Server, Reason, State} -> {terminated, Reason, State}
    after 5000 ->
        error({terminate_not_run, Op})
    end,
    Down = receive
        {'DOWN', Ref, process, Server, DownReason} -> DownReason
    after 5000 ->
        error({still_running, Op})
    end,
    no_messages(),
    {Sent, Terminated, Down}.

send(Server, {call, Request}) ->
    try gen_server:call(Server, Request) of
        Reply -> {reply, Reply}
    catch
        exit:Reason -> {exit, Reason}
    end;
send(Server, {cast, Msg}) ->
    gen_server:cast(Server, Msg);
send(Server, {info, Msg}) ->
    Server ! Msg,
    ok.

in_stack(Function, Arity, Stack) ->
    lists:any(fun({M, F, A, _}) ->
        M =:= ?MODULE andalso F =:= Function andalso A =:= Arity
    end, Stack).

no_messages() ->
    receive
        Msg -> error({unexpected_message, Msg})
    after 0 -> ok
    end.

init(Test) ->
    put(test_process, Test),
    {ok, started}.

handle_call(error, _From, State) ->
    1 = id(2),
    {reply, State, State};
handle_call(exit, _From, _State) ->
    exit(boom);
handle_call(exit_normal, _From, _State) ->
    exit(normal);
handle_call({return, Value}, _From, _State) ->
    Value;
handle_call(error_then_error_in_terminate, _From, State) ->
    put(in_terminate, error),
    1 = id(2),
    {reply, State, State}.

handle_cast({set, State}, _State) ->
    {noreply, State};
handle_cast(error, State) ->
    1 = id(2),
    {noreply, State};
handle_cast(exit, _State) ->
    exit(boom);
handle_cast({return, Value}, _State) ->
    Value;
handle_cast(bad_return_then_exit_in_terminate, _State) ->
    put(in_terminate, exit),
    bad.

handle_info(error, State) ->
    1 = id(2),
    {noreply, State};
handle_info(exit, _State) ->
    exit(boom);
handle_info(undef, State) ->
    Missing = id(gen_server_callback_crash_missing),
    Missing:f(),
    {noreply, State};
handle_info({return, Value}, _State) ->
    Value.

terminate(Reason, State) ->
    get(test_process) ! {terminated, self(), Reason, State},
    case get(in_terminate) of
        error -> 3 = id(4);
        exit -> exit(from_terminate);
        undefined -> ok
    end.

id(X) -> X.
