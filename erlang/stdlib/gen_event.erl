%% Minimal gen_event implementation for nera.
%%
%% An event manager process holding handler modules, each with its own state.
%%
%% Supports:
%% - start/0,1,2 and start_link/0,1,2 with an optional {local, Name}
%% - add_handler/3, add_sup_handler/3 (the caller is told with
%%   {gen_event_EXIT, Handler, Reason} when the handler goes), delete_handler/3,
%%   swap_handler/3, swap_sup_handler/3
%% - notify/2, sync_notify/2, call/3,4, which_handlers/1, stop/1,3
%% - handler callbacks init/1, handle_event/2, handle_call/2, handle_info/2,
%%   terminate/2, with hibernate returns accepted and ignored
%% - the sys protocol, with each handler as {Module, Id, State}
%%
%% Not supported: {global, _} and {via, _, _} names, code_change, debug options,
%% format_status.

-module(gen_event).
-export([start/0, start/1, start/2,
         start_link/0, start_link/1, start_link/2,
         add_handler/3, add_sup_handler/3,
         delete_handler/3,
         swap_handler/3, swap_sup_handler/3,
         notify/2, sync_notify/2,
         call/3, call/4,
         which_handlers/1,
         stop/1, stop/3]).

-export([init_it/3,
         system_continue/3, system_terminate/4,
         system_get_state/1, system_replace_state/2,
         format_status/2]).

%% sup is the process told when the handler goes, or false.
-record(handler, {module, id, state, sup}).
-record(ev, {parent, name, handlers = []}).

start() -> start_it(nolink, none).
start(Options) -> start_it(nolink, start_name(Options)).
start(Name, _Options) -> start_it(nolink, Name).

start_link() -> start_it(link, none).
start_link(Options) -> start_it(link, start_name(Options)).
start_link(Name, _Options) -> start_it(link, Name).

%% start/1,start_link/1 take either a name or an option list.
start_name(Options) when is_list(Options) -> none;
start_name({local, _} = Name) -> Name.

start_it(Link, MaybeName) ->
    case whereis_name(MaybeName) of
        undefined ->
            case Link of
                link -> proc_lib:start_link(?MODULE, init_it, [link, self(), MaybeName]);
                nolink -> proc_lib:start(?MODULE, init_it, [nolink, self(), MaybeName])
            end;
        Pid ->
            {error, {already_started, Pid}}
    end.

whereis_name(none) -> undefined;
whereis_name({local, Name}) -> whereis(Name).

