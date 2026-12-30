%% The ssl client against a BEAM ssl server (tests/ssl_e2e/server.escript) and
%% the local test CA in tests/ssl_fixtures. scripts/test-ssl-client.py starts
%% the server, runs this module natively and on BEAM, and requires the same
%% lines from both. Every line is "Name: Result" with the parts that depend on
%% the run (ports, cipher choice, texts) taken out.
-module(ssl_client_e2e).
-export([main/0]).

main() ->
    {ok, Ports} = file:read_file(os:getenv("SSL_E2E_PORTS")),
    Dir = os:getenv("SSL_E2E_DIR"),
    put(ports, [{binary_to_list(N), binary_to_integer(P)}
                || L <- binary:split(Ports, <<"\n">>, [global]),
                   [N, P] <- [binary:split(L, <<" ">>)]]),
    put(dir, Dir),
    handshake_and_alpn(),
    certificate_checks(),
    versions_and_client_certificates(),
    receiving(),
    large_sends_and_framing(),
    packet_types(),
    split_packets(),
    active_modes(),
    closing(),
    upgrade(),
    tampered_record(),
    close_notify_on_the_wire(),
    data_after_write_shutdown(),
    prefix_before_a_bad_record(),
    unread_boundaries(),
    incomplete_packet_then_error(),
    error_behind_an_exhausted_count(),
    invalid_header_after_the_end(),
    incomplete_packet_then_close(),
    upgrade_refused(),
    suites_and_errors(),
    io:format("ssl_client_e2e ok~n").

port(Name) -> proplists:get_value(Name, get(ports)).
file(Name) -> filename:join(get(dir), Name).
%% A line only the native client prints, for a check that reaches into the
%% connection process, which BEAM's ssl does not have. scripts/test-ssl-client.py
%% checks these lines and leaves them out of the comparison.
native_only(Name, Value) ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ -> io:format("native: ~s: ~1000p~n", [Name, plain(Value)])
    end.

%% One line per result, with maps as sorted lists: OTP orders atom-key maps
%% differently from Nera when it prints them.
out(Name, Value) -> io:format("~s: ~1000p~n", [Name, plain(Value)]).

plain(Map) when is_map(Map) -> {map, lists:sort([{plain(K), plain(V)} || {K, V} <- maps:to_list(Map)])};
plain(List) when is_list(List) -> [plain(E) || E <- List];
plain(Tuple) when is_tuple(Tuple) -> list_to_tuple([plain(E) || E <- tuple_to_list(Tuple)]);
plain(Other) -> Other.

base() -> [binary, {active, false}, {verify, verify_peer}, {cacertfile, file("ca.pem")}].

%% An option the caller names replaces the base one: OTP and Nera agree on that,
%% and not on which of two copies of an option wins.
with_base(Extra) ->
    Keys = [key(E) || E <- Extra],
    Extra ++ [O || O <- base(), not lists:member(key(O), Keys)].

key({Name, _}) -> Name;
key(binary) -> mode;
key(list) -> mode.

connect(Name, Extra) -> ssl:connect("localhost", port(Name), with_base(Extra), 5000).

%% With TLS 1.3 a server that wants a client certificate rejects the client
%% after its handshake is done, so the connection opens and the server's alert
%% follows. Only a read shows it the same way whenever the alert arrives: OTP
%% answers a send made after the alert with {error, closed}, and one made
%% before it with ok, leaving the alert to the next read.
first_io(Name, Extra) ->
    case connect(Name, Extra) of
        {ok, S} ->
            Result = shape(ssl:recv(S, 0, 3000)),
            ssl:close(S),
            {connected_then, Result};
        Other -> shape(Other)
    end.

alpn_mismatch({ok, S}) ->
    Result = ssl:negotiated_protocol(S),
    ssl:close(S),
    {connected, Result};
alpn_mismatch(Other) -> shape(Other).

%% A tls_alert keeps its alert name and loses the text, which names a source line.
shape({error, {tls_alert, {Alert, _}}}) -> {error, {tls_alert, Alert}};
shape({ok, {sslsocket, _, _}}) -> connected;
shape({ok, S}) when is_tuple(S) -> connected;
shape(Other) -> Other.

line(S) ->
    ok = ssl:send(S, <<"echo ", "x", "\n">>),
    {ok, <<"x\n">>} = ssl:recv(S, 0, 3000).

server_cert() ->
    {ok, Pem} = file:read_file(file("server.pem")),
    [{'Certificate', Der, not_encrypted}] = public_key:pem_decode(Pem),
    Der.

