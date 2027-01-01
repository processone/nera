%% Project-owned subset of inet. setopts/2 and port/1 are native; the rest is
%% shared Erlang over a few native primitives, the same on every backend.
-module(inet).
-record(hostent, {h_name, h_aliases = [], h_addrtype, h_length, h_addr_list = []}).
-export([peername/1, sockname/1, getopts/2, getstat/1, getstat/2,
         getaddr/2, getaddrs/2, gethostname/0, getifaddrs/0, getfd/1,
         gethostbyname/1, gethostbyname/2, gethostbyname/3, format_error/1,
         start_timer/1, stop_timer/1, timeout/1, tcp_module/1, tcp_module/2]).
-export([parse_address/1, parse_ipv4_address/1, parse_ipv4strict_address/1,
         parse_ipv6_address/1, parse_ipv6strict_address/1, parse_strict_address/1,
         ntoa/1, is_ipv4_address/1, is_ipv6_address/1]).

parse_address(Address) -> inet_parse:address(Address).
parse_ipv4_address(Address) -> inet_parse:ipv4_address(Address).
parse_ipv4strict_address(Address) -> inet_parse:ipv4strict_address(Address).
parse_ipv6_address(Address) -> inet_parse:ipv6_address(Address).
parse_ipv6strict_address(Address) -> inet_parse:ipv6strict_address(Address).

parse_strict_address(Address) ->
    case inet_parse:ipv4strict_address(Address) of
        {ok, _} = Ok -> Ok;
        _ -> inet_parse:ipv6strict_address(Address)
    end.

ntoa(Address) ->
    case inet_parse:ntoa(Address) of
        {error, _} = Error -> Error;
        Text -> Text
    end.

is_ipv4_address({A, B, C, D}) ->
    is_octet(A) andalso is_octet(B) andalso is_octet(C) andalso is_octet(D);
is_ipv4_address(_) -> false.

is_ipv6_address({A, B, C, D, E, F, G, H}) ->
    lists:all(fun is_word/1, [A, B, C, D, E, F, G, H]);
is_ipv6_address(_) -> false.

is_octet(N) -> is_integer(N) andalso N >= 0 andalso N =< 255.
is_word(N) -> is_integer(N) andalso N >= 0 andalso N =< 65535.

%% Sockets are small integers; the nera_inet primitives answer for them.

peername({udp_socket, Handle, _}) -> nera_udp:peername(Handle);
peername(Socket) -> nera_inet:peername(Socket).
sockname({udp_socket, Handle, _}) -> nera_udp:sockname(Handle);
sockname(Socket) -> nera_inet:sockname(Socket).

getopts(Socket, Options) when is_list(Options) ->
    getopts(Socket, Options, []);
getopts(_Socket, _Options) ->
    {error, einval}.

%% OTP leaves out read_packets on TCP and any option the kernel cannot read,
%% including when exit_on_close has discarded the descriptor.
getopts(_Socket, [], Acc) -> {ok, lists:reverse(Acc)};
getopts(Socket, [Option | Rest], Acc) when is_atom(Option) ->
    case getopt(Socket, Option) of
        {ok, Value} -> getopts(Socket, Rest, [{Option, Value} | Acc]);
        omitted -> getopts(Socket, Rest, Acc);
        {error, _} = Error -> Error
    end;
getopts(_Socket, _Options, _Acc) ->
    {error, einval}.

%% Options this runtime does not model answer OTP's defaults on a socket that
%% is open, or that exit_on_close left unconnected (sockname is then ebadf),
%% as OTP keeps them with the port. A closed socket answers sockname's error.
getopt(Socket, Option) ->
    case fixed_option(Option) of
        error -> nera_inet:getopt(Socket, Option);
        Fixed ->
            case nera_inet:sockname(Socket) of
                {ok, _} -> Fixed;
                {error, ebadf} -> Fixed;
                {error, _} = Error -> Error
            end
    end.

fixed_option(mode) -> {ok, binary};
fixed_option(header) -> {ok, 0};
fixed_option(buffer) -> {ok, 9216};
fixed_option(delay_send) -> {ok, false};
fixed_option(send_timeout_close) -> {ok, false};
fixed_option(deliver) -> {ok, term};
fixed_option(packet_size) -> {ok, 0};
fixed_option(read_packets) -> omitted;
fixed_option(high_watermark) -> {ok, 8192};
fixed_option(low_watermark) -> {ok, 4096};
fixed_option(priority) -> {ok, 0};
fixed_option(_) -> error.

getstat(Socket) ->
    getstat(Socket, [recv_oct, recv_cnt, recv_max, recv_avg, recv_dvi,
                     send_oct, send_cnt, send_max, send_avg, send_pend]).

