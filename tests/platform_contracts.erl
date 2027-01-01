%% SCRATCH_CWD
%% EXPECT: platform_contracts_ok
%% Behavior that differs by platform, kept in one small module so the Windows
%% smoke job runs it too: a positional write on an append-mode file, and named
%% services. Native only: these assert Nera's own contracts (positional writes
%% on append-mode files, per-protocol service lookup, enotsup where the platform
%% cannot honour the call), not results shared with BEAM.
-module(platform_contracts).
-export([test/0]).

test() ->
    ok = append_pwrite("platform_contracts.dat"),
    ok = named_service(),
    ok = service_table(),
    io:format("platform_contracts_ok~n"),
    ok.

%% pwrite leaves the file position alone. Where the system honours the offset
%% of an append-mode file it writes there; Linux appends regardless, as
%% pwrite(2) documents. A /proc directory marks Linux. Windows opens an append
%% file without data-write access, so a positional write there is refused and
%% the bytes stay as they were.
append_pwrite(F) ->
    ok = file:write_file(F, <<"hello">>),
    {ok, Fd} = file:open(F, [read, append, binary]),
    {ok, 2} = file:position(Fd, 2),
    Written = file:pwrite(Fd, 0, <<"J">>),
    {ok, 2} = file:position(Fd, cur),
    ok = file:close(Fd),
    {Written, Contents} = case {os:getenv("OS"), filelib:is_dir("/proc/self")} of
        {"Windows_NT", _} -> {{error, enotsup}, <<"hello">>};
        {_, true} -> {ok, <<"helloJ">>};
        {_, false} -> {ok, <<"Jello">>}
    end,
    {ok, Contents} = file:read_file(F),
    ok = file:delete(F).

%% A named service gives exactly what the system lists for each protocol.
%% Windows has no name lookup here. An invalid port or unknown name is a
%% service error.
named_service() ->
    Listed = [{Type, Protocol, Port}
              || {Type, Protocol} <- [{dgram, udp}, {stream, tcp}],
                 {ok, Port} <- [nera_inet:service("http", atom_to_list(Protocol))]],
    case os:getenv("OS") of
        "Windows_NT" ->
            [] = Listed,
            {error, service} = net:getaddrinfo("127.0.0.1", "http");
        _ ->
            true = lists:member({stream, tcp, 80}, Listed),
            {ok, Infos} = net:getaddrinfo("127.0.0.1", "http"),
            Listed = [{T, P, Port} || #{socktype := T, protocol := P, addr := #{port := Port}} <- Infos]
    end,
    {error, service} = net:getaddrinfo("127.0.0.1", "65536"),
    {error, service} = net:getaddrinfo("127.0.0.1", "no-such-service-xyz"),
    ok.

%% With a chosen service table, a service listed for one protocol has a record
%% for that protocol only, and a service with different ports keeps each.
service_table() ->
    Table = fun("tcponly", "tcp") -> {ok, 8080};
               ("split", "tcp") -> {ok, 1111};
               ("split", "udp") -> {ok, 2222};
               (_, _) -> {error, service}
            end,
    {ok, [{stream, tcp, 8080}]} = net:service_ports("tcponly", Table),
    {ok, [{dgram, udp, 2222}, {stream, tcp, 1111}]} = net:service_ports("split", Table),
    error = net:service_ports("absent", Table),
    {ok, Numeric} = net:service_ports("80", Table),
    case os:type() of
        {win32, _} -> [{any, ip, 80}] = Numeric;
        _ -> [{dgram, udp, 80}, {stream, tcp, 80}] = Numeric
    end,
    error = net:service_ports("65536", Table),
    ok.
