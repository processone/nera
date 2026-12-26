%% The gen_tcp calls that wait against a deadline. listen, accept/1, connect/3,
%% send, recv and close stay native. The waits are written once, in Erlang, so
%% every backend shares them.
-module(gen_tcp).
-export([accept/2, connect/4]).

-define(POLL_MAX_MS, 10).

%% accept/2 takes a connection that is already queued before it looks at the
%% deadline, so accept(L, 0) returns one that is waiting. After that it polls
%% the listener, from 1 ms growing to POLL_MAX_MS, until the deadline: no
%% helper process holds a connection the caller could not reach, and no
%% accepted connection is dropped at the deadline. infinity waits in the
%% reactor instead of polling.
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
                    accept_until(Listen, Deadline, min(Pause * 2, ?POLL_MAX_MS))
            end;
        Other -> Other
    end.

%% connect/4 bounds the whole call: queueing for a worker, name lookup, every
%% address tried and the handover of the socket. The connect runs in a helper
%% that owns the socket until the caller says go, so killing the helper at the
%% deadline closes whatever it holds, and a connect that finishes later is
%% closed by the runtime when its completion finds the helper gone. The
%% socket is passive until it reaches the caller, which then gets the
%% requested {active, _} mode.
connect(Address, Port, Options, infinity) ->
    gen_tcp:connect(Address, Port, Options);
connect(Address, Port, Options, Timeout) when is_integer(Timeout), Timeout >= 0 ->
    Parent = self(),
    Ref = make_ref(),
    {Active, Passive} = split_active(Options),
    {Helper, Monitor} = spawn_monitor(fun() ->
        connect_helper(Parent, Ref, Address, Port, Passive)
    end),
    receive
        {Ref, {ok, Socket}} ->
            Helper ! {Ref, go},
            receive
                {Ref, handed} ->
                    demonitor(Monitor, [flush]),
                    set_active(Socket, Active);
                {Ref, {error, _} = Error} ->
                    demonitor(Monitor, [flush]),
                    Error;
                {'DOWN', Monitor, process, Helper, _} ->
                    {error, closed}
            end;
        {Ref, {raised, Class, Reason}} ->
            demonitor(Monitor, [flush]),
            erlang:raise(Class, Reason, []);
        {Ref, {error, _} = Error} ->
            demonitor(Monitor, [flush]),
            Error;
        {'DOWN', Monitor, process, Helper, _} ->
            {error, closed}
    after Timeout ->
        exit(Helper, kill),
        demonitor(Monitor, [flush]),
        flush_connect(Ref),
        {error, timeout}
    end;
connect(_Address, _Port, _Options, _Timeout) ->
    erlang:error(badarg).

connect_helper(Parent, Ref, Address, Port, Options) ->
    Result = try gen_tcp:connect(Address, Port, Options)
             catch Class:Reason -> {raised, Class, Reason}
             end,
    case Result of
        {ok, Socket} ->
            Parent ! {Ref, {ok, Socket}},
            receive
                {Ref, go} ->
                    case gen_tcp:controlling_process(Socket, Parent) of
                        ok -> Parent ! {Ref, handed};
                        {error, _} = Error -> gen_tcp:close(Socket), Parent ! {Ref, Error}
                    end
            end;
        Other ->
            Parent ! {Ref, Other}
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