handshake_and_alpn() ->
    {ok, S} = connect("good", [{alpn_advertised_protocols, [<<"h2">>, <<"http/1.1">>]}]),
    out("alpn negotiated", ssl:negotiated_protocol(S)),
    line(S),
    out("peercert is the server certificate", ssl:peercert(S) =:= {ok, server_cert()}),
    {ok, Info} = ssl:connection_information(S),
    out("protocol", proplists:get_value(protocol, Info)),
    out("cipher suite is a map", is_map(proplists:get_value(selected_cipher_suite, Info))),
    out("information for two keys", [K || {K, _} <- element(2, ssl:connection_information(S, [protocol, selected_cipher_suite]))]),
    ok = ssl:send(S, <<"sni\n">>),
    out("server saw sni", ssl:recv(S, 10, 3000)),
    ok = ssl:send(S, <<"alpn\n">>),
    out("server saw alpn", ssl:recv(S, 3, 3000)),
    out("peername port is the server's", element(2, element(2, ssl:peername(S))) =:= port("good")),
    out("sockname is local", element(1, element(2, ssl:sockname(S)))),
    ok = ssl:close(S),
    {ok, N} = connect("noalpn", [{alpn_advertised_protocols, [<<"h2">>]}]),
    out("no alpn offered by the server", ssl:negotiated_protocol(N)),
    ssl:close(N),
    {ok, Q} = connect("good", []),
    out("no alpn offered by the client", ssl:negotiated_protocol(Q)),
    ssl:close(Q),
    out("alpn offered and not shared", alpn_mismatch(connect("good", [{alpn_advertised_protocols, [<<"spdy/3">>]}]))),
    {ok, I} = ssl:connect("127.0.0.1", port("good"), base(), 5000),
    out("an ip address is checked against the certificate's ip names", connected),
    ssl:close(I),
    {ok, C} = ssl:connect("127.0.0.1", port("good"), with_base([{server_name_indication, "localhost"}]), 5000),
    ok = ssl:send(C, <<"sni\n">>),
    out("sni chosen by the caller", ssl:recv(C, 10, 3000)),
    ssl:close(C),
    {ok, D} = ssl:connect("localhost", port("good"), with_base([{server_name_indication, disable}]), 5000),
    ok = ssl:send(D, <<"sni\n">>),
    out("sni disabled", ssl:recv(D, 5, 3000)),
    ssl:close(D),
    %% OTP applies the match function; Nera cannot, so it refuses the option
    %% (tests/ssl_policy.erl) and never connects while skipping the rule.
    Rule = connect("good", [{customize_hostname_check, [{match_fun, public_key:pkix_verify_hostname_match_fun(https)}]}]),
    out("customize_hostname_check is applied or refused",
        case Rule of
            {ok, Z} -> ssl:close(Z), applied_or_refused;
            {error, {options, {customize_hostname_check, _}}} -> applied_or_refused
        end).

certificate_checks() ->
    out("unknown ca", shape(connect("untrusted", []))),
    {ok, OtherPem} = file:read_file(file("other_ca.pem")),
    OtherCa = [Der || {'Certificate', Der, not_encrypted} <- public_key:pem_decode(OtherPem)],
    out("cacerts replaces cacertfile", shape(connect("good", [{cacerts, OtherCa}]))),
    out("wrong hostname", shape(connect("wrongname", []))),
    out("verify_none unknown ca", shape(connect("untrusted", [{verify, verify_none}]))),
    out("verify_none wrong hostname", shape(connect("wrongname", [{verify, verify_none}]))),
    out("verify_peer without anchors",
        ssl:connect("localhost", port("good"), [binary, {active, false}, {verify, verify_peer}], 5000)),
    {ok, Pem} = file:read_file(file("ca.pem")),
    Cacerts = [Der || {'Certificate', Der, not_encrypted} <- public_key:pem_decode(Pem)],
    {ok, S} = ssl:connect("localhost", port("good"), [binary, {active, false}, {verify, verify_peer}, {cacerts, Cacerts}], 5000),
    out("cacerts as a list of DER", connected),
    ssl:close(S),
    out("bad verify value", ssl:connect("localhost", port("good"), [{verify, foo}, binary], 5000)),
    out("missing cacertfile", element(1, element(2, ssl:connect("localhost", port("good"),
        [binary, {verify, verify_peer}, {cacertfile, file("nothing.pem")}], 5000)))),
    out("nothing listening", element(1, ssl:connect("localhost", 1, base(), 2000))).

versions_and_client_certificates() ->
    {ok, S} = connect("tls12", []),
    {ok, Info} = ssl:connection_information(S),
    out("tls 1.2 server", proplists:get_value(protocol, Info)),
    line(S),
    ssl:close(S),
    out("tls 1.3 only against a tls 1.2 server", shape(connect("tls12", [{versions, ['tlsv1.3']}]))),
    {ok, T} = connect("good", [{versions, ['tlsv1.2']}]),
    out("client limited to tls 1.2", proplists:get_value(protocol, element(2, ssl:connection_information(T)))),
    ssl:close(T),
    out("client certificate required and missing", first_io("mtls", [])),
    {ok, M} = connect("mtls", [{certfile, file("client.pem")}, {keyfile, file("client_key.pem")}]),
    ok = ssl:send(M, <<"peer\n">>),
    out("client certificate sent", ssl:recv(M, 0, 3000)),
    out("client certificate from another CA", first_io("mtls", [{certfile, file("untrusted.pem")},
                                                              {keyfile, file("untrusted_key.pem")}])),
    ssl:close(M).

receiving() ->
    {ok, S} = connect("good", []),
    ok = ssl:send(S, <<"echo abcdefghij\n">>),
    out("recv exactly 4", ssl:recv(S, 4, 3000)),
    out("recv exactly 4 again", ssl:recv(S, 4, 3000)),
    out("recv the rest", ssl:recv(S, 0, 3000)),
    out("recv times out", ssl:recv(S, 1, 200)),
    ok = ssl:send(S, <<"big 100000\n">>),
    {ok, Big} = ssl:recv(S, 100000, 5000),
    out("big recv size", byte_size(Big)),
    ok = ssl:send(S, [<<"ec">>, "ho ", [<<"io">>, $l], <<"ist\n">>]),
    out("iolist send", ssl:recv(S, 0, 3000)),
    ok = ssl:setopts(S, [{active, true}]),
    out("recv while active", ssl:recv(S, 0, 100)),
    ssl:close(S),
    {ok, Default} = ssl:connect("localhost", port("good"),
                                [{active, false}, {verify, verify_peer}, {cacertfile, file("ca.pem")}], 5000),
    ok = ssl:send(Default, <<"echo dflt\n">>),
    out("a socket with no mode option returns lists", ssl:recv(Default, 0, 3000)),
    ssl:close(Default),
    {ok, L} = connect("good", [list]),
    ok = ssl:send(L, <<"echo list\n">>),
    out("list mode", ssl:recv(L, 0, 3000)),
    ok = ssl:setopts(L, [{packet, line}, binary]),
    ok = ssl:send(L, <<"echo one\n">>),
    out("line packet", ssl:recv(L, 0, 3000)),
    out("getopts", lists:sort(element(2, ssl:getopts(L, [active, packet, mode])))),
    ssl:close(L).

