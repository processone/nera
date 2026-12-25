%% EXPECT: gen_event_basic_ok
%% OTP parity for gen_event (NERA-716 part 6): handlers with ids, notify,
%% sync_notify, call, supervised handlers, swap, removal, handler crashes and
%% the sys protocol. The trace lines are the same on BEAM.
-module(gen_event_basic).
-export([test/0]).
%% handler callbacks (this module is the handler)
-export([init/1, handle_event/2, handle_call/2, handle_info/2, terminate/2]).

test() ->
    %% BEAM runs -eval code in a process that traps exits; native main does not.
    process_flag(trap_exit, false),
    {ok, M} = gen_event:start_link(),
    t(none, gen_event:which_handlers(M)),
    t(add, gen_event:add_handler(M, ?MODULE, {a, self()})),
    t(add_id, gen_event:add_handler(M, {?MODULE, two}, {b, self()})),
    t(add_dup, gen_event:add_handler(M, ?MODULE, {a, self()})),
    t(which, gen_event:which_handlers(M)),
    t(notify, gen_event:notify(M, hello)),
    t(sync_notify, gen_event:sync_notify(M, world)),
    t(flush1, flush()),
    t(call, gen_event:call(M, ?MODULE, count)),
    t(call_id, gen_event:call(M, {?MODULE, two}, count)),
    t(call_bad, gen_event:call(M, nope, count)),
    t(get_state, [{Mod, Id, S} || {Mod, Id, {_, S, _}} <- [setelement(3, X, {x, element(3, element(3, X)), y}) || X <- sys:get_state(M)]]),
    t(info, begin M ! ping, gen_event:sync_notify(M, after_info), flush() end),
    t(delete_missing, gen_event:delete_handler(M, nope, [])),
    t(delete, gen_event:delete_handler(M, {?MODULE, two}, bye)),
    t(flush2, flush()),
    t(which2, gen_event:which_handlers(M)),

    %% removal by the handler
    t(remove_add, gen_event:add_handler(M, {?MODULE, rm}, {c, self()})),
    t(remove, gen_event:sync_notify(M, remove_me)),
    t(flush3, flush()),
    t(which3, gen_event:which_handlers(M)),

    %% crash in a handler removes it and calls terminate with {error, _}
    t(crash_add, gen_event:add_handler(M, {?MODULE, boom}, {d, self()})),
    t(crash, gen_event:sync_notify(M, crash_me)),
    t(flush4, [element(1, X) || X <- flush()]),
    t(which4, gen_event:which_handlers(M)),

    %% init failures
    t(init_error, gen_event:add_handler(M, {?MODULE, bad}, error)),
    t(init_exit, element(1, gen_event:add_handler(M, {?MODULE, bad}, crash))),

    %% supervised handler: the caller learns when it goes
    t(sup_add, gen_event:add_sup_handler(M, {?MODULE, sup}, {e, self()})),
    t(sup_remove, gen_event:sync_notify(M, remove_me)),
    t(flush5, flush()),
    t(sup_down, receive {gen_event_EXIT, H, R} -> {H, R} after 1000 -> none end),

    %% a supervised handler that crashes, one that returns a bad value
    t(supcrash_add, gen_event:add_sup_handler(M, {?MODULE, boom2}, {d, self()})),
    t(supcrash, gen_event:sync_notify(M, crash_me)),
    t(supcrash_msgs, [element(1, X) || X <- flush()]),
    t(supcrash_down, receive {gen_event_EXIT, H2, {'EXIT', R2}} -> {H2, R2} after 1000 -> none end),
    t(supbad_add, gen_event:add_sup_handler(M, {?MODULE, bad2}, {h, self()})),
    t(supbad, gen_event:sync_notify(M, bad_return)),
    t(supbad_msgs, flush()),
    t(supbad_down, receive {gen_event_EXIT, H3, R3} -> {H3, R3} after 1000 -> none end),

    %% swap with a supervised handler
    t(swapsup_add, gen_event:add_sup_handler(M, {?MODULE, s1}, {i, self()})),
    t(swapsup, gen_event:swap_sup_handler(M, {{?MODULE, s1}, out}, {{?MODULE, s2}, {g, self()}})),
    t(swapsup_msgs, flush()),
    t(swapsup_which, gen_event:which_handlers(M)),

    %% swap
    t(swap_add, gen_event:add_handler(M, {?MODULE, old}, {f, self()})),
    t(swap, gen_event:swap_handler(M, {{?MODULE, old}, swapped_out}, {{?MODULE, new}, {g, self()}})),
    t(swap_flush, flush()),
    t(swap_which, gen_event:which_handlers(M)),
    t(swap_missing, gen_event:swap_handler(M, {{?MODULE, nothere}, x}, {{?MODULE, new2}, {g, self()}})),

    %% stop calls terminate(stop, _) on each handler
    t(stop, gen_event:stop(M)),
    t(flush6, lists:sort(flush())),
    t(noproc, catch gen_event:stop(M)),
    t(notify_dead, gen_event:notify(M, ignored)),

    %% a named manager and a clash
    {ok, N} = gen_event:start_link({local, nera_gen_event_test}),
    t(named_clash, element(1, gen_event:start({local, nera_gen_event_test}))),
    t(named_add, gen_event:add_handler(nera_gen_event_test, ?MODULE, {a, self()})),
    t(named_which, gen_event:which_handlers(N)),
    unlink(N),
    gen_event:stop(N),
    flush(),
    io:format("gen_event_basic_ok~n").

t(Tag, Value) -> io:format("~p: ~w~n", [Tag, Value]).

%% Everything but supervised-handler notices, which tests read themselves.
flush() ->
    receive
        M when not (is_tuple(M) andalso element(1, M) =:= gen_event_EXIT) -> [M | flush()]
    after 100 -> []
    end.

init({{g, Pid}, Term}) -> Pid ! {init_swapped, Term}, {ok, swapped};
init({_Name, _Pid} = Arg) -> {ok, {Arg, 0, []}};
init(error) -> {error, no_good};
init(crash) -> erlang:error(init_boom).

handle_event(remove_me, {{c, _}, _, _}) -> remove_handler;
handle_event(remove_me, {{e, _}, _, _}) -> remove_handler;
handle_event(crash_me, {{d, _}, _, _}) -> exit(handler_exit);
handle_event(bad_return, {{h, _}, _, _}) -> not_a_valid_return;
handle_event(crash_me, State) -> {ok, State};
handle_event(Event, {{Name, Pid}, N, Seen}) ->
    Pid ! {event, Name, Event},
    {ok, {{Name, Pid}, N + 1, [Event | Seen]}};
handle_event(_, swapped) -> {ok, swapped}.

handle_call(count, {{_, _}, N, _} = State) -> {ok, N, State}.

handle_info(ping, {{Name, Pid}, N, Seen}) ->
    Pid ! {info, Name},
    {ok, {{Name, Pid}, N, Seen}};
handle_info(_, State) -> {ok, State}.

terminate(Arg, {{Name, Pid}, _, _}) ->
    Pid ! {terminate, Name, case Arg of {error, _} -> error; _ -> Arg end},
    {terminated, Name};
terminate(Arg, swapped) -> ok.
