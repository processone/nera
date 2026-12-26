%% The gen_tcp calls that wait against a deadline. listen, accept/1, connect/3,
%% send, recv and close stay native. The waits are written once, in Erlang, so
%% every backend shares them.
-module(gen_tcp).
%% connect_helper/6 is exported so a fixture can play the caller and hold the
%% helper's completion at each step of the handover; callers use connect/4.
-export([accept/2, connect/4, connect_helper/6]).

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
    Deadline = erlang:monotonic_time(millisecond) + Timeout,
    Parent = self(),
    Ref = make_ref(),
    {Active, Passive} = split_active(Options),
    {Helper, Monitor} = spawn_monitor(fun() ->
        connect_helper(Parent, Ref, Address, Port, Passive, Deadline)
    end),
    receive
        {Ref, {ok, Socket}} ->
            case erlang:monotonic_time(millisecond) >= Deadline of
                true ->
                    Helper ! {Ref, abort},
                    abandon(Helper, Monitor, Ref),
                    {error, timeout};
                false ->
                    Helper ! {Ref, go},
                    receive
                        {Ref, handed} ->
                            demonitor(Monitor, [flush]),
                            case erlang:monotonic_time(millisecond) >= Deadline of
                                true -> gen_tcp:close(Socket), {error, timeout};
                                false -> set_active(Socket, Active)
                            end;
                        {Ref, {error, _} = Error} ->
                            demonitor(Monitor, [flush]),
                            Error;
                        {'DOWN', Monitor, process, Helper, _} ->
                            gen_tcp:close(Socket),
                            {error, closed}
                    after max(0, Deadline - erlang:monotonic_time(millisecond)) ->
                        %% The caller holds the socket term, so whoever owns
                        %% the socket after the helper is gone, closing it
                        %% leaves nothing owned and unreachable.
                        exit(Helper, kill),
                        abandon(Helper, Monitor, Ref),
                        gen_tcp:close(Socket),
                        {error, timeout}
                    end
            end;
        {Ref, {raised, Class, Reason}} ->
            demonitor(Monitor, [flush]),
            erlang:raise(Class, Reason, []);
        {Ref, {error, _} = Error} ->
            demonitor(Monitor, [flush]),
            Error;
        {'DOWN', Monitor, process, Helper, _} ->
            {error, closed}
    after max(0, Deadline - erlang:monotonic_time(millisecond)) ->
        exit(Helper, kill),
        abandon(Helper, Monitor, Ref),
        {error, timeout}
    end;
connect(_Address, _Port, _Options, _Timeout) ->
    erlang:error(badarg).

%% Waits for the helper to be gone, which orders every message it sent before
%% the DOWN, then drops them.
abandon(Helper, Monitor, Ref) ->
    receive {'DOWN', Monitor, process, Helper, _} -> ok end,
    flush_connect(Ref).

connect_helper(Parent, Ref, Address, Port, Options, Deadline) ->
    Caller = erlang:monitor(process, Parent),
    Left = max(0, Deadline - erlang:monotonic_time(millisecond)),
    Result = try nera_tcp:connect(Address, Port, Options, Left)
             catch Class:Reason -> {raised, Class, Reason}
             end,
    case Result of
        {ok, Socket} ->
            Parent ! {Ref, {ok, Socket}},
            receive
                {Ref, go} ->
                    case erlang:monotonic_time(millisecond) >= Deadline of
                        true -> gen_tcp:close(Socket);
                        false -> hand_over(Socket, Parent, Ref)
                    end;
                {Ref, abort} ->
                    gen_tcp:close(Socket);
                {'DOWN', Caller, process, Parent, _} ->
                    gen_tcp:close(Socket)
            end;
        Other ->
            Parent ! {Ref, Other}
    end.

hand_over(Socket, Parent, Ref) ->
    case gen_tcp:controlling_process(Socket, Parent) of
        ok ->
            %% A caller that exited before the transfer was swept already;
            %% close what it can no longer own.
            case is_process_alive(Parent) of
                true -> Parent ! {Ref, handed};
                false -> gen_tcp:close(Socket)
            end;
        {error, _} = Error ->
            gen_tcp:close(Socket),
            Parent ! {Ref, Error}
    end.

flush_connect(Ref) ->
    receive {Ref, _} -> flush_connect(Ref) after 0 -> ok end.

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