hex(Bin) -> [hex_digit(N) || <<B>> <= Bin, N <- [B bsr 4, B band 15]].

hex_digit(N) when N < 10 -> $0 + N;
hex_digit(N) -> $a + N - 10.

large_sends_and_framing() ->
    {ok, S} = connect("good", []),
    Data = << <<(I rem 251)>> || I <- lists:seq(1, 300000) >>,
    ok = ssl:send(S, [<<"sum 300000\n">>]),
    ok = ssl:send(S, Data),
    Expected = hex(crypto:hash(sha256, Data)),
    {ok, Digest} = ssl:recv(S, 65, 20000),
    out("300000 bytes sent in one call arrive whole", Digest =:= list_to_binary([Expected, "\n"])),
    ssl:close(S),
    [framing(N) || N <- [1, 2, 4]],
    ok.

%% A packet type frames what is sent and decodes what is read, in both directions.
framing(N) ->
    {ok, S} = connect("good", []),
    Name = fun(Text) -> lists:flatten(io_lib:format("packet ~p: ~s", [N, Text])) end,
    ok = ssl:send(S, ["frame ", integer_to_list(N), "\n"]),
    {ok, <<"ready\n">>} = ssl:recv(S, 6, 5000),
    ok = ssl:setopts(S, [{packet, N}]),
    out(Name("send adds the header"), ssl:send(S, <<"hello">>)),
    ok = ssl:setopts(S, [{packet, raw}]),
    out(Name("the server read one packet"), ssl:recv(S, 0, 3000)),
    ok = ssl:send(S, ["sendframe ", integer_to_list(N), "\n"]),
    ok = ssl:setopts(S, [{packet, N}]),
    out(Name("first packet"), ssl:recv(S, 0, 3000)),
    out(Name("second packet"), ssl:recv(S, 0, 3000)),
    ok = ssl:setopts(S, [{packet, 0}]),
    out(Name("packet 0 is raw"), ssl:getopts(S, [packet])),
    ssl:close(S).

%% A packet whose header and payload arrive cut into separate TLS records is
%% still one packet, and an unterminated line stops at packet_size.
split_packets() ->
    [begin
         {ok, S} = connect("good", []),
         ok = ssl:send(S, ["splitframe ", integer_to_list(N), "\n"]),
         ok = ssl:setopts(S, [{packet, N}]),
         out(io_lib:format("packet ~p cut into records", [N]), ssl:recv(S, 0, 3000)),
         ssl:close(S)
     end || N <- [1, 2, 4]],
    {ok, E} = connect("good", []),
    ok = ssl:send(E, <<"xs 40,60\n">>),
    ok = ssl:setopts(E, [{packet, line}, {packet_size, 100}]),
    native_only("a line that reaches packet_size in two records is delivered", case ssl:recv(E, 0, 3000) of {ok, X} -> byte_size(X); Other0 -> Other0 end),
    ssl:close(E),
    {ok, L} = connect("good", []),
    ok = ssl:send(L, <<"big 3000\n">>),
    ok = ssl:setopts(L, [{packet, line}, {packet_size, 100}]),
    %% As with gen_tcp, an unterminated line is cut at packet_size; OTP's ssl
    %% refuses it, so only the native client is checked.
    native_only("an unterminated line is cut at packet_size", case ssl:recv(L, 0, 3000) of {ok, B} -> byte_size(B); Other -> Other end),
    ssl:close(L).

%% The server's echo command answers the bytes it was sent, so a client that
%% sends length-prefixed or HTTP bytes reads them back as packets.
packet_types() ->
    %% A packet type also frames what is sent, so each command goes out raw and
    %% the type is set before the answer is read.
    {ok, S} = connect("good", []),
    ok = ssl:send(S, <<"echo ", 3, "abc", 10>>),
    ok = ssl:setopts(S, [{packet, 1}]),
    out("packet 1", ssl:recv(S, 0, 3000)),
    out("a header without its packet", ssl:recv(S, 0, 100)),
    ssl:close(S),
    {ok, F} = connect("good", []),
    ok = ssl:send(F, <<"echo ", 0, 0, 0, 2, "hi", 10>>),
    ok = ssl:setopts(F, [{packet, 4}]),
    out("packet 4", ssl:recv(F, 0, 3000)),
    ssl:close(F),
    {ok, H} = connect("good", []),
    ok = ssl:send(H, <<"echo GET /x HTTP/1.1\r", 10, "echo Host: a\r", 10, "echo \r", 10, "echo GET /y HTTP/1.1\r", 10>>),
    ok = ssl:setopts(H, [{packet, http_bin}]),
    out("http request line", ssl:recv(H, 0, 3000)),
    out("then a header", ssl:recv(H, 0, 3000)),
    out("then the end of the headers", ssl:recv(H, 0, 3000)),
    out("then a request line again", ssl:recv(H, 0, 3000)),
    ssl:close(H),
    %% A packet that is not complete leaves a wait for its remaining bytes; a
    %% lower packet_size then applies to the bytes already received.
    {ok, L} = connect("good", []),
    ok = ssl:send(L, <<"echo ", 9, "ab", 10>>),
    ok = ssl:setopts(L, [{packet, 1}, {packet_size, 20}]),
    out("an incomplete packet", ssl:recv(L, 0, 300)),
    ok = ssl:setopts(L, [{packet_size, 5}]),
    out("a lower packet_size applies to it", ssl:recv(L, 0, 300)),
    ssl:close(L).