getstat(Socket, Options) when is_list(Options) ->
    getstat(Socket, Options, []);
getstat(_Socket, _Options) ->
    {error, einval}.

getstat(_Socket, [], Acc) -> {ok, lists:reverse(Acc)};
getstat(Socket, [Option | Rest], Acc) ->
    case stat(Socket, Option) of
        {ok, Value} -> getstat(Socket, Rest, [{Option, Value} | Acc]);
        {error, _} = Error -> Error
    end.

stat(Socket, Option) when Option =:= recv_oct; Option =:= recv_cnt;
                          Option =:= send_oct; Option =:= send_cnt ->
    nera_inet:stat(Socket, Option);
stat(Socket, recv_avg) -> average(Socket, recv_oct, recv_cnt);
stat(Socket, send_avg) -> average(Socket, send_oct, send_cnt);
stat(Socket, Option) when Option =:= recv_max; Option =:= recv_dvi;
                          Option =:= send_max; Option =:= send_pend ->
    case nera_inet:stat(Socket, recv_oct) of
        {ok, _} -> {ok, 0};
        {error, _} = Error -> Error
    end;
stat(_Socket, _Option) ->
    {error, einval}.

average(Socket, Octets, Count) ->
    case {nera_inet:stat(Socket, Octets), nera_inet:stat(Socket, Count)} of
        {{ok, _}, {ok, 0}} -> {ok, 0};
        {{ok, O}, {ok, C}} -> {ok, O div C};
        {{error, _} = Error, _} -> Error
    end.

gethostname() -> nera_inet:hostname().

%% One entry per interface name, in the order the system lists them. As in
%% OTP's prim_inet, a flags option leads the options of the entries with
%% those flags, and hardware addresses come after the other options.
getifaddrs() ->
    case nera_inet:ifaddrs() of
        {ok, Entries} -> {ok, group_interfaces(Entries)};
        {error, _} = Error -> Error
    end.

group_interfaces(Entries) ->
    [{Name, flag_groups(lists:uniq([F || {N, F, _} <- Entries, N =:= Name]), Name, Entries)}
     || Name <- lists:uniq([N || {N, _, _} <- Entries])].

flag_groups([], _Name, _Entries) ->
    [];
flag_groups([Flags | Rest], Name, Entries) ->
    Options = lists:append([O || {N, F, O} <- Entries, N =:= Name, F =:= Flags]),
    [{flags, Flags} | hwaddr_last(Options)] ++ hwaddr_last(flag_groups(Rest, Name, Entries)).

hwaddr_last(Options) ->
    {Hwaddrs, Others} = lists:partition(fun(Option) -> element(1, Option) =:= hwaddr end, Options),
    Others ++ Hwaddrs.

getfd(_Socket) -> {error, enotsup}.

getaddr(Address, Family) ->
    case getaddrs(Address, Family) of
        {ok, [First | _]} -> {ok, First};
        {error, _} = Error -> Error
    end.

getaddrs(Address, Family) -> getaddrs(Address, Family, infinity).

%% Deadline is the absolute time, in erlang:monotonic_time(millisecond), after
%% which a queued system lookup is not started; infinity never expires.
getaddrs({_, _, _, _} = Address, Family, _Deadline) ->
    case {Family, is_ipv4_address(Address)} of
        {inet, true} -> {ok, [Address]};
        {inet, false} -> {error, einval};
        _ -> {error, eafnosupport}
    end;
getaddrs({_, _, _, _, _, _, _, _} = Address, Family, _Deadline) ->
    case {Family, is_ipv6_address(Address)} of
        {inet6, true} -> {ok, [Address]};
        {inet6, false} -> {error, einval};
        _ -> {error, eafnosupport}
    end;
getaddrs(Address, _Family, _Deadline) when is_tuple(Address) ->
    {error, einval};
getaddrs(Address, Family, Deadline) when is_list(Address); is_atom(Address) ->
    case lists:member(Family, [inet, inet6]) of
        false -> {error, einval};
        true -> resolve_name(Address, Family, Deadline)
    end;
getaddrs(_Address, _Family, _Deadline) ->
    {error, nxdomain}.

resolve_name(Name, Family, Deadline) ->
    case inet_parse:address(Name) of
        {ok, Ip} when Family =:= inet, tuple_size(Ip) =:= 4 -> {ok, [Ip]};
        {ok, Ip} when Family =:= inet6, tuple_size(Ip) =:= 8 -> {ok, [Ip]};
        {ok, _} -> {error, nxdomain};
        {error, _} when Family =:= inet, Deadline =:= infinity -> nera_inet:resolve(Name);
        {error, _} when Family =:= inet -> nera_inet:resolve(Name, Deadline);
        {error, _} -> {error, nxdomain}
    end.

