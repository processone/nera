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

recv({udp_socket, Handle, Mode}, Length, Timeout) when is_integer(Length), Length >= 0 ->
    Wait = case Timeout of
        infinity -> -1;
        Ms when is_integer(Ms), Ms >= 0 -> Ms
    end,
    case nera_udp:recv(Handle, Length, Wait) of
        {ok, {Ip, Port, Data}} -> {ok, {Ip, Port, packet(Mode, Data)}};
        {error, _} = Error -> Error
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
    nera_udp:send(Handle, Ip, Port, Packet).