collect(S, Acc) ->
    receive
        {ssl, S, Data} -> collect(S, [Data | Acc]);
        {ssl_closed, S} -> lists:reverse([ssl_closed | Acc]);
        {ssl_passive, S} -> lists:reverse([ssl_passive | Acc]);
        {ssl_error, S, _} -> lists:reverse([ssl_error | Acc])
    after 700 -> lists:reverse(Acc)
    end.

%% With the server sending each line as its own record, every message is one
%% line, however the records arrived on the wire.
once_each(_, 0, Acc) -> lists:reverse(Acc);
once_each(S, N, Acc) ->
    receive
        {ssl, S, D} ->
            ok = ssl:setopts(S, [{active, once}]),
            once_each(S, N - 1, [D | Acc])
    after 3000 -> lists:reverse(Acc)
    end.

active_modes() ->
    {ok, S} = connect("good", [{active, once}]),
    ok = ssl:send(S, <<"burst 3\n">>),
    D1 = receive {ssl, S, D} -> D after 3000 -> timeout end,
    out("once delivers a message", is_binary(D1)),
    out("once delivers only one", collect(S, [])),
    ok = ssl:setopts(S, [{active, once}]),
    D2 = receive {ssl, S, E} -> E after 3000 -> timeout end,
    out("once again delivers a message", is_binary(D2)),
    ok = ssl:setopts(S, [{active, true}]),
    Rest = collect(S, []),
    out("true delivers the rest, in order", iolist_to_binary([D1, D2 | Rest])),
    ok = ssl:send(S, <<"burst 3\n">>),
    out("true delivers all", iolist_to_binary(collect(S, []))),
    ok = ssl:setopts(S, [{active, false}]),
    out("getopts active", ssl:getopts(S, [active])),
    ssl:close(S),
    {ok, R} = connect("good", [{active, true}]),
    ok = ssl:send(R, <<"rapid 50\n">>),
    All = iolist_to_binary(collect(R, [])),
    out("records sent back to back arrive whole and in order",
        All =:= iolist_to_binary([["m", integer_to_list(I), "\n"] || I <- lists:seq(1, 50)])),
    ssl:close(R),
    {ok, Q} = connect("good", [{active, once}]),
    ok = ssl:send(Q, <<"rapid 6\n">>),
    Messages = once_each(Q, 6, []),
    out("active once delivers every line in order", iolist_to_binary(Messages)),
    %% OTP may join records that arrive together; Nera never does.
    native_only("active once hands over one record per message", Messages),
    ssl:close(Q),
    {ok, X} = connect("good", [{active, false}, {packet, 2}, {packet_size, 3}]),
    ok = ssl:send(X, <<"sendframe 2\n">>),
    ok = ssl:setopts(X, [{active, true}]),
    out("a packet over packet_size is an ssl_error", lists:last(collect(X, [])) =:= ssl_error),
    ssl:close(X),
    {ok, Y} = connect("good", [{active, false}]),
    ok = ssl:send(Y, <<"burst 3\n">>),
    ok = ssl:setopts(Y, [{active, 1}]),
    out("active 1 delivers one then passive", collect(Y, [])),
    ok = ssl:setopts(Y, [{active, 3}]),
    ok = ssl:setopts(Y, [{active, 2}]),
    out("a count adds to the count", ssl:getopts(Y, [active])),
    out("a count past the limit", ssl:setopts(Y, [{active, 32767}])),
    ok = ssl:setopts(Y, [{active, -5}]),
    out("a negative count ends the active mode", {ssl:getopts(Y, [active]), collect(Y, [])}),
    ssl:close(Y),
    {ok, N} = connect("good", [{active, false}]),
    ok = ssl:send(N, <<"burst 3\n">>),
    ok = ssl:setopts(N, [{active, 2}]),
    out("active 2 delivers two then passive", collect(N, [])),
    out("passive after the count", ssl:getopts(N, [active])),
    out("the third stays for recv", ssl:recv(N, 0, 3000)),
    ssl:close(N),
    {ok, O} = connect("good", [{active, false}]),
    Self = self(),
    Other = spawn(fun() -> receive {go, Sock} -> Self ! {other, collect(Sock, [])} end end),
    ok = ssl:controlling_process(O, Other),
    ok = ssl:setopts(O, [{active, true}]),
    ok = ssl:send(O, <<"burst 2\n">>),
    Other ! {go, O},
    out("the new owner gets the messages", receive {other, Got} -> Got after 3000 -> timeout end),
    out("the old owner gets none", collect(O, [])),
    ssl:close(O).

closing() ->
    {ok, S} = connect("good", [{active, true}]),
    ok = ssl:send(S, <<"close\n">>),
    out("server closes while active", collect(S, [])),
    out("send after close", ssl:send(S, <<"x">>)),
    ssl:close(S),
    {ok, P} = connect("good", []),
    ok = ssl:send(P, <<"close\n">>),
    out("passive reads the last data", ssl:recv(P, 0, 3000)),
    out("then closed", ssl:recv(P, 0, 3000)),
    out("close again", ssl:close(P)),
    {ok, H} = connect("good", []),
    ok = ssl:send(H, <<"waiteof\n">>),
    out("shutdown write", ssl:shutdown(H, write)),
    out("send after shutdown", element(1, ssl:send(H, <<"x">>))),
    ssl:close(H),
    {ok, Half} = connect("good", []),
    out("shutdown read", ssl:shutdown(Half, read)),
    out("a read after it ends", ssl:recv(Half, 0, 3000)),
    out("a send after it", ssl:send(Half, <<"echo still\n">>)),
    ssl:close(Half),
    {ok, A} = connect("good", []),
    ok = ssl:send(A, <<"closeabort\n">>),
    out("peer drops the connection", ssl:recv(A, 0, 3000)),
    ssl:close(A),
    {ok, B} = connect("good", [{active, true}]),
    ok = ssl:send(B, <<"closeabort\n">>),
    out("peer drops while active", collect(B, [])),
    ssl:close(B),
    {ok, G} = connect("good", []),
    out("a recv with a short timeout", ssl:recv(G, 0, 50)),
    expired_request(G),
    out("close with a timeout", ssl:close(G, 3000)),
    close_timeout(),
    send_timeout_option(),
    send_to_a_stalled_peer(),
    {ok, G2} = connect("good", []),
    out("getstat counts bytes", [K || {K, _} <- element(2, ssl:getstat(G2, [recv_oct, send_oct]))]),
    out("getstat/1 has recv_oct", lists:keymember(recv_oct, 1, element(2, ssl:getstat(G2)))),
    ssl:close(G2).