gethostbyname(Name) -> gethostbyname(Name, inet).

gethostbyname(Name, Family) -> hostent(Name, Family, infinity).

hostent(Name, Family, Deadline) ->
    case getaddrs(Name, Family, Deadline) of
        {ok, Addresses} ->
            Length = case Family of inet -> 4; inet6 -> 16 end,
            {ok, #hostent{h_name = hostent_name(Name), h_addrtype = Family,
                          h_length = Length, h_addr_list = Addresses}};
        {error, _} = Error -> Error
    end.

%% An untimed call resolves in the caller. A finite one runs in a helper the
%% caller stops waiting for at the deadline, which it hands to the lookup.
gethostbyname(Name, Family, infinity) -> gethostbyname(Name, Family);
gethostbyname(Name, Family, Timeout) ->
    nera_wait:within(Timeout, fun(Deadline) -> hostent(Name, Family, Deadline) end).

hostent_name(Name) when is_atom(Name) -> atom_to_list(Name);
hostent_name(Name) -> Name.

format_error(exbadport) -> "invalid port state";
format_error(exbadseq) -> "bad command sequence";
format_error(system_limit) -> "a system limit was hit, probably not enough ports";
format_error(Tag) -> file:format_error(Tag).

%% As in OTP, a finite timer is a timer reference that delivers
%% {timeout, Timer, inet} to the caller; infinity is false. timeout/1 is the
%% time left, read from the runtime's timer wheel.
start_timer(infinity) -> false;
start_timer(Timeout) -> erlang:start_timer(Timeout, self(), inet).

timeout(false) -> infinity;
timeout(Timer) ->
    case nera_internal:read_timer(Timer) of
        false -> 0;
        Left -> Left
    end.

%% Returns the time that was left, or false when the timer had already fired;
%% a delivered timeout is removed from the mailbox so it cannot reach a later
%% receive.
stop_timer(false) -> false;
stop_timer(Timer) ->
    case erlang:cancel_timer(Timer) of
        false ->
            receive {timeout, Timer, _} -> false after 0 -> false end;
        Left ->
            Left
    end.

%% tcp_module(Options, Address) -> {Module, RemainingOptions}. The family
%% options and {tcp_module, M} are consumed. An explicit choice wins: the last
%% {tcp_module, M}, else the first of inet, inet6 and local. Without one, the
%% family follows the last {ip, A} or {ifaddr, A} hint (which stays in the
%% options), starting from the Address argument.
tcp_module(Options) -> tcp_module(Options, undefined).

tcp_module(Options, Address) ->
    tcp_module(Options, Address, undefined, undefined, []).

tcp_module([], Hint, Module, Family, Rest) ->
    Chosen = case {Module, Family} of
        {undefined, undefined} -> module_of(Hint);
        {undefined, _} -> Family;
        _ -> Module
    end,
    {Chosen, lists:reverse(Rest)};
tcp_module([{tcp_module, M} | T], Hint, _Module, Family, Rest) ->
    tcp_module(T, Hint, M, Family, Rest);
tcp_module([inet | T], Hint, Module, Family, Rest) -> tcp_module(T, Hint, Module, first(Family, inet_tcp), Rest);
tcp_module([inet6 | T], Hint, Module, Family, Rest) -> tcp_module(T, Hint, Module, first(Family, inet6_tcp), Rest);
tcp_module([local | T], Hint, Module, Family, Rest) -> tcp_module(T, Hint, Module, first(Family, local_tcp), Rest);
tcp_module([{Key, A} = Option | T], _Hint, Module, Family, Rest) when Key =:= ip; Key =:= ifaddr ->
    tcp_module(T, A, Module, Family, [Option | Rest]);
tcp_module([Option | T], Hint, Module, Family, Rest) ->
    tcp_module(T, Hint, Module, Family, [Option | Rest]).

first(undefined, Module) -> Module;
first(Found, _) -> Found.

module_of(Address) when is_tuple(Address), tuple_size(Address) =:= 8 -> inet6_tcp;
module_of(#{family := inet6}) -> inet6_tcp;
module_of(#{}) -> inet_tcp;
module_of({local, _}) -> local_tcp;
module_of({_, {local, _}}) -> local_tcp;
module_of({_, Address}) when is_tuple(Address), tuple_size(Address) =:= 8 -> inet6_tcp;
module_of(_) -> inet_tcp.
