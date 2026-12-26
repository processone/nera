%% Passive UDP: datagrams are fetched with recv, never delivered as messages.
%% A socket opened with {active, true | once | N} is refused with einval,
%% because the runtime has no datagram reader to push them. A socket opened
%% without an active option behaves as passive, so send-only clients work.
-module(gen_udp).
-export([open/1, open/2, close/1, connect/3, controlling_process/2,
         recv/2, recv/3, send/2, send/4]).

open(Port) -> open(Port, []).

open(Port, Options) when is_integer(Port), Port >= 0, Port =< 65535, is_list(Options) ->
    case parse(Options, {0, 0, 0, 0}, binary_or_list(Options)) of
        {error, _} = Error -> Error;
        {Ip, Mode} ->
            case nera_udp:open(Ip, Port) of
                {ok, Handle} -> {ok, {udp_socket, Handle, Mode}};
                {error, _} = Error -> Error
            end
    end;
open(_Port, _Options) ->
    erlang:error(badarg).

binary_or_list(Options) ->
    case lists:member(binary, Options) orelse lists:member({mode, binary}, Options) of
        true -> binary;
        false -> list
    end.

parse([], Ip, Mode) -> {Ip, Mode};
parse([{ip, any} | Rest], _Ip, Mode) -> parse(Rest, {0, 0, 0, 0}, Mode);
parse([{ip, loopback} | Rest], _Ip, Mode) -> parse(Rest, {127, 0, 0, 1}, Mode);
parse([{ip, Ip} | Rest], _Ip0, Mode) when tuple_size(Ip) =:= 4 ->
    case inet:is_ipv4_address(Ip) of
        true -> parse(Rest, Ip, Mode);
        false -> {error, einval}
    end;
parse([{ip, _} | _], _Ip, _Mode) -> {error, einval};
parse([{active, false} | Rest], Ip, Mode) -> parse(Rest, Ip, Mode);
parse([{active, _} | _], _Ip, _Mode) -> {error, einval};
parse([_ | Rest], Ip, Mode) -> parse(Rest, Ip, Mode).

close({udp_socket, Handle, _}) -> nera_udp:close(Handle).

controlling_process({udp_socket, Handle, _}, Pid) when is_pid(Pid) ->
    nera_udp:controlling_process(Handle, Pid).

connect({udp_socket, Handle, _}, Host, Port) ->
    case inet:getaddr(Host, inet) of
        {ok, Ip} -> nera_udp:connect(Handle, Ip, Port);
        {error, _} = Error -> Error
    end.

recv(Socket, Length) -> recv(Socket, Length, infinity).

%% The native receive and send answer at once. Waiting happens here: an idle
%% receive parks in the runtime's readiness thread (nothing runs while no
%% datagram is queued, and a datagram wakes the waiter at once); a killed
%% process stops waiting, and a socket closed by another process ends the wait.
%% Only a platform with no descriptor poll answers nap, and then the
%% caller retries after a pause growing from 1 ms to POLL_MAX_MS.
-define(POLL_MAX_MS, 10).

recv({udp_socket, Handle, Mode}, Length, Timeout) when is_integer(Length), Length >= 0 ->
    Deadline = case Timeout of
        infinity -> infinity;
        Ms when is_integer(Ms), Ms >= 0 -> erlang:monotonic_time(millisecond) + Ms
    end,
    case wait_for(Handle, 0, Deadline, 1, fun() -> nera_udp:recv(Handle, Length) end) of
        {ok, {Ip, Port, Data}} -> {ok, {Ip, Port, packet(Mode, Data)}};
        {error, _} = Error -> Error
    end.

%% Tries the operation; on eagain waits for readiness (Direction 0 read, 1
%% write) within the deadline and tries again.
wait_for(Handle, Direction, Deadline, Pause, Operation) ->
    case Operation() of
        {error, eagain} ->
            Left = case Deadline of
                infinity -> -1;
                _ -> max(0, Deadline - erlang:monotonic_time(millisecond))
            end,
            case Left =:= 0 of
                true -> {error, timeout};
                false ->
                    case nera_udp:wait(Handle, Direction, Left) of
                        ready -> retry(Handle, Direction, Deadline, Pause, Operation);
                        timeout -> {error, timeout};
                        closed -> {error, closed};
                        error -> {error, eio};
                        nap ->
                            Nap = case Left of -1 -> Pause; _ -> min(Pause, Left) end,
                            receive after Nap -> ok end,
                            retry(Handle, Direction, Deadline, min(Pause * 2, ?POLL_MAX_MS), Operation)
                    end
            end;
        Other -> Other
    end.

%% A retry after the deadline would take a packet that arrived too late; it
%% stays queued for the next receive.
retry(Handle, Direction, Deadline, Pause, Operation) ->
    case Deadline =/= infinity andalso erlang:monotonic_time(millisecond) >= Deadline of
        true -> {error, timeout};
        false -> wait_for(Handle, Direction, Deadline, Pause, Operation)
    end.

packet(binary, Data) -> Data;
packet(list, Data) -> binary_to_list(Data).

send(Socket, Packet) ->
    send_to(Socket, undefined, 0, Packet).

send(Socket, Host, Port, Packet) ->
    case inet:getaddr(Host, inet) of
        {ok, Ip} -> send_to(Socket, Ip, Port, Packet);
        {error, _} = Error -> Error
    end.

send_to({udp_socket, Handle, _}, Ip, Port, Packet) ->
    wait_for(Handle, 1, infinity, 1, fun() -> nera_udp:send(Handle, Ip, Port, Packet) end).