%% A request whose deadline has passed is refused and has no effect. This
%% speaks to Nera's connection process, so BEAM skips it.
%% A closing connection tells its peer with one close_notify record before the
%% transport ends. The relay counts what the client sent in all: the same
%% traffic ended through ssl:close and ended by closing the transport under it
%% differs by that record.
close_notify_on_the_wire() ->
    Ended = fun(How) ->
        {Port, Relay, L} = relay(true),
        {ok, Tcp} = gen_tcp:connect("localhost", Port, [binary, {active, false}], 5000),
        {ok, S} = ssl:connect(Tcp, with_base([{active, false}, {versions, ['tlsv1.3']}]), 5000),
        line(S),
        case How of
            orderly -> ssl:close(S);
            transport -> gen_tcp:close(Tcp)
        end,
        End = receive {relay_client_end, Relay, Bytes} -> Bytes after 3000 -> exit({relay_silent, How}) end,
        gen_tcp:close(L),
        End
    end,
    Orderly = Ended(orderly),
    Bare = Ended(transport),
    %% What the relay sees is each record's type and length, whatever the TCP
    %% reads were. Under TLS 1.3 a close_notify is an encrypted record of 19
    %% bytes (2 alert, 1 inner type, 16 tag); its content is encrypted, and the
    %% core unit tests own that it is a close_notify alert. An orderly close
    %% sends exactly one record more than the same session ended at the
    %% transport, and nothing partial follows any record.
    {OrderlyRecords, <<>>} = records(Orderly),
    {BareRecords, <<>>} = records(Bare),
    Sent = OrderlyRecords =:= BareRecords ++ [{23, 19}],
    true = Sent orelse exit({no_close_notify_record, OrderlyRecords, BareRecords}),
    out("an orderly close sends one close_notify record before the end", Sent).

%% The complete TLS records in the bytes as {Type, Length}, and what is left.
records(Bin) -> records(Bin, []).

records(<<Type, _, _, Len:16, Body/binary>>, Acc) when byte_size(Body) >= Len ->
    <<_:Len/binary, Rest/binary>> = Body,
    records(Rest, [{Type, Len} | Acc]);
records(Rest, Acc) -> {lists:reverse(Acc), Rest}.

expired_request(S) ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            {sslsocket, _, Conn} = S,
            Ref = erlang:monitor(process, Conn, [{alias, demonitor}]),
            Conn ! {ssl_call, {self(), Ref}, erlang:monotonic_time(millisecond) - 1, {setopts, [{active, true}]}},
            Answer = receive {Ref, R} -> R after 3000 -> no_answer end,
            erlang:demonitor(Ref, [flush]),
            native_only("an expired request is refused", Answer),
            expired_receive_and_send(),
            native_only("and changes nothing", ssl:getopts(S, [active]))
    end.

%% A receive whose caller already gave up leaves the data for the next read,
%% and a send that waited longer than the socket's send_timeout is not written.
expired_receive_and_send() ->
    {ok, S} = connect("good", []),
    {sslsocket, _, Conn} = S,
    ok = ssl:send(S, <<"echo kept\n">>),
    Past = erlang:monotonic_time(millisecond) - 5000,
    Ref = erlang:monitor(process, Conn, [{alias, demonitor}]),
    Conn ! {ssl_call, {self(), Ref}, Past, {recv, 0, false}},
    Refused = receive {Ref, R} -> R after 3000 -> no_answer end,
    erlang:demonitor(Ref, [flush]),
    native_only("a receive whose time is long past is refused", Refused),
    native_only("the data is still there for the next read", ssl:recv(S, 0, 3000)),
    %% Bytes are buffered and the caller's time ran out a moment ago, inside the
    %% grace the caller still waits: the receive is judged by its deadline and
    %% leaves the bytes alone, while an explicit zero-timeout poll takes them.
    ok = ssl:send(S, <<"rapid 3\n">>),
    {ok, <<"m1\nm">>} = ssl:recv(S, 4, 3000),
    Ref3 = erlang:monitor(process, Conn, [{alias, demonitor}]),
    Conn ! {ssl_call, {self(), Ref3}, erlang:monotonic_time(millisecond) - 100, {recv, 0, false}},
    Judged = receive {Ref3, R3} -> R3 after 3000 -> no_answer end,
    erlang:demonitor(Ref3, [flush]),
    native_only("a receive that ran out of time with bytes buffered is refused", Judged),
    native_only("the buffered bytes stay unread for a zero-timeout poll", ssl:recv(S, 0, 0)),
    {ok, <<"m3\n">>} = ssl:recv(S, 0, 3000),
    ok = ssl:setopts(S, [{send_timeout, 100}]),
    Ref2 = erlang:monitor(process, Conn, [{alias, demonitor}]),
    Conn ! {ssl_call, {self(), Ref2}, infinity, {send, <<"echo late\n">>, erlang:monotonic_time(millisecond) - 1000}},
    Late = receive {Ref2, R2} -> R2 after 3000 -> no_answer end,
    erlang:demonitor(Ref2, [flush]),
    native_only("a send that waited past send_timeout is refused", Late),
    ok = ssl:send(S, <<"echo next\n">>),
    native_only("and was never written", ssl:recv(S, 0, 3000)),
    ssl:close(S).

