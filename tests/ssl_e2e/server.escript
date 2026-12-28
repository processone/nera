#!/usr/bin/env escript
%% The BEAM ssl server the Nera ssl client tests talk to. It listens on several
%% ports, each with its own certificate or policy, writes "name port" lines to
%% the file given as the first argument, logs what it sees to standard output
%% and runs until its standard input closes.
%%
%% Each connection reads command lines:
%%   echo TEXT     answers TEXT and a newline
%%   burst N       sends N separate records "m1\n" .. "mN\n"
%%   sni           answers the server name the client sent
%%   big N         sends N bytes
%%   close         answers "bye\n" and closes
%%   closeabort    closes the TCP socket with no close_notify
%%   waiteof       logs "NAME waiteof-eof" once the client's end arrives (a closed read; the record is not inspected)
%%   sum N         reads N bytes and answers their SHA-256 in hex
%%   rapid N       sends N records "m1\n" .. "mN\n" with no pause
%%   frame N       answers "ready\n", reads one {packet, N} packet (N is 1, 2 or 4) and answers "frame:" and its payload
%%   splitframe N sends the packet "hello" as {packet, N} with its header and payload cut into separate records
%%   xs A,B       sends A bytes "x", pauses, and then sends B bytes "x" as a second record
%%   sendframe N   sends the packet "abc" and the packet "defgh" as {packet, N}
main([PortsFile, Dir]) ->
    {ok, _} = application:ensure_all_started(ssl),
    F = fun(Name) -> filename:join(Dir, Name) end,
    Common = [{reuseaddr, true}, binary, {active, false}, {ip, {127, 0, 0, 1}}],
    Leaf = fun(Cert) -> [{certfile, F(Cert ++ ".pem")}, {keyfile, F(Cert ++ "_key.pem")}] end,
    Alpn = [{alpn_preferred_protocols, [<<"h2">>, <<"http/1.1">>]}],
    Listeners = [
        {"good", Leaf("server") ++ Alpn},
        {"noalpn", Leaf("server")},
        {"wrongname", Leaf("wrongname")},
        {"untrusted", Leaf("untrusted")},
        {"tls12", Leaf("server") ++ [{versions, ['tlsv1.2']}]},
        {"mtls", Leaf("server") ++ [{verify, verify_peer}, {fail_if_no_peer_cert, true},
                                    {cacertfile, F("ca.pem")}]}],
    Lines = [begin
                 {ok, L} = ssl:listen(0, Common ++ Opts),
                 {ok, {_, Port}} = ssl:sockname(L),
                 spawn(fun() -> accept_loop(Name, L) end),
                 io_lib:format("~s ~p~n", [Name, Port])
             end || {Name, Opts} <- Listeners],
    ok = file:write_file(PortsFile, Lines),
    io:format("ready~n"),
    wait_stdin().

wait_stdin() ->
    case io:get_line("") of
        eof -> ok;
        _ -> wait_stdin()
    end.

%% The process that serves a connection owns the socket: when it dies the
%% connection goes with it.
accept_loop(Name, L) ->
    case ssl:transport_accept(L) of
        {ok, T} ->
            spawn(fun() -> serve(Name, T) end),
            accept_loop(Name, L);
        _ -> ok
    end.

serve(Name, T) ->
    case ssl:handshake(T, 10000) of
        {ok, S} ->
            ok = ssl:controlling_process(S, self()),
            log("~s handshake ok", [Name]),
            lines(Name, S, <<>>);
        {error, Reason} ->
            log("~s handshake failed ~p", [Name, element(1, Reason)])
    end.

lines(Name, S, Acc) ->
    case ssl:recv(S, 0) of
        {ok, Data} -> handle(Name, S, <<Acc/binary, Data/binary>>);
        {error, closed} ->
            log("~s eof", [Name]),
            ssl:close(S);
        {error, Reason} ->
            log("~s recv error ~p", [Name, Reason])
    end.

handle(Name, S, Acc) ->
    case binary:split(Acc, <<"\n">>) of
        [Line, Rest] ->
            case binary:split(Line, <<" ">>) of
                [<<"sum">>, N] -> handle(Name, S, sum(S, binary_to_integer(N), Rest));
                Parts ->
                    case command(Name, S, Parts) of
                        continue -> handle(Name, S, Rest);
                        stop -> ok
                    end
            end;
        [_] -> lines(Name, S, Acc)
    end.

