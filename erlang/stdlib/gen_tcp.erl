%% The gen_tcp calls that wait against a deadline. listen, accept/1, connect/3,
%% send, recv and close stay native. The waits are written once, in Erlang, so
%% every backend shares them.
-module(gen_tcp).
%% connect_helper/6 and connect_held/5 are exported for fixtures: the first
%% lets one play the caller of the helper, the second runs connect/4's own code
%% with a Hold fun the helper calls between taking go and handing the socket
%% over, so a test can delay that step; helper_main/7 is the helper's entry,
%% so a test can start one whose caller never answers. Callers use connect/4.
-export([accept/2, connect/4, connect_helper/6, connect_held/5, helper_main/7]).

-define(POLL_MAX_MS, 10).

%% accept/2 takes a connection that is already queued before it looks at the
%% deadline, so accept(L, 0) returns one that is waiting. After that it polls
%% the listener, from 1 ms growing to POLL_MAX_MS, until the deadline; a poll
%% that starts after the deadline takes nothing, so a connection is never
%% accepted for a caller that has already been told timeout. No helper process
%% holds a connection the caller could not reach. infinity uses accept/1,
%% which waits in the reactor, or in the I/O pool where there is no reactor.
accept(Listen, infinity) ->
    gen_tcp:accept(Listen);
accept(Listen, Timeout) when is_integer(Timeout), Timeout >= 0 ->
    accept_until(Listen, erlang:monotonic_time(millisecond) + Timeout, 1);
accept(_Listen, _Timeout) ->
    erlang:error(badarg).

accept_until(Listen, Deadline, Pause) ->
    case nera_tcp:try_accept(Listen) of
        {error, eagain} ->
            Left = Deadline - erlang:monotonic_time(millisecond),
            if
                Left =< 0 -> {error, timeout};
                true ->
                    receive after min(Pause, Left) -> ok end,
                    case erlang:monotonic_time(millisecond) >= Deadline of
                        true -> {error, timeout};
                        false -> accept_until(Listen, Deadline, min(Pause * 2, ?POLL_MAX_MS))
                    end
            end;
        Other -> Other
    end.

%% connect/4 bounds the whole call: option handling, queueing for a worker,
%% name lookup, every address tried and the handover. The connect runs in a
%% helper that owns the socket until the caller takes it, so abandoning the
%% helper at the deadline closes whatever it holds. The runtime starts no
%% queued attempt after the deadline and caps each address attempt by the time
%% left; only the system's name lookup cannot be interrupted, and the caller
%% does not wait for it. The helper watches the caller: if the caller exits
%% before or during the handover it closes the socket. The socket is passive
%% until it reaches the caller, which then gets the requested {active, _}.
connect(Address, Port, Options, infinity) ->
    {Active, Passive} = split_active(Options),
    case gen_tcp:connect(Address, Port, Passive) of
        {ok, Socket} -> set_active(Socket, Active);
        {error, _} = Error -> Error
    end;
connect(Address, Port, Options, Timeout) when is_integer(Timeout), Timeout >= 0 ->
    connect_held(Address, Port, Options, Timeout, fun() -> ok end);
connect(_Address, _Port, _Options, _Timeout) ->
    erlang:error(badarg).

connect_held(Address, Port, Options, Timeout, Hold) when is_integer(Timeout), Timeout >= 0 ->
    Deadline = erlang:monotonic_time(millisecond) + Timeout,
    Parent = self(),
    Ref = make_ref(),
    {Active, Passive} = split_active(Options),
    Helper = spawn(fun() -> helper_main(Parent, Ref, Address, Port, Passive, Deadline, Hold) end),
    %% The helper answers through an alias that demonitor revokes: a reply
    %% sent after the caller stopped waiting is dropped, so giving up never
    %% waits for the helper to be scheduled or to exit.
    Alias = erlang:monitor(process, Helper, [{alias, demonitor}]),
    Helper ! {Ref, {reply, Alias}},
    receive
        {Ref, {ok, Socket}} ->
            case expired(Deadline) of
                true ->
                    Helper ! {Ref, abort},
                    give_up(Helper, Alias, Ref),
                    {error, timeout};
                false ->
                    Helper ! {Ref, go},
                    receive
                        {Ref, handed} ->
                            demonitor(Alias, [flush]),
                            case expired(Deadline) of
                                true -> gen_tcp:close(Socket), {error, timeout};
                                false -> set_active(Socket, Active)
                            end;
                        {Ref, {error, _} = Error} ->
                            demonitor(Alias, [flush]),
                            by_deadline(Deadline, Error);
                        {'DOWN', Alias, process, Helper, _} ->
                            gen_tcp:close(Socket),
                            case expired(Deadline) of
                                true -> {error, timeout};
                                false -> {error, closed}
                            end
                    after left(Deadline) ->
                        %% The caller holds the socket term, so whoever owns
                        %% the socket after the helper is gone, closing it
                        %% leaves nothing owned and unreachable.
                        give_up(Helper, Alias, Ref),
                        gen_tcp:close(Socket),
                        {error, timeout}
                    end
            end;
        {Ref, {raised, Class, Reason}} ->
            demonitor(Alias, [flush]),
            case expired(Deadline) of
                true -> {error, timeout};
                false -> erlang:raise(Class, Reason, [])
            end;
        {Ref, {error, _} = Error} ->
            demonitor(Alias, [flush]),
            by_deadline(Deadline, Error);
        {'DOWN', Alias, process, Helper, _} ->
            case expired(Deadline) of
                true -> {error, timeout};
                false -> {error, closed}
            end
    after left(Deadline) ->
        give_up(Helper, Alias, Ref),
        {error, timeout}
    end;