%% send_timeout set through ssl is kept and reported, and a bad one is refused.
send_timeout_option() ->
    {ok, S} = connect("good", [{send_timeout, 250}]),
    native_only("send_timeout given at connect is reported", ssl:getopts(S, [send_timeout])),
    ok = ssl:setopts(S, [{send_timeout, infinity}]),
    native_only("and setopts changes it", ssl:getopts(S, [send_timeout])),
    native_only("a bad send_timeout is refused", element(1, ssl:setopts(S, [{send_timeout, -1}]))),
    ssl:close(S),
    %% The TCP socket owns the setting, so an upgraded socket reports the value
    %% it already had and an update is seen by both.
    {ok, Tcp} = gen_tcp:connect("localhost", port("good"), [binary, {active, false}, {send_timeout, 700}], 5000),
    {ok, U} = ssl:connect(Tcp, with_base([{active, false}]), 5000),
    native_only("an upgraded socket reports its inherited send_timeout", ssl:getopts(U, [send_timeout])),
    ok = ssl:setopts(U, [{send_timeout, 900}]),
    native_only("and a later update reaches the TCP socket", inet:getopts(Tcp, [send_timeout])),
    ssl:close(U).

%% An error that arrives with the records of an exhausted active count waits
%% behind them: the count ends with ssl_passive, and the later active mode gets
%% the rest of the data and then ssl_error, never ssl_closed.
error_behind_an_exhausted_count() ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            {Port, Relay, L} = relay(),
            {ok, S} = ssl:connect("localhost", Port, with_base([{active, false}]), 5000),
            tell(Relay, hold_corrupt),
            ok = ssl:send(S, <<"rapid 2\nclose\n">>),
            ok = ssl:setopts(S, [{active, 1}]),
            native_only("one message of an active count of one", collect(S, [])),
            ok = ssl:setopts(S, [{active, true}]),
            native_only("then the rest and the error", collect(S, [])),
            ssl:close(S),
            gen_tcp:close(L)
    end.

%% A buffered packet header that is invalid when the connection has already
%% ended is reported once and nothing is kept: the process finishes. The end of
%% the connection is injected, which only the native client can take.
invalid_header_after_the_end() ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            {ok, S} = connect("good", []),
            {sslsocket, Tcp, Conn} = S,
            Mon = erlang:monitor(process, Conn),
            ok = ssl:send(S, <<"rapid 3\n">>),
            {ok, <<"m1\nm">>} = ssl:recv(S, 4, 3000),
            ok = ssl:setopts(S, [{packet, 2}, {packet_size, 1}]),
            Conn ! {tcp_closed, Tcp},
            Result = ssl:recv(S, 0, 3000),
            native_only("an invalid header after the end is reported", element(1, element(2, Result))),
            native_only("and the process finishes after the invalid header", receive {'DOWN', Mon, process, Conn, _} -> down after 3000 -> alive end)
    end.

%% A close that has no time left ends the connection and releases its
%% transport before it returns.
close_timeout() ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            {ok, S} = connect("good", []),
            {sslsocket, Tcp, Conn} = S,
            Mon = erlang:monitor(process, Conn),
            Started = erlang:monotonic_time(millisecond),
            Result = ssl:close(S, 0),
            native_only("close without time", Result),
            native_only("and returns at once", erlang:monotonic_time(millisecond) - Started < 500),
            native_only("the transport is released when it returns", released(Tcp)),
            native_only("and the connection process then finishes", receive {'DOWN', Mon, process, Conn, _} -> down after 3000 -> alive end)
    end.

%% The caller's TCP socket is left as it was when the native configuration is
%% refused: a key that does not match its certificate.
upgrade_refused() ->
    {ok, Tcp} = gen_tcp:connect("localhost", port("good"), [binary, {active, false}, {nodelay, false}], 5000),
    Result = ssl:connect(Tcp, with_base([{certfile, file("client.pem")}, {keyfile, file("server_key.pem")},
                                         {nodelay, true}]), 5000),
    native_only("a mismatched key is refused", element(1, Result)),
    native_only("the tcp options are unchanged", inet:getopts(Tcp, [nodelay])),
    native_only("the tcp socket is still open", released(Tcp)),
    gen_tcp:close(Tcp).

upgrade() ->
    {ok, Tcp} = gen_tcp:connect("localhost", port("good"), [binary, {active, false}], 5000),
    {ok, S} = ssl:connect(Tcp, [{server_name_indication, "localhost"} | base()], 5000),
    line(S),
    out("upgraded socket", connected),
    ssl:close(S).

%% A relay between the client and the BEAM server. It can flip a byte of the
%% next record the server sends, or hold the server's records back until told,
%% so a test decides exactly when the client sees them.
relay() -> relay(false).

relay(Report) -> relay(Report, []).

%% ClientOptions are set on the relay's end of the client connection.
relay(Report, ClientOptions) ->
    {ok, L} = gen_tcp:listen(0, [binary, {active, false}, {ip, {127, 0, 0, 1}}]),
    {ok, Port} = inet:port(L),
    GoodPort = port("good"),
    Test = self(),
    Relay = spawn(fun() ->
        Me = self(),
        {ok, Client} = gen_tcp:accept(L),
        ok = inet:setopts(Client, ClientOptions),
        {ok, Server} = gen_tcp:connect({127, 0, 0, 1}, GoodPort, [binary, {active, false}]),
        put(client_pipe, spawn(fun() -> pipe(Client, Server, {Report, Test, Me}, <<>>) end)),
        pipe(Server, Client, pass)
    end),
    {Port, Relay, L}.