%% The client sends the bytes right behind the command line, so some of them
%% may already be in Rest.
sum(S, Total, Rest) when byte_size(Rest) >= Total ->
    <<Data:Total/binary, After/binary>> = Rest,
    reply_sum(S, Data),
    After;
sum(S, Total, Rest) ->
    {ok, More} = ssl:recv(S, Total - byte_size(Rest), 20000),
    reply_sum(S, <<Rest/binary, More/binary>>),
    <<>>.

reply_sum(S, Data) ->
    Hex = string:lowercase(binary:encode_hex(crypto:hash(sha256, Data))),
    ssl:send(S, [Hex, "\n"]).

command(_, S, [<<"echo">>, Text]) -> ssl:send(S, [Text, "\n"]), continue;
command(_, S, [<<"burst">>, N]) ->
    lists:foreach(fun(I) -> ssl:send(S, ["m", integer_to_list(I), "\n"]), timer:sleep(100) end,
                  lists:seq(1, binary_to_integer(N))),
    continue;
command(_, S, [<<"rapid">>, N]) ->
    lists:foreach(fun(I) -> ssl:send(S, ["m", integer_to_list(I), "\n"]) end,
                  lists:seq(1, binary_to_integer(N))),
    continue;
command(_, S, [<<"frame">>, N]) ->
    Packet0 = binary_to_integer(N),
    %% "ready" tells the client that nothing it sends from now on is in this
    %% process's line buffer, so the packet is read by the recv below.
    ok = ssl:send(S, <<"ready\n">>),
    ok = ssl:setopts(S, [{packet, Packet0}]),
    {ok, Packet} = ssl:recv(S, 0, 5000),
    ok = ssl:setopts(S, [{packet, 0}]),
    ssl:send(S, [<<"frame:">>, Packet, "\n"]), continue;
command(_, S, [<<"sendframe">>, N]) ->
    ok = ssl:setopts(S, [{packet, binary_to_integer(N)}]),
    ssl:send(S, <<"abc">>),
    ssl:send(S, <<"defgh">>),
    ok = ssl:setopts(S, [{packet, 0}]),
    continue;
command(_, S, [<<"splitframe">>, N]) ->
    Header = case binary_to_integer(N) of 1 -> <<5>>; 2 -> <<0, 5>>; 4 -> <<0, 0, 0, 5>> end,
    <<First:1/binary, Rest/binary>> = <<Header/binary, "hel">>,
    ssl:send(S, First),
    ssl:send(S, Rest),
    ssl:send(S, <<"lo">>),
    continue;
command(_, S, [<<"xs">>, Sizes]) ->
    [A, B] = binary:split(Sizes, <<",">>),
    ssl:send(S, binary:copy(<<"x">>, binary_to_integer(A))),
    timer:sleep(200),
    ssl:send(S, binary:copy(<<"x">>, binary_to_integer(B))),
    continue;
command(_, S, [<<"sni">>]) ->
    {ok, Info} = ssl:connection_information(S, [sni_hostname]),
    Name = case Info of [{sni_hostname, H}] -> H; _ -> "none" end,
    ssl:send(S, [Name, "\n"]), continue;
command(_, S, [<<"alpn">>]) ->
    Proto = case ssl:negotiated_protocol(S) of {ok, P} -> P; _ -> <<"none">> end,
    ssl:send(S, [Proto, "\n"]), continue;
command(_, S, [<<"peer">>]) ->
    Reply = case ssl:peercert(S) of {ok, _} -> <<"cert\n">>; _ -> <<"nocert\n">> end,
    ssl:send(S, Reply), continue;
command(_, S, [<<"big">>, N]) -> ssl:send(S, binary:copy(<<"x">>, binary_to_integer(N))), continue;
command(Name, S, [<<"close">>]) -> ssl:send(S, <<"bye\n">>), timer:sleep(50), ssl:close(S), log("~s closed", [Name]), stop;
command(Name, _S, [<<"closeabort">>]) ->
    %% The owner dies: the connection's TCP socket closes with no close_notify.
    log("~s abort", [Name]),
    exit(kill);
command(Name, S, [<<"waiteof">>]) ->
    case ssl:recv(S, 0, 5000) of
        {error, closed} -> log("~s waiteof-eof", [Name]), stop;
        Other -> log("~s waiteof got ~p", [Name, Other]), stop
    end;
command(_, S, _) -> ssl:send(S, <<"?\n">>), continue.

log(Fmt, Args) -> io:format("~s~n", [lists:flatten(io_lib:format(Fmt, Args))]).