connect_held(_Address, _Port, _Options, _Timeout, _Hold) ->
    erlang:error(badarg).

%% The helper watches the caller from the start and waits for its reply
%% address no longer than the deadline, so a caller that exits before sending
%% it, or never does, does not strand the helper.
helper_main(Parent, Ref, Address, Port, Options, Deadline, Hold) ->
    Caller = erlang:monitor(process, Parent),
    receive
        {Ref, {reply, Alias}} ->
            erlang:demonitor(Caller, [flush]),
            run_helper(Alias, Parent, Ref, Address, Port, Options, Deadline, Hold);
        {'DOWN', Caller, process, Parent, _} -> ok
    after left(Deadline) -> ok
    end.

%% A result that arrives at or after the deadline is a timeout, whatever it is.
by_deadline(Deadline, Result) ->
    case expired(Deadline) of
        true -> {error, timeout};
        false -> Result
    end.

expired(Deadline) -> erlang:monotonic_time(millisecond) >= Deadline.

left(Deadline) -> max(0, Deadline - erlang:monotonic_time(millisecond)).

%% Revokes the helper's reply address, stops it and drops the replies it had
%% already delivered; nothing is joined.
give_up(Helper, Alias, Ref) ->
    demonitor(Alias, [flush]),
    exit(Helper, kill),
    drain(Ref).

%% One millisecond rather than none: a zero-wait receive can miss a reply that
%% was admitted before the alias was revoked but is not visible yet.
drain(Ref) ->
    receive {Ref, _} -> drain(Ref) after 1 -> ok end.

connect_helper(Parent, Ref, Address, Port, Options, Deadline) ->
    run_helper(Parent, Parent, Ref, Address, Port, Options, Deadline, fun() -> ok end).

run_helper(Reply, Parent, Ref, Address, Port, Options, Deadline, Hold) ->
    Caller = erlang:monitor(process, Parent),
    Result = try nera_tcp:connect(Address, Port, Options, Deadline)
             catch Class:Reason -> {raised, Class, Reason}
             end,
    case Result of
        {ok, Socket} ->
            Reply ! {Ref, {ok, Socket}},
            receive
                {Ref, go} ->
                    Hold(),
                    case erlang:monotonic_time(millisecond) >= Deadline of
                        true -> gen_tcp:close(Socket);
                        false -> hand_over(Reply, Socket, Parent, Ref)
                    end;
                {Ref, abort} ->
                    gen_tcp:close(Socket);
                {'DOWN', Caller, process, Parent, _} ->
                    gen_tcp:close(Socket)
            after left(Deadline) ->
                gen_tcp:close(Socket)
            end;
        Other ->
            Reply ! {Ref, Other}
    end.

hand_over(Reply, Socket, Parent, Ref) ->
    case gen_tcp:controlling_process(Socket, Parent) of
        ok ->
            %% A caller that exited before the transfer was swept already;
            %% close what it can no longer own.
            case is_process_alive(Parent) of
                true -> Reply ! {Ref, handed};
                false -> gen_tcp:close(Socket)
            end;
        {error, _} = Error ->
            gen_tcp:close(Socket),
            Reply ! {Ref, Error}
    end.

split_active(Options) when is_list(Options) ->
    Actives = [A || {active, A} <- Options],
    Rest = [O || O <- Options, not is_active(O)],
    case Actives of
        [] -> {undefined, Rest};
        _ -> {lists:last(Actives), Rest}
    end;
split_active(Options) ->
    {undefined, Options}.

is_active({active, _}) -> true;
is_active(_) -> false.

set_active(Socket, undefined) -> {ok, Socket};
set_active(Socket, Active) ->
    case inet:setopts(Socket, [{active, Active}]) of
        ok -> {ok, Socket};
        {error, _} = Error -> gen_tcp:close(Socket), Error
    end.