tell(Relay, Command) ->
    Relay ! {Command, self()},
    receive {relay, Command} -> ok after 3000 -> exit({relay_silent, Command}) end.

%% A record that fails to decrypt is a real TLS alert on an established connection.
tampered_record() ->
    {Port, Relay, L} = relay(),
    {ok, S} = ssl:connect("localhost", Port, with_base([{active, false}]), 5000),
    line(S),
    tell(Relay, corrupt),
    ok = ssl:setopts(S, [{active, true}]),
    ssl:send(S, <<"echo x\n">>),
    Result = receive
                 {ssl_error, S, {tls_alert, {Alert, _}}} -> {ssl_error, Alert};
                 Other -> {unexpected, Other}
             after 3000 -> timeout
             end,
    out("a record that fails to decrypt is an ssl_error", Result),
    out("nothing follows the ssl_error", receive {ssl_closed, S} -> ssl_closed after 500 -> nothing end),
    ssl:close(S),
    gen_tcp:close(L).

%% The server's last records arrive in one piece and the final one is damaged:
%% the valid ones before it are delivered, then the error.
prefix_before_a_bad_record() ->
    {Port, Relay, L} = relay(),
    {ok, S} = ssl:connect("localhost", Port, with_base([{active, false}]), 5000),
    tell(Relay, hold_corrupt),
    ok = ssl:setopts(S, [{active, true}]),
    ok = ssl:send(S, <<"rapid 2\nclose\n">>),
    native_only("the valid records before the damaged one, then the error", collect(S, [])),
    ssl:close(S),
    gen_tcp:close(L).

%% The failure arrives behind an incomplete framed packet: the owner is told
%% about the error, not about a plain close, and the connection process ends
%% with the undecodable bytes dropped.
incomplete_packet_then_error() ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ ->
            {Port, Relay, L} = relay(),
            {ok, S} = ssl:connect("localhost", Port, with_base([{active, false}]), 5000),
            {sslsocket, _, Conn} = S,
            Mon = erlang:monitor(process, Conn),
            tell(Relay, hold_corrupt),
            ok = ssl:send(S, <<"rapid 1\nclose\n">>),
            ok = ssl:setopts(S, [{packet, 2}, {active, true}]),
            native_only("an incomplete packet then a bad record reports the error", collect(S, [])),
            native_only("and the connection process finishes", receive {'DOWN', Mon, process, Conn, _} -> down after 3000 -> alive end),
            gen_tcp:close(L)
    end.

%% An exact read takes part of a record; what is left stays one record.
unread_boundaries() ->
    {ok, S} = connect("good", []),
    ok = ssl:send(S, <<"rapid 3\n">>),
    out("an exact read across records", ssl:recv(S, 5, 3000)),
    Pieces = once_until(S, 4, []),
    native_only("the rest of the last record, then the next record", Pieces),
    out("all of it arrives in order", iolist_to_binary(Pieces)),
    ssl:close(S).

once_until(_, N, Acc) when N =< 0 -> lists:reverse(Acc);
once_until(S, N, Acc) ->
    ok = ssl:setopts(S, [{active, once}]),
    receive {ssl, S, D} -> once_until(S, N - byte_size(D), [D | Acc])
    after 3000 -> lists:reverse(Acc)
    end.

%% The peer closes in the middle of a packet: the read reports the end and the
%% connection process finishes.
incomplete_packet_then_close() ->
    {ok, S} = connect("good", []),
    Mon = case os:getenv("SSL_E2E_NATIVE") of
              false -> undefined;
              _ -> {sslsocket, _, Conn} = S, {Conn, erlang:monitor(process, Conn)}
          end,
    ok = ssl:send(S, <<"echo ", 0, 9, "ab", 10, "closeabort", 10>>),
    ok = ssl:setopts(S, [{packet, 2}]),
    out("an incomplete packet at the end", ssl:recv(S, 0, 3000)),
    case Mon of
        undefined -> ok;
        {C, M} -> native_only("the connection process finishes", receive {'DOWN', M, process, C, _} -> down after 3000 -> alive end)
    end.

%% A peer that stopped reading holds a write until the socket's send_timeout; the
%% send then returns the timeout and the connection ends, since part of a TLS
%% record may be on the wire.
send_to_a_stalled_peer() ->
    case os:getenv("SSL_E2E_NATIVE") of
        false -> ok;
        _ -> stalled_peer_native()
    end.

stalled_peer_native() ->
    {Port, Relay, L} = relay(),
    {ok, S} = ssl:connect("localhost", Port, with_base([{active, false}, {send_timeout, 300}]), 5000),
    {sslsocket, Tcp, Conn} = S,
    line(S),
    tell(Relay, stall),
    Mon = erlang:monitor(process, Conn),
    Big = binary:copy(<<"x">>, 33554432),
    Started = erlang:monotonic_time(millisecond),
    Result = ssl:send(S, Big),
    Took = erlang:monotonic_time(millisecond) - Started,
    native_only("a send to a peer that stopped reading times out", Result),
    %% The write is cut at the configured 300 ms; 2000 ms is fixture slack for a
    %% loaded machine.
    native_only("and returns near the send_timeout", Took >= 250 andalso Took < 300 + 2000),
    native_only("and the transport is released when send returns", element(1, inet:peername(Tcp))),
    native_only("and the connection ends", receive {'DOWN', Mon, process, Conn, _} -> down after 3000 -> alive end),
    erlang:demonitor(Mon, [flush]),
    native_only("and later calls see it closed", ssl:recv(S, 0, 1000)),
    ssl:close(S),
    Relay ! unstall,
    gen_tcp:close(L),
    %% A transport that is gone is reported even for an empty send.
    {ok, S2} = connect("good", []),
    {sslsocket, Tcp2, _} = S2,
    gen_tcp:close(Tcp2),
    native_only("an empty send after the transport is gone is closed", ssl:send(S2, <<>>)),
    ssl:close(S2).