init_it(Link, Starter, MaybeName) ->
    case register_name(MaybeName) of
        true ->
            process_flag(trap_exit, true),
            proc_lib:init_ack(Starter, {ok, self()}),
            Name = case MaybeName of none -> self(); {local, N} -> N end,
            %% A manager started without a link is its own parent, as in OTP.
            Parent = case Link of link -> Starter; nolink -> self() end,
            loop(#ev{parent = Parent, name = Name});
        {false, Pid} ->
            proc_lib:init_ack(Starter, {error, {already_started, Pid}}),
            exit(normal)
    end.

register_name(none) -> true;
register_name({local, Name}) ->
    try register(Name, self())
    catch error:badarg -> {false, whereis(Name)}
    end.

%% --- client side ---

add_handler(M, Handler, Args) -> rpc(M, {add_handler, Handler, Args}).

add_sup_handler(M, Handler, Args) -> rpc(M, {add_sup_handler, Handler, Args, self()}).

delete_handler(M, Handler, Args) -> rpc(M, {delete_handler, Handler, Args}).

swap_handler(M, {H1, A1}, {H2, A2}) -> rpc(M, {swap_handler, H1, A1, H2, A2}).

swap_sup_handler(M, {H1, A1}, {H2, A2}) -> rpc(M, {swap_sup_handler, H1, A1, H2, A2, self()}).

notify(M, Event) -> send(M, {notify, Event}).

sync_notify(M, Event) -> rpc(M, {sync_notify, Event}).

call(M, Handler, Query) -> call(M, Handler, Query, infinity).

call(M, Handler, Query, Timeout) ->
    case catch gen_server:call(M, {call, Handler, Query}, Timeout) of
        {'EXIT', Reason} -> exit({Reason, {?MODULE, call, [M, Handler, Query, Timeout]}});
        Result -> Result
    end.

which_handlers(M) -> rpc(M, which_handlers).

stop(M) -> stop(M, normal, infinity).

stop(M, Reason, Timeout) ->
    case resolve(M) of
        undefined -> exit(noproc);
        Pid -> proc_lib:stop(Pid, Reason, Timeout)
    end.

rpc(M, Request) ->
    gen_server:call(M, Request, infinity).

send(M, Msg) ->
    case resolve(M) of
        undefined -> ok;
        Pid -> Pid ! Msg, ok
    end.

resolve(Pid) when is_pid(Pid) -> Pid;
resolve(Name) when is_atom(Name) -> whereis(Name);
resolve({Name, Node}) when is_atom(Name), Node =:= node() -> whereis(Name).

%% --- the manager process ---
%%
%% Handlers are kept newest first, as in OTP, and the same module and id may
%% be installed more than once; a lookup finds the first one.

loop(#ev{parent = Parent} = Ev) ->
    receive
        {system, From, Request} ->
            sys:handle_system_msg(Request, From, Parent, ?MODULE, [], Ev);
        {'EXIT', Parent, Reason} ->
            terminate_server(Reason, Ev);
        {'EXIT', Pid, Reason} ->
            Ev1 = terminate_supervised(Pid, Reason, Ev),
            loop(notify_handlers({'EXIT', Pid, Reason}, handle_info, Ev1));
        {notify, Event} ->
            loop(notify_handlers(Event, handle_event, Ev));
        {'$gen_call', From, Request} ->
            {Reply, NewEv} = handle_request(Request, Ev),
            gen_server:reply(From, Reply),
            loop(NewEv);
        Info ->
            loop(notify_handlers(Info, handle_info, Ev))
    end.

handle_request({add_handler, Handler, Args}, Ev) ->
    add(Handler, Args, false, Ev);
handle_request({add_sup_handler, Handler, Args, Sup}, Ev) ->
    link(Sup),
    add(Handler, Args, Sup, Ev);
handle_request({delete_handler, Handler, Args}, #ev{name = Name} = Ev) ->
    case split(Handler, Ev#ev.handlers) of
        {ok, H, Rest} ->
            {terminate_handler(H, Args, delete, Name, normal), Ev#ev{handlers = Rest}};
        error ->
            {{error, module_not_found}, Ev}
    end;
handle_request({swap_handler, H1, A1, H2, A2}, Ev) ->
    swap(H1, A1, H2, A2, false, Ev);
handle_request({swap_sup_handler, H1, A1, H2, A2, Sup}, Ev) ->
    swap(H1, A1, H2, A2, Sup, Ev);
handle_request({sync_notify, Event}, Ev) ->
    {ok, notify_handlers(Event, handle_event, Ev)};
handle_request({call, Handler, Query}, Ev) ->
    call_handler(Handler, Query, Ev);
handle_request(which_handlers, #ev{handlers = Hs} = Ev) ->
    {[handler_id(H) || H <- Hs], Ev};
handle_request(_Other, Ev) ->
    {{error, bad_request}, Ev}.

handler_id(#handler{module = Mod, id = false}) -> Mod;
handler_id(#handler{module = Mod, id = Id}) -> {Mod, Id}.

split_handler({Mod, Id}) -> {Mod, Id};
split_handler(Mod) -> {Mod, false}.

%% The first handler with this module and id, and the others in order.
split(Handler, Hs) ->
    {Mod, Id} = split_handler(Handler),
    split(Mod, Id, Hs, []).

split(_Mod, _Id, [], _Acc) -> error;
split(Mod, Id, [#handler{module = Mod, id = Id} = H | Rest], Acc) ->
    {ok, H, lists:reverse(Acc, Rest)};
split(Mod, Id, [H | Rest], Acc) ->
    split(Mod, Id, Rest, [H | Acc]).

%% A failed init/1 leaves the manager as it was and its result is the reply.
add(Handler, Args, Sup, #ev{handlers = Hs} = Ev) ->
    {Mod, Id} = split_handler(Handler),
    case init_handler(Mod, Args) of
        {ok, State} ->
            {ok, Ev#ev{handlers = [#handler{module = Mod, id = Id, state = State, sup = Sup} | Hs]}};
        Other ->
            {Other, Ev}
    end.

%% Returns {ok, State}, or what init/1 returned, or {'EXIT', Reason}.
init_handler(Mod, Arg) ->
    try Mod:init(Arg) of
        {ok, State} -> {ok, State};
        {ok, State, hibernate} -> {ok, State};
        Other -> Other
    catch
        throw:Value -> Value;
        exit:Reason -> {'EXIT', Reason};
        error:Reason:Stacktrace -> {'EXIT', {Reason, Stacktrace}}
    end.

%% A handler that is not installed still gets its replacement, which is
%% initialised with the atom error where the old handler's terminate result
%% would be.
swap(H1, A1, H2, A2, Sup, #ev{name = Name} = Ev) ->
    {Term, OldSup, Hs1} = case split(H1, Ev#ev.handlers) of
        {ok, Old, Rest} ->
            NewSup = case Sup of false -> Old#handler.sup; _ -> Sup end,
            Result = terminate_handler(Old, A1, swapped, Name, {swapped, H2, NewSup}),
            {Result, Old#handler.sup, Rest};
        error ->
            {error, false, Ev#ev.handlers}
    end,
    NewOwner = case Sup of false -> OldSup; _ -> Sup end,
    case Sup of false -> ok; _ -> link(Sup) end,
    {Mod2, Id2} = split_handler(H2),
    case init_handler(Mod2, {A2, Term}) of
        {ok, State} ->
            New = #handler{module = Mod2, id = Id2, state = State, sup = NewOwner},
            {ok, Ev#ev{handlers = [New | Hs1]}};
        Other ->
            {{error, Other}, Ev#ev{handlers = Hs1}}
    end.

call_handler(Handler, Query, #ev{name = Name, handlers = Hs} = Ev) ->
    case split(Handler, Hs) of
        error ->
            {{error, bad_module}, Ev};
        {ok, H, Rest} ->
            #handler{module = Mod, state = State} = H,
            %% The handler stays where it was in the list.
            Keep = fun(NewH) -> Ev#ev{handlers = put_back(H, NewH, Hs, Rest)} end,
            case catch_call(Mod, handle_call, Query, State) of
                {ok, Reply, NState} ->
                    {Reply, Keep(H#handler{state = NState})};
                {ok, Reply, NState, hibernate} ->
                    {Reply, Keep(H#handler{state = NState})};
                {swap_handler, Reply, Args1, NState, Handler2, Args2} ->
                    {Reply, do_swap(H, Args1, NState, Handler2, Args2, Name, Ev#ev{handlers = Rest})};
                {remove_handler, Reply} ->
                    _ = terminate_handler(H, remove_handler, remove, Name, normal),
                    {Reply, Ev#ev{handlers = Rest}};
                Other ->
                    _ = terminate_handler(H, {error, Other}, Query, Name, crash),
                    {{error, Other}, Ev#ev{handlers = Rest}}
            end
    end.

%% Put NewH in the position H had in Hs; Rest is Hs without H.
put_back(H, NewH, Hs, _Rest) ->
    replace_first(H, NewH, Hs).

replace_first(_H, _NewH, []) -> [];
replace_first(H, NewH, [H | Rest]) -> [NewH | Rest];
replace_first(H, NewH, [Other | Rest]) -> [Other | replace_first(H, NewH, Rest)].

%% Give each handler the message in turn, in list order. A handler that
%% removes itself, crashes or fails to swap drops out of the list.
notify_handlers(Msg, Callback, #ev{handlers = Hs, name = Name} = Ev) ->
    Ev#ev{handlers = notify_each(Hs, Msg, Callback, Name, Ev)}.

notify_each([], _Msg, _Callback, _Name, _Ev) -> [];
notify_each([H | Rest], Msg, Callback, Name, Ev) ->
    #handler{module = Mod, state = State} = H,
    case catch_call(Mod, Callback, Msg, State) of
        {ok, NState} ->
            [H#handler{state = NState} | notify_each(Rest, Msg, Callback, Name, Ev)];
        {ok, NState, hibernate} ->
            [H#handler{state = NState} | notify_each(Rest, Msg, Callback, Name, Ev)];
        {swap_handler, Args1, NState, Handler2, Args2} ->
            Swapped = do_swap(H, Args1, NState, Handler2, Args2, Name, Ev#ev{handlers = []}),
            Swapped#ev.handlers ++ notify_each(Rest, Msg, Callback, Name, Ev);
        remove_handler ->
            _ = terminate_handler(H, remove_handler, remove, Name, normal),
            notify_each(Rest, Msg, Callback, Name, Ev);
        {'EXIT', {undef, [{Mod, handle_info, _, _} | _]}} when Callback =:= handle_info ->
            %% handle_info/2 is optional.
            [H | notify_each(Rest, Msg, Callback, Name, Ev)];
        Other ->
            _ = terminate_handler(H, {error, Other}, Msg, Name, crash),
            notify_each(Rest, Msg, Callback, Name, Ev)
    end.

%% A handler swaps itself out: terminate it, start Handler2 with the result.
do_swap(#handler{sup = Sup} = H, Args1, NState, Handler2, Args2, Name, #ev{handlers = Hs} = Ev) ->
    Term = terminate_handler(H#handler{state = NState}, Args1, swapped, Name,
                             {swapped, Handler2, Sup}),
    {Mod2, Id2} = split_handler(Handler2),
    case init_handler(Mod2, {Args2, Term}) of
        {ok, State} ->
            Ev#ev{handlers = [#handler{module = Mod2, id = Id2, state = State, sup = Sup} | Hs]};
        Other ->
            report_crash(#handler{module = Mod2, id = Id2, state = Term, sup = Sup},
                         {error, Other}, Name, undefined),
            Ev
    end.

%% A thrown value is the callback's return value, as with OTP's catch.
catch_call(Mod, Callback, Msg, State) ->
    try Mod:Callback(Msg, State)
    catch
        throw:Value -> Value;
        exit:Reason -> {'EXIT', Reason};
        error:Reason:Stacktrace -> {'EXIT', {Reason, Stacktrace}}
    end.

%% Run terminate/2 (optional) and tell a supervising process the handler is
%% gone. Why is the reason sent to it: normal, a swap tuple, or crash, in
%% which case terminate's argument {error, Reason} carries it. The result of
%% terminate/2 is returned; a failure is returned as {'EXIT', Reason}.
terminate_handler(#handler{module = Mod, state = State} = H, Arg, LastIn, Name, Why) ->
    Result = case lists:member({terminate, 2}, Mod:module_info(exports)) of
        true ->
            try Mod:terminate(Arg, State)
            catch
                throw:Value -> Value;
                exit:Reason -> {'EXIT', Reason};
                error:Reason:Stacktrace -> {'EXIT', {Reason, Stacktrace}}
            end;
        false -> ok
    end,
    Reason = case Why of
        crash -> element(2, Arg);
        _ -> Why
    end,
    report_crash(H, Reason, Name, LastIn),
    tell_sup(H, Reason),
    Result.

%% Normal, shutdown and swapped endings are not errors.
report_crash(_H, normal, _Name, _LastIn) -> ok;
report_crash(_H, shutdown, _Name, _LastIn) -> ok;
report_crash(_H, {swapped, _, _}, _Name, _LastIn) -> ok;
report_crash(H, {'EXIT', Reason}, Name, LastIn) ->
    report_crash(H, Reason, Name, LastIn);
report_crash(#handler{state = State} = H, Reason, Name, LastIn) ->
    error_logger:error_msg(
      "** gen_event handler ~p crashed.~n** Was installed in ~p~n"
      "** Last event was: ~p~n** When handler state == ~p~n** Reason == ~p~n",
      [handler_id(H), Name, LastIn, State, Reason]).

tell_sup(#handler{sup = false}, _Reason) -> ok;
tell_sup(#handler{sup = Sup} = H, Reason) ->
    Sup ! {gen_event_EXIT, handler_id(H), Reason},
    ok.

%% A process that added supervised handlers has exited: stop those handlers.
terminate_supervised(Pid, Reason, #ev{handlers = Hs, name = Name} = Ev) ->
    Ev#ev{handlers = [H || H <- Hs, keep_unless_supervised(H, Pid, Reason, Name)]}.

keep_unless_supervised(#handler{sup = Pid} = H, Pid, Reason, Name) ->
    _ = terminate_handler(H, {stop, Reason}, {parent_terminated, {Pid, Reason}}, Name, shutdown),
    false;
keep_unless_supervised(_H, _Pid, _Reason, _Name) ->
    true.

terminate_server(Reason, #ev{handlers = Hs, name = Name, parent = Parent}) ->
    lists:foreach(fun(H) -> terminate_handler(H, stop, stop, Name, shutdown) end, Hs),
    %% Supervising processes must not exit because the manager did.
    lists:foreach(fun(#handler{sup = Sup}) when is_pid(Sup), Sup =/= Parent -> unlink(Sup);
                     (_) -> ok
                  end, Hs),
    exit(Reason).

%% sys callbacks
system_continue(_Parent, _Debug, Ev) -> loop(Ev).

system_terminate(Reason, _Parent, _Debug, Ev) -> terminate_server(Reason, Ev).

system_get_state(#ev{handlers = Hs}) ->
    {ok, [{Mod, Id, State} || #handler{module = Mod, id = Id, state = State} <- Hs]}.

system_replace_state(StateFun, #ev{handlers = Hs} = Ev) ->
    Replaced = [begin
                    {_, _, NState} = StateFun({H#handler.module, H#handler.id, H#handler.state}),
                    H#handler{state = NState}
                end || H <- Hs],
    {ok, [{M, I, S} || #handler{module = M, id = I, state = S} <- Replaced],
     Ev#ev{handlers = Replaced}}.

format_status(_Opt, [_PDict, SysState, Parent, Debug, #ev{name = Name, handlers = Hs}]) ->
    [{header, "Status for event handler " ++ lists:flatten(io_lib:format("~p", [Name]))},
     {data, [{"Status", SysState}, {"Parent", Parent}, {"Logged events", Debug}]},
     {items, {"Installed handlers", [handler_id(H) || H <- Hs]}}].
