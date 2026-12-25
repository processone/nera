%% EXPECT: gen_server_no_handle_info_ok
%% EXPECT_STDERR: ** Unhandled message: {tuple,'λ'}
%% Regression: handle_info/2 is optional in OTP's gen_server. When a module
%% that does not export it gets a message that is not a call or a cast,
%% gen_server logs a warning ("Undefined handle_info") and keeps running with
%% the same state; terminate/2 does not run. Before the fix, native Nera
%% called the missing handle_info/2, so the server died with {undef, Stack}
%% and the next call exited with that reason.
%% Run this same fixture on native Nera and BEAM; both print the warning
%% twice.
-module(gen_server_no_handle_info).
-export([test/0]).
-export([init/1, handle_call/3, handle_cast/2, terminate/2]).

test() ->
    ok = logger:set_handler_config(default, config, #{type => standard_error}),
    {ok, Server} = gen_server:start(?MODULE, self(), []),
    Ref = monitor(process, Server),
    ok = gen_server:cast(Server, {set, before_messages}),
    Server ! plain,
    Server ! {tuple, 'λ'},
    before_messages = gen_server:call(Server, get),
    {message_queue_len, 0} = process_info(Server, message_queue_len),
    ok = gen_server:cast(Server, {set, after_messages}),
    after_messages = gen_server:call(Server, get),
    no_messages(),

    ok = gen_server:call(Server, stop),
    receive
        {terminated, Server, normal, after_messages} -> ok
    after 5000 ->
        error(terminate_not_run)
    end,
    receive
        {'DOWN', Ref, process, Server, normal} -> ok
    after 5000 ->
        error(still_running)
    end,
    no_messages(),

    io:format("gen_server_no_handle_info_ok~n"),
    ok.

no_messages() ->
    receive
        Msg -> error({unexpected_message, Msg})
    after 0 -> ok
    end.

init(Test) ->
    put(test_process, Test),
    {ok, started}.

handle_call(get, _From, State) ->
    {reply, State, State};
handle_call(stop, _From, State) ->
    {stop, normal, ok, State}.

handle_cast({set, State}, _State) ->
    {noreply, State}.

terminate(Reason, State) ->
    get(test_process) ! {terminated, self(), Reason, State}.