released(Tcp) -> element(1, inet:peername(Tcp)).

%% The server answers, the relay holds the answer, the client shuts its write
%% side down, and only then does the answer reach the client. A write shutdown
%% is a half-close (NERA-824): the client still reads it. The relay keeps its
%% client connection open after the client's end arrives; with the default
%% exit_on_close it would close it and drop the held answer.
data_after_write_shutdown() ->
    {Port, Relay, L} = relay(false, [{exit_on_close, false}]),
    {ok, S} = ssl:connect("localhost", Port, with_base([]), 5000),
    line(S),
    tell(Relay, hold),
    ok = ssl:send(S, <<"echo late\n">>),
    receive {relay, held} -> ok after 3000 -> exit(nothing_held) end,
    out("shutdown write", ssl:shutdown(S, write)),
    Relay ! release,
    out("the answer that arrives after the shutdown is read", ssl:recv(S, 0, 3000)),
    out("then the end", ssl:recv(S, 0, 3000)),
    ssl:close(S),
    gen_tcp:close(L).

%% The client's side of the relay. When asked to report it tells the test, once
%% the client's end closes, the relay it belongs to and every byte the client
%% sent, so a test reads whole TLS records whatever the TCP reads were.
pipe(From, To, {Report, Test, Me} = Who, All) ->
    %% Once told to stall, the relay stops reading the client, so the client's
    %% writes back up like a peer that stopped reading.
    receive stall -> receive unstall -> ok end after 0 -> ok end,
    case gen_tcp:recv(From, 0, 20) of
        {error, timeout} -> pipe(From, To, Who, All);
        {ok, Data} -> gen_tcp:send(To, Data), pipe(From, To, Who, <<All/binary, Data/binary>>);
        {error, _} ->
            Report andalso (Test ! {relay_client_end, Me, All}),
            gen_tcp:close(To)
    end.

pipe(From, To, Mode) ->
    receive
        {hold_corrupt, Pid} -> Pid ! {relay, hold_corrupt}, pipe(From, To, {hold_corrupt, []});
        {corrupt, Pid} -> Pid ! {relay, corrupt}, pipe(From, To, corrupt);
        unstall -> get(client_pipe) ! unstall, pipe(From, To, Mode);
        {stall, Pid} -> get(client_pipe) ! stall, Pid ! {relay, stall}, pipe(From, To, Mode);
        {hold, Pid} -> Pid ! {relay, hold}, pipe(From, To, {hold, Pid, []});
        release ->
            case Mode of
                {hold, _, Held} -> [gen_tcp:send(To, D) || D <- lists:reverse(Held)];
                _ -> ok
            end,
            pipe(From, To, pass)
    after 0 ->
        case gen_tcp:recv(From, 0, 20) of
            {ok, Data} -> pipe(From, To, forward(To, Mode, Data));
            {error, timeout} -> pipe(From, To, Mode);
            {error, _} ->
                case Mode of
                    {hold, _, Held} -> [gen_tcp:send(To, D) || D <- lists:reverse(Held)];
                    %% What the server sent, up to its close, as one piece with
                    %% the last record damaged.
                    {hold_corrupt, Held} -> forward(To, corrupt, iolist_to_binary(lists:reverse(Held)));
                    _ -> ok
                end,
                gen_tcp:close(To)
        end
    end.

forward(To, pass, Data) -> gen_tcp:send(To, Data), pass;
forward(To, corrupt, Data) ->
    Size = byte_size(Data) - 1,
    <<Head:Size/binary, Last>> = Data,
    gen_tcp:send(To, <<Head/binary, (Last bxor 255)>>),
    pass;
forward(_, {hold, Pid, Held}, Data) -> Pid ! {relay, held}, {hold, Pid, [Data | Held]};
forward(_, {hold_corrupt, Held}, Data) -> {hold_corrupt, [Data | Held]}.

suites_and_errors() ->
    out("start", ssl:start()),
    out("supported versions", proplists:get_value(supported, ssl:versions())),
    Suites13 = ssl:cipher_suites(exclusive, 'tlsv1.3'),
    out("tls 1.3 exclusive suites have AES-256-GCM",
        lists:member(#{key_exchange => any, cipher => aes_256_gcm, mac => aead, prf => sha384}, Suites13)),
    out("every suite is a map", lists:all(fun is_map/1, ssl:cipher_suites(default, 'tlsv1.2'))),
    Ecdhe = ssl:str_to_suite("ECDHE-RSA-AES128-GCM-SHA256"),
    out("str_to_suite", Ecdhe),
    out("str_to_suite unknown", ssl:str_to_suite("NOPE")),
    out("filter keeps matching", ssl:filter_cipher_suites([Ecdhe | Suites13],
        [{key_exchange, fun(any) -> true; (_) -> false end}]) =:= Suites13),
    out("format_error closed", ssl:format_error(closed)),
    out("format_error options", ssl:format_error({options, {verify, foo}})),
    out("format_error timeout", ssl:format_error(timeout)),
    Ecdsa = ssl:str_to_suite("ECDHE-ECDSA-AES128-GCM-SHA256"),
    {ok, S} = connect("good", [{ciphers, [Ecdsa]}, {versions, ['tlsv1.2']}]),
    {ok, Info} = ssl:connection_information(S),
    out("ciphers option restricts the suite", proplists:get_value(selected_cipher_suite, Info)),
    ssl:close(S).
