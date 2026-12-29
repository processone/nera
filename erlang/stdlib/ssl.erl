%% OTP's ssl API over the rustls connection core behind ssl:nera_native/2.
%%
%% The core only turns bytes into bytes. Everything that touches a socket is
%% here, written once over gen_tcp and inet, so the Unix reactor and Windows
%% run the same code. A connection is one process
%% that owns the TCP socket and the core: it reads the socket one message at a
%% time, only while the caller wants data (an active mode, or a pending recv),
%% and answers calls from any process. Messages for the owner are
%% {ssl, Socket, Data}, {ssl_closed, Socket}, {ssl_error, Socket, Reason} and
%% {ssl_passive, Socket}.
%%
%% Differences from OTP are listed in docs/KNOWN_LIMITS.md: certificate rules the
%% core cannot apply (verify_fun, depth, crl_check, ...) are refused rather than
%% skipped, only TLS 1.2 and 1.3 with ECDHE suites are offered, and
%% connection_information/1 reports a short list of keys.
-module(ssl).
-export([start/0, start/1, stop/0, versions/0, connect/2, connect/3, connect/4,
         send/2, recv/2, recv/3, close/1, close/2, shutdown/2, setopts/2, getopts/2,
         controlling_process/2, peername/1, sockname/1, peercert/1,
         negotiated_protocol/1, connection_information/1, connection_information/2,
         getstat/1, getstat/2, cipher_suites/2, cipher_suites/3, filter_cipher_suites/2,
         str_to_suite/1, suite_to_str/1, suite_to_openssl_str/1, format_error/1,
         listen/2, transport_accept/1, transport_accept/2, handshake/1, handshake/2, handshake/3,
         handshake_continue/3, handshake_cancel/1]).
-export([conn_main/5]).

%% front and back are a queue of the decrypted records not yet delivered (back
%% is newest first), size their byte total. A raw read or an active message hands
%% over one record; OTP may join records that arrive together, the bytes and their order are the same. An exact length or a packet takes only the
%% records it needs and puts the unused tail back as the first record, so unread
%% record boundaries survive. need is the byte count an undecoded packet is known
%% to need; nl is false while an undecoded line or http packet has no line end yet, so
%% a fragmented line is scanned once its end arrives and not on every record; phase is the packet type decoded next (http and httph alternate).
%% notified: the owner or a recv has been told the connection ended.
%% wclosed: shutdown(Socket, write) ended the sending side; the connection still
%% reads until the peer closes.
%% How long a caller will wait past its deadline for the connection's own answer.
-define(GRACE, 1000).
%% The longest timeout OTP takes, and the largest timer Nera starts.
-define(MAX_TIMEOUT, 4294967295).

-record(st, {tcp, core, owner, owner_mon, sock, active = false, mode = list,
             packet = raw, phase = raw, packet_size = 0, front = [], back = [], size = 0,
             need = 0, nl = true, armed = false, recv, closed = false, notified = false,
             wclosed = false, error, sni}).

%% {IanaName, OtpSuite, OpenSslName, TlsVersions}
-define(SUITES, [
    {"TLS13_AES_256_GCM_SHA384", #{key_exchange => any, cipher => aes_256_gcm, mac => aead, prf => sha384},
     "TLS_AES_256_GCM_SHA384", ['tlsv1.3']},
    {"TLS13_AES_128_GCM_SHA256", #{key_exchange => any, cipher => aes_128_gcm, mac => aead, prf => sha256},
     "TLS_AES_128_GCM_SHA256", ['tlsv1.3']},
    {"TLS13_CHACHA20_POLY1305_SHA256", #{key_exchange => any, cipher => chacha20_poly1305, mac => aead, prf => sha256},
     "TLS_CHACHA20_POLY1305_SHA256", ['tlsv1.3']},
    {"TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384", #{key_exchange => ecdhe_ecdsa, cipher => aes_256_gcm, mac => aead, prf => sha384},
     "ECDHE-ECDSA-AES256-GCM-SHA384", ['tlsv1.2']},
    {"TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384", #{key_exchange => ecdhe_rsa, cipher => aes_256_gcm, mac => aead, prf => sha384},
     "ECDHE-RSA-AES256-GCM-SHA384", ['tlsv1.2']},
    {"TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256", #{key_exchange => ecdhe_ecdsa, cipher => chacha20_poly1305, mac => aead, prf => sha256},
     "ECDHE-ECDSA-CHACHA20-POLY1305", ['tlsv1.2']},
    {"TLS_ECDHE_RSA_WITH_CHACHA20_POLY1305_SHA256", #{key_exchange => ecdhe_rsa, cipher => chacha20_poly1305, mac => aead, prf => sha256},
     "ECDHE-RSA-CHACHA20-POLY1305", ['tlsv1.2']},
    {"TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256", #{key_exchange => ecdhe_ecdsa, cipher => aes_128_gcm, mac => aead, prf => sha256},
     "ECDHE-ECDSA-AES128-GCM-SHA256", ['tlsv1.2']},
    {"TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256", #{key_exchange => ecdhe_rsa, cipher => aes_128_gcm, mac => aead, prf => sha256},
     "ECDHE-RSA-AES128-GCM-SHA256", ['tlsv1.2']}]).

%% Options that belong to TLS and are not handed to the TCP socket. The ones
%% after the first group are accepted and have no effect, except those
%% unsupported/1 refuses because they restrict what the peer may present.
-define(SSL_OPTIONS, [verify, cacerts, cacertfile, server_name_indication, customize_hostname_check,
    versions, alpn_advertised_protocols, alpn_preferred_protocols, handshake, fail_if_no_peer_cert,
    certfile, keyfile, cert, key, password, ciphers,
    depth, verify_fun, partial_chain, session_tickets, reuse_session, reuse_sessions,
    secure_renegotiation, log_level, signature_algs, signature_algs_cert, eccs, supported_groups,
    middlebox_comp_mode, honor_cipher_order, client_renegotiation, crl_check,
    crl_cache, padding_check, fallback, hibernate_after, keep_secret, cb_info, protocol,
    max_handshake_size, receiver_spawn_opts, sender_spawn_opts, cert_policy_opts,
    use_ticket, early_data, key_update_at, anti_replay, certs_keys, user_lookup_fun,
    psk_identity, srp_identity, sni_hosts, sni_fun, dh, dhfile,
    verify_client_once, next_protocols_advertised, beast_mitigation]).

%% Certificate rules rustls cannot apply. They are refused, never skipped: a
%% connection must not succeed where the caller's rule would have rejected it.
%% The neutral values (crl_check false, no hostname-check customization) are fine.
unsupported({crl_check, false}) -> false;
unsupported({customize_hostname_check, []}) -> false;
unsupported({Key, _}) ->
    lists:member(Key, [verify_fun, depth, crl_check, crl_cache, partial_chain, cert_policy_opts,
                       signature_algs, signature_algs_cert, customize_hostname_check]).

%%% Public API

start() -> ok.
start(_Type) -> ok.
stop() -> ok.

versions() ->
    [{ssl_app, "11.7.9"},
     {supported, ['tlsv1.3', 'tlsv1.2']},
     {supported_dtls, []},
     {available, ['tlsv1.3', 'tlsv1.2']},
     {available_dtls, []},
     {implemented, ['tlsv1.3', 'tlsv1.2']},
     {implemented_dtls, []}].

listen(Port, Options) when is_integer(Port), is_list(Options) ->
    case prepare_server(Options, false) of
        {ok, Spec} ->
            #{plain := Plain} = Spec,
            case gen_tcp:listen(Port, Plain ++ [binary, {active, false}, {packet, raw}]) of
                {ok, Tcp} -> {ok, {ssl_listener, Tcp, fun() -> Options end}};
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end.

transport_accept(Listener) -> transport_accept(Listener, infinity).
transport_accept({ssl_listener, Tcp, GetOptions}, Timeout) ->
    case gen_tcp:accept(Tcp, Timeout) of
        {ok, Socket} -> {ok, {ssl_transport, Socket, GetOptions}};
        {error, _} = Error -> Error
    end.

handshake(Socket) -> handshake(Socket, infinity).
handshake(Socket, Options) when is_list(Options) -> handshake(Socket, Options, infinity);
handshake(Socket, Timeout) -> handshake(Socket, [], Timeout).
handshake({ssl_transport, Tcp, GetOriginal}, Options, Timeout) when is_list(Options) ->
    Deadline = deadline(Timeout),
    All = Options ++ GetOriginal(),
    NeedIdentity = proplists:get_value(handshake, All, full) =/= hello,
    case prepare_server(All, NeedIdentity) of
        {ok, Spec} ->
            case proplists:get_value(handshake, All, full) of
                hello -> receive_hello(Tcp, All, <<>>, Deadline);
                full -> start_tls(Tcp, Spec, Deadline)
            end;
        {error, _} = Error -> Error
    end.

receive_hello(Tcp, Options, Buffered, Deadline) when byte_size(Buffered) =< 262144 ->
    case ssl:nera_native(client_hello, [Buffered]) of
        {ok, Name, Alpn} ->
            Sni = case Name of undefined -> undefined; _ -> binary_to_list(Name) end,
            {ok, {ssl_paused, Tcp, fun() -> Options end, Buffered}, #{sni => Sni, alpn => Alpn}};
        more ->
            case gen_tcp:recv(Tcp, 5, left(Deadline)) of
                {ok, <<_:24, Size:16>> = Header}
                  when Size > 0, Size =< 18432, byte_size(Buffered) + 5 + Size =< 262144 ->
                    case gen_tcp:recv(Tcp, Size, left(Deadline)) of
                        {ok, Data} -> receive_hello(Tcp, Options, <<Buffered/binary, Header/binary, Data/binary>>, Deadline);
                        {error, _} = Error -> gen_tcp:close(Tcp), Error
                    end;
                {ok, _} -> gen_tcp:close(Tcp), {error, {tls_alert, {record_overflow, "Invalid TLS record"}}};
                {error, _} = Error -> gen_tcp:close(Tcp), Error
            end;
        error -> gen_tcp:close(Tcp), {error, {tls_alert, {decode_error, "Invalid ClientHello"}}}
    end;
receive_hello(Tcp, _, _, _) ->
    gen_tcp:close(Tcp),
    {error, {tls_alert, {record_overflow, "ClientHello is too large"}}}.

handshake_continue({ssl_paused, Tcp, GetOriginal, Buffered}, Options, Timeout) when is_list(Options) ->
    Deadline = deadline(Timeout),
    case prepare_server(Options ++ GetOriginal(), true) of
        {ok, Spec} -> start_tls(Tcp, Spec, Deadline, Buffered);
        {error, _} = Error -> Error
    end.

handshake_cancel({ssl_paused, Tcp, _, _}) ->
    _ = gen_tcp:send(Tcp, <<21, 3, 3, 0, 2, 2, 90>>),
    gen_tcp:close(Tcp).

prepare_server(Options, NeedIdentity) ->
    prepare_options(Options, fun(Ssl) -> check_server_options(Ssl, NeedIdentity) end, server).

check_server_options(Ssl, NeedIdentity) ->
    Verify = proplists:get_value(verify, Ssl, verify_none),
    Versions0 = proplists:get_value(versions, Ssl, ['tlsv1.3', 'tlsv1.2']),
    Alpn = proplists:get_value(alpn_preferred_protocols, Ssl, []),
    Require = proplists:get_value(fail_if_no_peer_cert, Ssl, Verify =:= verify_peer),
    case bad_options(Ssl) of
        [First | _] -> {error, {options, First}};
        [] when Verify =:= verify_none, Require =:= true ->
            {error, {options, incompatible, [{verify, verify_none}, {fail_if_no_peer_cert, true}]}};
        [] -> prepare_server_checked(Ssl, Verify, Versions0, Alpn, Require, NeedIdentity)
    end.

prepare_server_checked(Ssl, Verify, Versions0, Alpn, Require, NeedIdentity) ->
    case security_options(Ssl, Verify, Versions0) of
        {error, _} = Error -> Error;
        {ok, Versions, Roots, Chain, Kind, Key, Suites} ->
            Flags = (case Verify of verify_peer -> 1; verify_none -> 0 end) bor
                    (case Require of true -> 2; false -> 0 end),
            Args = case Kind of
                       0 -> no_identity;
                       _ -> [Flags, Roots, version_bits(Versions), Alpn, Chain, Kind, Key, Suites]
                   end,
            {ok, #{spec => Args, sni => undefined, need_identity => NeedIdentity}}
    end.

connect(Socket, Options) -> connect(Socket, Options, infinity).

connect(Socket, Options, Timeout) when is_list(Options) ->
    %% connect/3 is the upgrade of a connected socket; its first argument is
    %% never a host name (OTP's connect(Host, Port, Options) has a port there).
    case is_host(Socket) of
        true -> connect(Socket, Options, [], infinity);
        false -> upgrade(Socket, Options, Timeout)
    end;
connect(Host, Port, Options) when is_integer(Port) -> connect(Host, Port, Options, infinity);
connect(_, _, _) -> erlang:error(badarg).

connect(Host, Port, Options, Timeout) when is_list(Options), is_integer(Port) ->
    Deadline = deadline(Timeout),
    case prepare(Options, Host) of
        {ok, Spec} ->
            #{plain := Plain} = Spec,
            case gen_tcp:connect(Host, Port, Plain ++ [binary, {active, false}, {packet, raw}], Timeout) of
                {ok, TcpSock} -> start_tls(TcpSock, Spec, Deadline);
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end;
connect(_, _, _, _) -> erlang:error(badarg).

upgrade(TcpSock, Options, Timeout) ->
    Deadline = deadline(Timeout),
    case prepare(Options, undefined) of
        {ok, Spec} ->
            #{plain := Plain} = Spec,
            case inet:setopts(TcpSock, Plain ++ [binary, {active, false}, {packet, raw}]) of
                ok -> start_tls(TcpSock, Spec, Deadline);
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end.

%% Everything that can be refused is refused here, before a socket is opened or
%% a caller's socket is touched: the options, the order of the reading options
%% and the native configuration (a key that does not match its certificate, for
%% one).
prepare(Options, Host) ->
    prepare_options(Options, fun(Ssl) -> check_options(Ssl, Host) end, client).

prepare_options(Options, Check, Role) ->
    case split_options(Options) of
        {ok, Ssl, Tcp} ->
            case Check(Ssl) of
                {ok, #{spec := Args} = Spec} ->
                    {Init0, Plain} = initial_options(Tcp),
                    Init = Init0 ++ [O || {send_timeout, _} = O <- Plain],
                    case check_init(Init, fun(Bad) -> Bad end, true) of
                        ok when Args =:= no_identity ->
                            case maps:get(need_identity, Spec, true) of
                                true -> {error, {options, {certs_keys, cert_and_key_required}}};
                                false -> {ok, Spec#{init => Init, plain => Plain}}
                            end;
                        ok ->
                            case ssl:nera_native(Role, Args) of
                                {ok, Core} -> {ok, Spec#{init => Init, plain => Plain, core => Core}};
                                {error, Reason} -> {error, {options, Reason}}
                            end;
                        {error, _} = Error -> Error
                    end;
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end.

initial_options(Options) ->
    lists:partition(fun({active, _}) -> true; ({packet, _}) -> true; ({packet_size, _}) -> true;
                       ({mode, _}) -> true; (binary) -> true; (list) -> true; (_) -> false end,
                    Options).

%% The reading options are checked before a socket is touched, so a bad value
%% fails the call and not a connection that was already reported as up. Active
%% counts are applied in order from the current mode, as setopts_call will.
check_init(Options, Wrap, Active) ->
    check_init(Options, Wrap, Active, Options).

check_init([], _, _, _) -> ok;
check_init([{active, A} = O | Rest], Wrap, Active, All) ->
    case valid_active(A) andalso next_active(A, Active) of
        {ok, Next, _} -> check_init(Rest, Wrap, Next, All);
        _ -> {error, {options, Wrap(O)}}
    end;
check_init([O | Rest], Wrap, Active, All) ->
    case valid_init(O) of
        true -> check_init(Rest, Wrap, Active, All);
        false -> {error, {options, Wrap(O)}}
    end.

valid_init({packet, P}) -> valid_packet(P);
valid_init({packet_size, N}) -> is_integer(N) andalso N >= 0;
valid_init({mode, M}) -> M =:= binary orelse M =:= list;
valid_init({send_timeout, T}) -> T =:= infinity orelse (is_integer(T) andalso T >= 0 andalso T =< ?MAX_TIMEOUT);
valid_init(_) -> true.

valid_active(A) -> A =:= true orelse A =:= false orelse A =:= once orelse
                   (is_integer(A) andalso A >= -32768 andalso A =< 32767).

valid_packet(P) -> lists:member(P, [raw, 0, 1, 2, 4, line, http, httph, http_bin, httph_bin]).

is_host(Host) -> is_list(Host) orelse is_atom(Host) orelse is_tuple(Host).

send({sslsocket, _, Conn}, Data) ->
    case catch iolist_size(Data) of
        N when is_integer(N) -> call(Conn, {send, Data, erlang:monotonic_time(millisecond)}, infinity);
        _ -> erlang:error(badarg)
    end.

recv(Socket, Length) -> recv(Socket, Length, infinity).

recv({sslsocket, _, Conn}, Length, Timeout)
  when is_integer(Length), Length >= 0,
       (Timeout =:= infinity orelse (is_integer(Timeout) andalso Timeout >= 0 andalso Timeout =< ?MAX_TIMEOUT)) ->
    %% The caller waits a moment past the deadline so the connection's own
    %% answer, timeout or data, is the one it reports.
    call(Conn, {recv, Length, Timeout =:= 0}, deadline(Timeout), ?GRACE).

close(Socket) -> close(Socket, 5000).

%% Returns once the transport is released. A connection that does not answer in
%% time has its transport closed and is killed; the caller does not wait for it
%% to finish dying. Handing the TCP socket back
%% ({NewOwner, Timeout}) would need a TLS downgrade, which is not offered.
close({ssl_listener, Tcp, _}, _Timeout) -> gen_tcp:close(Tcp);
close({ssl_transport, Tcp, _}, _Timeout) -> gen_tcp:close(Tcp);
close({ssl_paused, Tcp, _, _}, _Timeout) -> gen_tcp:close(Tcp);
close({sslsocket, Tcp, Conn}, Timeout)
  when Timeout =:= infinity; is_integer(Timeout), Timeout >= 0, Timeout =< ?MAX_TIMEOUT ->
    case call(Conn, close, deadline(Timeout)) of
        {error, timeout} -> kill(Conn, Tcp), {error, timeout};
        _ -> ok
    end;
close({sslsocket, _, _}, {NewOwner, _}) when is_pid(NewOwner) ->
    {error, {not_supported, tls_downgrade}}.

%% The connection did not answer in time: release its transport first, then
%% ask it to end, so the caller never waits on a process that may be blocked.
kill(Conn, Tcp) ->
    _ = gen_tcp:close(Tcp),
    exit(Conn, kill),
    ok.

shutdown({sslsocket, _, Conn}, How) when How =:= read; How =:= write; How =:= read_write ->
    call(Conn, {shutdown, How}).


setopts({ssl_listener, Tcp, _}, Options) when is_list(Options) -> transport_setopts(Tcp, Options);
setopts({ssl_transport, _, _}, Options) when is_list(Options) -> {error, notsup_on_transport_accept_socket};
setopts({sslsocket, _, Conn}, Options) when is_list(Options) ->
    call(Conn, {setopts, Options}).

getopts({ssl_listener, Tcp, _}, Names) when is_list(Names) -> inet:getopts(Tcp, Names);
getopts({ssl_transport, _, _}, Names) when is_list(Names) -> {error, notsup_on_transport_accept_socket};
getopts({sslsocket, _, Conn}, Names) when is_list(Names) ->
    call(Conn, {getopts, Names}).

transport_setopts(Tcp, Options) ->
    case initial_options(Options) of
        {[], Plain} -> inet:setopts(Tcp, Plain);
        {[Reading | _], _} -> {error, {options, Reading}}
    end.

controlling_process({ssl_listener, Tcp, _}, NewOwner) when is_pid(NewOwner) ->
    gen_tcp:controlling_process(Tcp, NewOwner);
controlling_process({ssl_transport, Tcp, _}, NewOwner) when is_pid(NewOwner) ->
    gen_tcp:controlling_process(Tcp, NewOwner);
controlling_process({ssl_paused, Tcp, _, _}, NewOwner) when is_pid(NewOwner) ->
    gen_tcp:controlling_process(Tcp, NewOwner);
controlling_process({sslsocket, _, Conn}, NewOwner) when is_pid(NewOwner) ->
    call(Conn, {controlling_process, NewOwner}).

peername({ssl_paused, Tcp, _, _}) -> inet:peername(Tcp);
peername({ssl_transport, Tcp, _}) -> inet:peername(Tcp);
peername({sslsocket, Tcp, _}) -> inet:peername(Tcp).
sockname({ssl_paused, Tcp, _, _}) -> inet:sockname(Tcp);
sockname({ssl_listener, Tcp, _}) -> inet:sockname(Tcp);
sockname({ssl_transport, Tcp, _}) -> inet:sockname(Tcp);
sockname({sslsocket, Tcp, _}) -> inet:sockname(Tcp).

peercert({sslsocket, _, Conn}) ->
    case call(Conn, info) of
        {ok, #{certs := [Leaf | _]}} -> {ok, Leaf};
        {ok, _} -> {error, no_peercert};
        {error, _} = Error -> Error
    end.

negotiated_protocol({sslsocket, _, Conn}) ->
    case call(Conn, info) of
        {ok, #{alpn := undefined}} -> {error, protocol_not_negotiated};
        {ok, #{alpn := Protocol}} -> {ok, Protocol};
        {error, _} = Error -> Error
    end.

connection_information(Socket) ->
    case info(Socket) of
        {ok, Info} -> {ok, information(Info)};
        {error, _} = Error -> Error
    end.

connection_information({sslsocket, _, _} = Socket, Items) when is_list(Items) ->
    case connection_information(Socket) of
        {ok, All} -> {ok, [Pair || {Key, _} = Pair <- All, lists:member(Key, Items)]};
        {error, _} = Error -> Error
    end.

getstat({ssl_listener, Tcp, _}) -> inet:getstat(Tcp);
getstat({ssl_transport, Tcp, _}) -> inet:getstat(Tcp);
getstat({ssl_paused, Tcp, _, _}) -> inet:getstat(Tcp);
getstat({sslsocket, Tcp, _}) -> inet:getstat(Tcp).
getstat({ssl_listener, Tcp, _}, Options) -> inet:getstat(Tcp, Options);
getstat({ssl_transport, Tcp, _}, Options) -> inet:getstat(Tcp, Options);
getstat({ssl_paused, Tcp, _, _}, Options) -> inet:getstat(Tcp, Options);
getstat({sslsocket, Tcp, _}, Options) -> inet:getstat(Tcp, Options).

cipher_suites(Description, Version) -> cipher_suites(Description, Version, erlang).

cipher_suites(Description, Version, Format) ->
    case lists:member(Description, [default, all, exclusive, anonymous]) andalso
         lists:member(Format, [erlang, openssl]) andalso
         lists:member(Version, ['tlsv1.3', 'tlsv1.2']) of
        true -> ok;
        false -> erlang:error(badarg)
    end,
    Suites = case Description of
                 anonymous -> [];
                 exclusive -> for_version(Version);
                 _ when Version =:= 'tlsv1.3' -> ?SUITES;
                 _ -> for_version(Version)
             end,
    case Format of
        erlang -> [Map || {_, Map, _, _} <- Suites];
        openssl -> [Name || {_, _, Name, _} <- Suites]
    end.

for_version(Version) -> [S || {_, _, _, Vs} = S <- ?SUITES, lists:member(Version, Vs)].

filter_cipher_suites(Suites, Filters) when is_list(Suites), is_list(Filters) ->
    [S || S <- Suites, keep_suite(S, Filters)].

keep_suite(Suite, Filters) ->
    Map = suite_map(Suite),
    lists:all(fun({Key, Fun}) when is_function(Fun, 1) ->
                      Fun(maps:get(Key, Map));
                 (_) -> true
              end, Filters).

str_to_suite(String) when is_list(String) ->
    case [Map || {Iana, Map, Open, _} <- ?SUITES, Open =:= String orelse Iana =:= String
                                                 orelse suite_rfc_name(Iana) =:= String] of
        [Map | _] -> Map;
        [] -> {error, {not_recognized, String}}
    end;
str_to_suite(_) -> erlang:error(badarg).

suite_to_str(Suite) ->
    case find_suite(Suite) of
        {Iana, _, _, _} -> suite_rfc_name(Iana);
        false -> erlang:error(badarg)
    end.

suite_to_openssl_str(Suite) ->
    case find_suite(Suite) of
        {_, _, Open, _} -> Open;
        false -> erlang:error(badarg)
    end.

format_error({error, Reason}) -> format_error(Reason);
format_error(closed) -> "TLS connection is closed";
format_error({tls_alert, {_, Description}}) -> Description;
format_error({options, incompatible, Options}) ->
    lists:flatten(io_lib:format("Incompatible TLS options: ~p", [Options]));
format_error({options, Options}) ->
    lists:flatten(io_lib:format("Invalid TLS option: ~p", [Options]));
format_error(Reason) ->
    case is_atom(Reason) andalso Reason =/= timeout andalso inet:format_error(Reason) of
        Text when is_list(Text), Text =/= "unknown POSIX error" -> Text;
        _ -> lists:flatten(io_lib:format("Unexpected error: ~p", [Reason]))
    end.

%%% Options

split_options(Options) ->
    split_options(Options, [], []).

split_options([], Ssl, Tcp) -> {ok, lists:reverse(Ssl), lists:reverse(Tcp)};
split_options([{Key, _} = Option | Rest], Ssl, Tcp) when is_atom(Key) ->
    case lists:member(Key, ?SSL_OPTIONS) of
        true -> split_options(Rest, [Option | Ssl], Tcp);
        false -> split_options(Rest, Ssl, [Option | Tcp])
    end;
split_options([Option | Rest], Ssl, Tcp) when is_atom(Option) ->
    split_options(Rest, Ssl, [Option | Tcp]);
split_options([Option | _], _, _) -> {error, {options, Option}}.

%% Validates the TLS options and turns them into the flat arguments of the
%% native client. The order of the checks follows OTP's: a bad value first, then
%% a verify_peer without trust anchors.
check_options(Ssl, Host) ->
    Verify = proplists:get_value(verify, Ssl, verify_peer),
    Versions0 = proplists:get_value(versions, Ssl, ['tlsv1.3', 'tlsv1.2']),
    Alpn = proplists:get_value(alpn_advertised_protocols, Ssl, []),
    Sni = proplists:get_value(server_name_indication, Ssl, default),
    case bad_options(Ssl) of
        [First | _] -> {error, {options, First}};
        [] -> check_options(Ssl, Host, Verify, Versions0, Alpn, Sni)
    end.

bad_options(Ssl) ->
    [Option || {Key, Value} = Option <- Ssl,
               not valid_option(Key, Value) orelse unsupported(Option)].

%% TLS 1.0 and 1.1 are accepted in the list and not offered.
versions(Versions) ->
    Known = ['tlsv1.3', 'tlsv1.2', 'tlsv1.1', tlsv1],
    case [V || V <- Versions, not lists:member(V, Known)] of
        [Unknown | _] -> {error, {options, {Unknown, {versions, Versions}}}};
        [] ->
            case [V || V <- Versions, V =:= 'tlsv1.3' orelse V =:= 'tlsv1.2'] of
                [] -> {error, {options, {versions, Versions}}};
                Offered -> {ok, Offered}
            end
    end.

check_options(Ssl, Host, Verify, Versions0, Alpn, Sni) ->
    case security_options(Ssl, Verify, Versions0) of
        {error, _} = Error -> Error;
        {ok, Versions, Roots, Chain, KeyKind, Key, Suites} ->
            {ok, Name, SniFlags, SniText} = name_and_sni(Sni, Host),
            Flags = SniFlags bor case Verify of verify_peer -> 2; verify_none -> 0 end,
            Spec = [Name, Flags, Roots, version_bits(Versions), Alpn, Chain, KeyKind, Key, Suites],
            {ok, #{spec => Spec, sni => SniText}}
    end.

security_options(Ssl, Verify, Versions0) ->
    case versions(Versions0) of
        {error, _} = Error -> Error;
        {ok, Versions} ->
            case {anchors(Verify, Ssl), identity(Ssl), ciphers(Ssl)} of
                {{error, _} = Error, _, _} -> Error;
                {_, {error, _} = Error, _} -> Error;
                {_, _, {error, _} = Error} -> Error;
                {{ok, Roots}, {ok, Chain, Kind, Key}, {ok, Suites}} ->
                    {ok, Versions, Roots, Chain, Kind, Key, Suites}
            end
    end.

valid_option(verify, V) -> V =:= verify_peer orelse V =:= verify_none;
valid_option(versions, V) -> is_list(V);
valid_option(alpn_advertised_protocols, V) -> is_list(V) andalso lists:all(fun is_binary/1, V);
valid_option(alpn_preferred_protocols, V) -> is_list(V) andalso lists:all(fun is_binary/1, V);
valid_option(fail_if_no_peer_cert, V) -> is_boolean(V);
valid_option(handshake, V) -> V =:= full orelse V =:= hello;
valid_option(cacertfile, V) -> is_list(V) orelse is_binary(V);
valid_option(certfile, V) -> is_list(V) orelse is_binary(V);
valid_option(keyfile, V) -> is_list(V) orelse is_binary(V);
valid_option(cacerts, V) -> is_list(V);
valid_option(server_name_indication, V) -> V =:= disable orelse V =:= default orelse is_list(V);
valid_option(_, _) -> true.

version_bits(Versions) ->
    (case lists:member('tlsv1.2', Versions) of true -> 1; false -> 0 end) bor
    (case lists:member('tlsv1.3', Versions) of true -> 2; false -> 0 end).

anchors(verify_none, _) -> {ok, []};
anchors(verify_peer, Ssl) ->
    case {proplists:get_value(cacerts, Ssl), proplists:get_value(cacertfile, Ssl)} of
        {undefined, undefined} ->
            {error, {options, incompatible, [{verify, verify_peer}, {cacerts, undefined}]}};
        {undefined, File} -> pem_certs(File);
        %% OTP gives cacerts precedence: roots the caller did not list never join them.
        {Certs, _} -> der_list(Certs)
    end.

der_list(Certs) ->
    try {ok, [der_of(C) || C <- Certs]}
    catch throw:bad -> {error, {options, {cacerts, Certs}}}
    end.

der_of(Der) when is_binary(Der) -> Der;
der_of(#{cert := Der}) when is_binary(Der) -> Der;
der_of({cert, Der, _}) when is_binary(Der) -> Der;
der_of({'Certificate', Der, not_encrypted}) when is_binary(Der) -> Der;
der_of(_) -> throw(bad).

pem_certs(File) ->
    case file:read_file(File) of
        {ok, Pem} -> {ok, [Der || {'Certificate', Der, not_encrypted} <- public_key:pem_decode(Pem)]};
        {error, Reason} -> {error, {options, {cacertfile, File, {error, Reason}}}}
    end.

%% The certificate chain and key: certfile and keyfile, or cert and key.
identity(Ssl) ->
    case {proplists:get_value(certfile, Ssl), proplists:get_value(cert, Ssl)} of
        {undefined, undefined} -> {ok, [], 0, <<>>};
        {File, undefined} ->
            case file:read_file(File) of
                {ok, Pem} ->
                    Chain = [Der || {'Certificate', Der, not_encrypted} <- public_key:pem_decode(Pem)],
                    identity_key(Chain, Ssl, File);
                {error, Reason} -> {error, {options, {certfile, File, {error, Reason}}}}
            end;
        {_, Cert} ->
            try identity_key([der_of(C) || C <- cert_list(Cert)], Ssl, undefined)
            catch throw:bad -> {error, {options, {cert, Cert}}}
            end
    end.

cert_list(Cert) when is_list(Cert) -> Cert;
cert_list(Cert) -> [Cert].

identity_key(Chain, Ssl, CertFile) ->
    case {proplists:get_value(key, Ssl), proplists:get_value(keyfile, Ssl, CertFile)} of
        {undefined, undefined} -> {error, {options, {keyfile, undefined}}};
        {undefined, File} ->
            case proplists:get_value(password, Ssl) of
                undefined ->
                    case file:read_file(File) of
                        {ok, Pem} -> pem_key(Chain, public_key:pem_decode(Pem), File);
                        {error, Reason} -> {error, {options, {keyfile, File, {error, Reason}}}}
                    end;
                _ -> {error, {options, {password, '$hidden'}}}
            end;
        {{Type, Der}, _} -> key_kind(Chain, Type, Der);
        {Other, _} -> {error, {options, {key, Other}}}
    end.

pem_key(Chain, Entries, File) ->
    case [{T, D} || {T, D, not_encrypted} <- Entries,
                    T =:= 'RSAPrivateKey' orelse T =:= 'ECPrivateKey' orelse T =:= 'PrivateKeyInfo'] of
        [{Type, Der} | _] -> key_kind(Chain, Type, Der);
        [] -> {error, {options, {keyfile, File, no_key}}}
    end.

key_kind(Chain, 'RSAPrivateKey', Der) -> {ok, Chain, 1, Der};
key_kind(Chain, 'ECPrivateKey', Der) -> {ok, Chain, 2, Der};
key_kind(Chain, 'PrivateKeyInfo', Der) -> {ok, Chain, 3, Der};
key_kind(_, Type, _) -> {error, {options, {key, Type}}}.

ciphers(Ssl) ->
    case proplists:get_value(ciphers, Ssl) of
        undefined -> {ok, []};
        Wanted when is_list(Wanted) ->
            Names = [Iana || Suite <- Wanted, {Iana, _, _, _} <- [find_suite(Suite)]],
            case Names of
                [] -> {error, {options, {ciphers, Wanted}}};
                _ -> {ok, [list_to_binary(N) || N <- Names]}
            end;
        Other -> {error, {options, {ciphers, Other}}}
    end.

%% The name the certificate must cover, the SNI value, and whether the name is
%% checked. A host that is an IP address is checked and sent as no SNI, as
%% RFC 6066 says. With SNI disabled, or with a connected socket and no name,
%% the name is not checked, as in OTP.
name_and_sni(Sni, Host) ->
    case {Sni, host_name(Host)} of
        {disable, undefined} -> {ok, <<"nera.invalid">>, 0, undefined};
        {disable, Name} -> {ok, list_to_binary(Name), 0, undefined};
        {default, undefined} -> {ok, <<"nera.invalid">>, 0, undefined};
        {default, Name} -> name_flags(Name);
        {Name, _} -> name_flags(Name)
    end.

name_flags(Name) ->
    case inet:parse_address(Name) of
        {ok, _} -> {ok, list_to_binary(Name), 4, undefined};
        {error, _} -> {ok, list_to_binary(Name), 5, Name}
    end.

host_name(Host) when is_list(Host) -> Host;
host_name(Host) when is_atom(Host), Host =/= undefined -> atom_to_list(Host);
host_name(Host) when is_tuple(Host) -> inet:ntoa(Host);
host_name(_) -> undefined.

deadline(infinity) -> infinity;
deadline(Timeout) when is_integer(Timeout), Timeout >= 0, Timeout =< ?MAX_TIMEOUT ->
    erlang:monotonic_time(millisecond) + Timeout;
deadline(_) -> erlang:error(badarg).

left(infinity) -> infinity;
left(Deadline) -> max(0, Deadline - erlang:monotonic_time(millisecond)).

%%% Suites

find_suite(Name) when is_list(Name) ->
    case [S || {Iana, _, Open, _} = S <- ?SUITES, Name =:= Open orelse Name =:= Iana orelse Name =:= suite_rfc_name(Iana)] of
        [S | _] -> S;
        [] -> false
    end;
find_suite(Map) when is_map(Map) ->
    case [S || {_, M, _, _} = S <- ?SUITES, M =:= Map] of
        [S | _] -> S;
        [] -> false
    end;
find_suite({Kex, Cipher, Mac}) ->
    find_by(fun(M) -> maps:get(key_exchange, M) =:= Kex andalso maps:get(cipher, M) =:= Cipher andalso
                          maps:get(mac, M) =:= Mac end);
find_suite({Kex, Cipher, Mac, Prf}) ->
    find_by(fun(M) -> maps:get(key_exchange, M) =:= Kex andalso maps:get(cipher, M) =:= Cipher andalso
                          maps:get(mac, M) =:= Mac andalso maps:get(prf, M) =:= Prf end);
find_suite(_) -> false.

find_by(Fun) ->
    case [S || {_, M, _, _} = S <- ?SUITES, Fun(M)] of
        [S | _] -> S;
        [] -> false
    end.

suite_map(Suite) ->
    case find_suite(Suite) of
        {_, Map, _, _} -> Map;
        false -> erlang:error(badarg)
    end.

%% rustls spells TLS 1.3 suites TLS13_*; the RFC names are TLS_*.
suite_rfc_name("TLS13_" ++ Rest) -> "TLS_" ++ Rest;
suite_rfc_name(Name) -> Name.

%%% The connection process

start_tls(TcpSock, Spec, Deadline) -> start_tls(TcpSock, Spec, Deadline, <<>>).

start_tls(TcpSock, Spec, Deadline, Buffered) ->
    Ref = erlang:make_ref(),
    Caller = self(),
    #{core := Core, sni := Sni, init := Init} = Spec,
    Pid = spawn(fun() -> conn_main(Caller, Ref, TcpSock, Core, {Sni, Init, Deadline, Buffered}) end),
    case gen_tcp:controlling_process(TcpSock, Pid) of
        ok ->
            Pid ! {Ref, go},
            Mon = erlang:monitor(process, Pid),
            receive
                {Ref, Result} ->
                    erlang:demonitor(Mon, [flush]),
                    Result;
                {'DOWN', Mon, process, Pid, _} -> {error, closed}
            end;
        {error, _} = Error ->
            exit(Pid, kill),
            Error
    end.

conn_main(Caller, Ref, Tcp, Core, {Sni, Init, Deadline, Buffered}) ->
    CallerMon = erlang:monitor(process, Caller),
    receive
        {Ref, go} -> ok;
        {'DOWN', CallerMon, process, Caller, _} -> exit(normal)
    end,
    Sock = {sslsocket, Tcp, self()},
    St = #st{tcp = Tcp, core = Core, owner = Caller, owner_mon = CallerMon, sock = Sock,
             sni = Sni},
    Hello = ssl:nera_native(flush, [Core]),
    Handshake = case Buffered of
                    <<>> -> drive_handshake(St, Hello, Deadline);
                    _ -> handshake_data(St, Buffered, Deadline)
                end,
    case Handshake of
        {ok, St1} ->
            %% ssl sockets are active by default, as OTP's are.
            case setopts_call(Init, St1#st{active = true}, []) of
                {reply, ok, St2} ->
                    Caller ! {Ref, {ok, Sock}},
                    next(St2);
                {reply, {error, _} = Error, _} ->
                    _ = gen_tcp:close(Tcp),
                    Caller ! {Ref, Error}
            end;
        {error, Reason} ->
            _ = gen_tcp:close(Tcp),
            Caller ! {Ref, {error, Reason}}
    end.

drive_handshake(#st{tcp = Tcp, core = Core} = St, Out, Deadline) ->
    case send_out(Tcp, Out) of
        {error, _} = Error -> Error;
        ok ->
            case ssl:nera_native(info, [Core]) of
                undefined -> handshake_read(St, Deadline);
                _ -> {ok, St}
            end
    end.

handshake_read(#st{tcp = Tcp} = St, Deadline) ->
    case gen_tcp:recv(Tcp, 0, left(Deadline)) of
        {ok, Data} -> handshake_data(St, Data, Deadline);
        {error, timeout} -> {error, timeout};
        {error, _} -> {error, closed}
    end.

handshake_data(#st{tcp = Tcp, core = Core} = St, Data, Deadline) ->
    case ssl:nera_native(feed, [Core, Data]) of
        {ok, Plain, Out, Flags} ->
            St1 = append(St, Plain),
            case send_out(Tcp, Out) of
                {error, _} = Error -> Error;
                ok when Flags band 1 =:= 1 ->
                    {ok, case Flags band 2 of 2 -> terminal(St1); 0 -> St1 end};
                ok -> handshake_read(St1, Deadline)
            end;
        {error, Out, Alert, Text, FromPeer, _} ->
            _ = send_out(Tcp, Out),
            {error, alert_error(Alert, Text, FromPeer)}
    end.

send_out(_Tcp, <<>>) -> ok;
send_out(Tcp, Out) -> gen_tcp:send(Tcp, Out).

alert_error(Alert, Text, FromPeer) ->
    Who = case FromPeer of
              true -> "TLS client: In state connection received SERVER ALERT: Fatal - ";
              false -> "TLS client: In state certify generated CLIENT ALERT: Fatal - "
          end,
    Detail = case Text of
                 <<>> -> "";
                 _ -> "\n " ++ binary_to_list(Text)
             end,
    {tls_alert, {Alert, Who ++ alert_title(Alert) ++ Detail ++ "\n"}}.

alert_title(unknown_ca) -> "Unknown CA";
alert_title(Alert) ->
    Words = string:lexemes(atom_to_list(Alert), "_"),
    lists:flatten(lists:join(" ", [capitalize(W) || W <- Words])).

capitalize([C | Rest]) when C >= $a, C =< $z -> [C - 32 | Rest];
capitalize(Word) -> Word.

loop(#st{tcp = Tcp, owner_mon = Mon, owner = Owner} = St) ->
    receive
        {tcp, Tcp, Data} -> next(on_data(St#st{armed = false}, Data));
        {tcp_closed, Tcp} -> next(terminal(St#st{armed = false}));
        {tcp_error, Tcp, _Reason} -> next(terminal(St#st{armed = false}));
        {ssl_call, From, Deadline, Request} ->
            case expired(Deadline, Request) of
                true -> reply(From, {error, timeout}), loop(St);
                false ->
                    case handle_call(Request, From, St, Deadline) of
                        {reply, Reply, St1} -> reply(From, Reply), next(St1);
                        {noreply, St1} -> next(St1);
                        {stop, Reply, St1} -> shutdown_conn(St1), reply(From, Reply)
                    end
            end;
        {timeout, TRef, {recv_timeout, RecvRef}} ->
            case St#st.recv of
                {From, RecvRef, _, TRef, _} ->
                    reply(From, {error, timeout}),
                    next(St#st{recv = undefined});
                _ -> loop(St)
            end;
        {'DOWN', Mon, process, Owner, _} -> shutdown_conn(St);
        _Other -> loop(St)
    end.

%% A receive is judged by its own timer, so a zero timeout still takes the data
%% that is already there.
%% A caller gives up on a receive ?GRACE past its deadline, so a receive that
%% reaches the front later is refused rather than consuming bytes nobody takes.
expired(infinity, _) -> false;
expired(Deadline, {recv, _, _}) -> left(Deadline + ?GRACE) =:= 0;
expired(Deadline, _) -> left(Deadline) =:= 0.

%% Delivers what can be delivered and asks for more. Once the end has been
%% reported and nothing is left to hand over, the process has no more work: its
%% transport is already closed, so a later call finds it gone and gets closed.
next(St) ->
    St1 = deliver(St),
    St2 = want_data(St1),
    case {St1#st.closed, St2#st.closed} of
        %% Arming the read failed: the end still has to reach whoever waits.
        {false, true} -> next(St2);
        _ ->
            case St2 of
                #st{closed = true, size = 0, recv = undefined, notified = true} -> ok;
                _ -> loop(St2)
            end
    end.

reply({_, Ref}, Reply) -> Ref ! {Ref, Reply}, ok.

shutdown_conn(#st{tcp = Tcp, closed = Closed} = St) ->
    case Closed of
        false -> _ = close_notify(St);
        true -> ok
    end,
    _ = gen_tcp:close(Tcp),
    ok.

%% One close_notify per connection: a write shutdown has already sent it.
close_notify(#st{wclosed = true}) -> ok;
close_notify(#st{tcp = Tcp, core = Core}) -> send_out(Tcp, ssl:nera_native(close_notify, [Core])).

%% The socket is read one message at a time, and only while someone waits for
%% data: an active owner or a pending recv. A passive socket with no recv leaves
%% its bytes in the kernel.
want_data(#st{closed = true} = St) -> St;
want_data(#st{armed = true} = St) -> St;
want_data(#st{active = Active, recv = Recv, tcp = Tcp} = St) ->
    case Active =/= false orelse Recv =/= undefined of
        true ->
            case inet:setopts(Tcp, [{active, once}]) of
                ok -> St#st{armed = true};
                {error, _} -> terminal(St)
            end;
        false -> St
    end.

%% The connection is over: release the transport now and keep only the bytes
%% still to be delivered.
terminal(#st{closed = true} = St) -> St;
terminal(#st{tcp = Tcp} = St) ->
    _ = gen_tcp:close(Tcp),
    St#st{closed = true, armed = false}.

on_data(#st{closed = true} = St, _) -> St;
on_data(#st{core = Core} = St, Data) ->
    case ssl:nera_native(feed, [Core, Data]) of
        {ok, Plain, Out, Flags} ->
            St1 = append(St, Plain),
            case reply_out(St1, Out) of
                ok when Flags band 2 =:= 0 -> St1;
                _ -> terminal(St1)
            end;
        {error, Out, Alert, Text, FromPeer, Plain} ->
            _ = reply_out(St, Out),
            fail(append(St, Plain), alert_error(Alert, Text, FromPeer))
    end.

%% What the core answers to the peer's records, such as a TLS 1.3 key update.
%% Once the write side is shut down the transport cannot carry it, and after
%% close_notify the peer expects nothing more, so it is dropped.
reply_out(#st{wclosed = true}, _) -> ok;
reply_out(#st{tcp = Tcp}, Out) -> send_out(Tcp, Out).

%% A TLS failure ends the connection. What arrived before it is handed over
%% first (next/1 delivers after every input); the stored error then reaches an active owner as ssl_error, or a
%% waiting or later recv, through the same terminal path as a close.
fail(St, Reason) -> terminal(St#st{error = Reason}).

%%% Received bytes

append(St, Records) ->
    lists:foldl(fun(<<>>, Acc) -> Acc;
                   (Plain, #st{back = Back, size = Size} = Acc) ->
                       Line = Acc#st.nl orelse binary:match(Plain, <<"\n">>) =/= nomatch,
                       Acc#st{back = [Plain | Back], size = Size + byte_size(Plain), nl = Line}
                end, St, Records).

%% The oldest record, or empty.
pop(#st{front = [Rec | Rest], size = Size} = St) -> {Rec, St#st{front = Rest, size = Size - byte_size(Rec)}};
pop(#st{back = []}) -> empty;
pop(#st{back = Back} = St) -> pop(St#st{front = lists:reverse(Back), back = []}).

%% Puts a record back as the oldest.
unpop(St, <<>>) -> St;
unpop(#st{front = Front, size = Size} = St, Rec) -> St#st{front = [Rec | Front], size = Size + byte_size(Rec)}.

%% Puts back records taken newest first.
restore(St, Taken) -> lists:foldl(fun(Rec, Acc) -> unpop(Acc, Rec) end, St, Taken).

%% The connection ended and the end was reported: bytes that no recv or packet
%% can complete are dropped so the process can finish.
%% After an error was reported on a connection that is already closed, nothing
%% more can be read from what is left, so it goes and the process can finish.
%% A failed send has told its caller. With nothing left to read and no owner
%% waiting for messages, nobody else needs the news, so the process can end.
send_failed(#st{active = false, size = 0} = St) -> ended(terminal(St));
send_failed(St) -> terminal(St).

ended(#st{closed = true} = St) -> (discard(St))#st{notified = true};
ended(St) -> St.

discard(St) -> St#st{front = [], back = [], size = 0, need = 0}.

%%% Delivery

deliver_recv(#st{recv = {From, _, Length, TRef, _}} = St) ->
    case take(St, Length) of
        {ok, Data, St1} ->
            cancel(TRef),
            reply(From, {ok, convert(St1, Data)}),
            deliver(St1#st{recv = undefined});
        {more, St1} when St1#st.closed ->
            cancel(TRef),
            reply(From, closed_reply(St1)),
            (discard(St1))#st{recv = undefined, notified = true};
        {more, St1} -> St1;
        {error, Reason, St1} ->
            cancel(TRef),
            reply(From, {error, Reason}),
            ended(St1#st{recv = undefined})
    end.

%% Satisfies a pending recv first, then an active owner, from the decrypted
%% bytes. After the bytes are gone a closed connection is reported.
deliver(#st{recv = {From, _, _, TRef, Deadline}} = St) when Deadline =/= infinity ->
    %% A receive whose time ran out while the connection was busy answers
    %% timeout and leaves the data for the next read.
    case left(Deadline) of
        0 -> cancel(TRef), reply(From, {error, timeout}), deliver(St#st{recv = undefined});
        _ -> deliver_recv(St)
    end;
deliver(#st{recv = {_, _, _, _, _}} = St) -> deliver_recv(St);
deliver(#st{active = false} = St) -> St;
deliver(#st{owner = Owner, sock = Sock} = St) ->
    case take(St, 0) of
        {ok, Data, St1} ->
            Owner ! {ssl, Sock, convert(St1, Data)},
            deliver(count(St1));
        {more, St1} when St1#st.closed ->
            Owner ! case St1#st.error of
                        undefined -> {ssl_closed, Sock};
                        Reason -> {ssl_error, Sock, Reason}
                    end,
            (discard(St1))#st{active = false, notified = true};
        {more, St1} -> St1;
        {error, Reason, St1} ->
            Owner ! {ssl_error, Sock, Reason},
            ended(St1#st{active = false})
    end.

closed_reply(#st{error = undefined}) -> {error, closed};
closed_reply(#st{error = Reason}) -> {error, Reason}.

%% One message delivered: once ends the active mode; a counter that reaches zero
%% sends ssl_passive and does the same.
count(#st{active = once} = St) -> St#st{active = false};
count(#st{active = {n, 1}, owner = Owner, sock = Sock} = St) ->
    Owner ! {ssl_passive, Sock},
    St#st{active = false};
count(#st{active = {n, N}} = St) -> St#st{active = {n, N - 1}};
count(St) -> St.

%% The next unit of data: Length bytes of a raw stream (0 for one record), or
%% one packet of the socket's packet type.
take(#st{size = 0} = St, _) -> {more, St};
take(#st{packet = raw} = St, 0) ->
    {Rec, St1} = pop(St),
    {ok, Rec, St1};
take(#st{packet = raw, size = Size} = St, Length) when Size < Length -> {more, St};
take(#st{packet = raw} = St, Length) ->
    {Recs, St1} = gather(St, [], 0, Length),
    <<Data:Length/binary, Rest/binary>> = iolist_to_binary(lists:reverse(Recs)),
    {ok, Data, unpop(St1, Rest)};
take(#st{size = Size, need = Need} = St, _) when Size < Need -> {more, St};
%% A line is cut at packet_size, so one that has reached it is decoded; http
%% refuses what goes past it, so it is decoded only then.
take(#st{nl = false, packet = line, size = Size, packet_size = Max} = St, _)
  when Max =:= 0; Size < Max -> {more, St};
take(#st{nl = false, packet = Packet, size = Size, packet_size = Max} = St, _)
  when (Packet =:= http orelse Packet =:= http_bin orelse Packet =:= httph orelse Packet =:= httph_bin),
       (Max =:= 0 orelse Size =< Max) -> {more, St};
take(#st{phase = Phase, packet_size = Max} = St, _) ->
    {First, St1} = pop(St),
    packet(St1, [First], First, Phase, Max).

%% Takes records, newest first, until Length bytes are in hand; the caller
%% joins them once.
gather(St, Recs, Total, Length) when Total >= Length -> {Recs, St};
gather(St, Recs, Total, Length) ->
    {Rec, St1} = pop(St),
    gather(St1, [Rec | Recs], Total + byte_size(Rec), Length).

%% Decodes from as few records as will do; what the packet leaves of the last
%% one goes back as its own record. When more is needed the next records are
%% gathered as a list and joined once: up to the byte count a header names, or
%% to the next line end. If the packet is not complete or not valid every record
%% goes back untouched.
packet(St, Taken, Bin, Phase, Max) ->
    case nera_packet:decode(Phase, Bin, [{packet_size, Max}]) of
        {ok, Data, Rest} ->
            {ok, Data, next_phase((unpop(St, Rest))#st{need = 0}, Data)};
        {more, Need} ->
            %% A partial 2 or 4 byte header has no length yet: the header itself
            %% is what is missing. A line is complete at its line end, or when
            %% it outgrows packet_size.
            Goal = case {is_integer(Need), St#st.packet} of
                       {true, _} -> {bytes, Need};
                       {false, N} when N =:= 1; N =:= 2; N =:= 4 -> {bytes, N};
                       {false, _} -> {line, binary:last(Bin) =:= $\n, cap(St#st.packet, Max)}
                   end,
            case collect(St, Goal, byte_size(Bin), []) of
                {ok, St1, More} ->
                    packet(St1, More ++ Taken, iolist_to_binary([Bin | lists:reverse(More)]), Phase, Max);
                {none, St1, More} ->
                    All = More ++ Taken,
                    Wait = case is_integer(Need) of true -> Need; false -> byte_size(Bin) + 1 end,
                    Line = binary:last(hd(All)) =:= $\n,
                    {more, (restore(St1, All))#st{need = Wait, nl = Line}}
            end;
        {error, _} -> {error, {invalid_packet, Bin}, restore(St, Taken)}
    end.

collect(St, Goal, Total, Acc) ->
    case pop(St) of
        empty -> {none, St, Acc};
        {Rec, St1} ->
            Acc1 = [Rec | Acc],
            Total1 = Total + byte_size(Rec),
            case collected(Goal, Rec, Total1) of
                true -> {ok, St1, Acc1};
                false -> collect(St1, Goal, Total1, Acc1)
            end
    end.

collected({bytes, N}, _, Total) -> Total >= N;
collected({line, true, _}, _, _) -> true;
collected({line, false, Cap}, Rec, Total) ->
    binary:match(Rec, <<"\n">>) =/= nomatch orelse (Cap > 0 andalso Total >= Cap).

%% The size at which an unterminated line is decoded anyway; 0 for no limit.
cap(_, 0) -> 0;
cap(line, Max) -> Max;
cap(_, Max) -> Max + 1.

%% http packets are a request or status line and then headers up to the empty
%% line, which starts the next message.
next_phase(#st{packet = Packet, phase = Packet} = St, Data)
  when (Packet =:= http orelse Packet =:= http_bin), is_tuple(Data),
       (element(1, Data) =:= http_request orelse element(1, Data) =:= http_response) ->
    St#st{phase = case Packet of http -> httph; http_bin -> httph_bin end};
next_phase(#st{packet = Packet} = St, http_eoh) -> St#st{phase = Packet};
next_phase(St, _) -> St.

convert(#st{mode = list}, Data) when is_binary(Data) -> binary_to_list(Data);
convert(_, Data) -> Data.

cancel(TRef) when is_reference(TRef) -> _ = erlang:cancel_timer(TRef), ok;
cancel(_) -> ok.

%%% Calls

%% A call carries its deadline. The connection process refuses a request whose
%% deadline passed before it got to it, so a caller that was told timeout never
%% has the request take effect later. A request already running is not
%% interrupted: a send/2 that has started writing is bounded by the TCP socket's
%% send_timeout, and send/2 itself waits without a deadline.
call(Conn, Request) -> call(Conn, Request, deadline(5000)).

call(Conn, Request, Deadline) -> call(Conn, Request, Deadline, 0).

call(Conn, Request, Deadline, Grace) when is_pid(Conn) ->
    %% The reply goes to an alias that demonitor revokes, so an answer that
    %% arrives after the caller gave up is dropped, not left in its mailbox.
    Ref = erlang:monitor(process, Conn, [{alias, demonitor}]),
    Conn ! {ssl_call, {self(), Ref}, Deadline, Request},
    Wait = case Deadline of infinity -> infinity; _ -> left(Deadline) + Grace end,
    receive
        {Ref, Reply} -> erlang:demonitor(Ref, [flush]), Reply;
        {'DOWN', Ref, process, Conn, _} -> {error, closed}
    after Wait ->
        erlang:demonitor(Ref, [flush]),
        receive {Ref, Reply} -> Reply after 0 -> {error, timeout} end
    end.

handle_call(Request, From, St, Deadline) ->
    case Request of
        {recv, Length, Poll} when St#st.active =:= false, St#st.recv =:= undefined ->
            %% Only an explicit zero-timeout poll takes data with no time
            %% left; any other receive is judged by its deadline before it
            %% consumes anything.
            RecvRef = erlang:make_ref(),
            Judged = case Poll of true -> infinity; false -> Deadline end,
            St1 = deliver(St#st{recv = {From, RecvRef, Length, undefined, Judged}}),
            case St1#st.recv of
                {From, RecvRef, _, _, _} ->
                    TRef = case Deadline of
                               infinity -> undefined;
                               _ -> erlang:start_timer(left(Deadline), self(), {recv_timeout, RecvRef})
                           end,
                    {noreply, St1#st{recv = {From, RecvRef, Length, TRef, Deadline}}};
                _ -> {noreply, St1}
            end;
        _ -> handle_call(Request, From, St)
    end.

handle_call({send, _, _}, _, #st{closed = true} = St) -> {reply, {error, closed}, St};
%% As in OTP, a send after shutdown(Socket, write) fails and ends the connection.
handle_call({send, _, _}, _, #st{wclosed = true} = St) -> {reply, {error, closed}, send_failed(St)};
handle_call({send, Data, Asked}, _, #st{core = Core, tcp = Tcp} = St) ->
    %% A send that waited in the queue longer than the socket's send_timeout is
    %% refused untouched. Once it starts writing, the TCP socket's own
    %% send_timeout bounds the write; a write cut short may have put part of a
    %% TLS record on the wire, so the connection ends with the timeout.
    Limit = case inet:getopts(Tcp, [send_timeout]) of
                {ok, [{send_timeout, L}]} -> L;
                {error, _} -> gone
            end,
    Late = is_integer(Limit) andalso erlang:monotonic_time(millisecond) - Asked > Limit,
    case Limit =:= gone orelse Late orelse frame(St, Data) of
        %% The transport is gone, which an empty write would not notice.
        true when Limit =:= gone -> {reply, {error, closed}, send_failed(St)};
        true -> {reply, {error, timeout}, St};
        {error, _} = Error -> {reply, Error, St};
        {ok, Payload} ->
            case ssl:nera_native(write, [Core, Payload]) of
                {ok, Out} ->
                    case send_out(Tcp, Out) of
                        ok -> {reply, ok, St};
                        {error, timeout} -> {reply, {error, timeout}, send_failed(St)};
                        {error, _} -> {reply, {error, closed}, send_failed(St)}
                    end;
                {error, Out, Alert, Text, FromPeer, _} ->
                    _ = send_out(Tcp, Out),
                    {reply, {error, alert_error(Alert, Text, FromPeer)}, terminal(St)}
            end
    end;
handle_call({recv, _, _}, _, #st{active = Active} = St) when Active =/= false ->
    {reply, {error, einval}, St};
handle_call({recv, _, _}, _, #st{recv = Recv} = St) when Recv =/= undefined ->
    {reply, {error, ealready}, St};
handle_call({shutdown, _}, _, #st{closed = true} = St) -> {reply, {error, closed}, St};
%% Shutting down reading ends the connection, as OTP's does: the transport is
%% released and later reads and sends report closed.
handle_call({shutdown, read}, _, St) -> {stop, ok, St};
%% Shutting down writing is a half-close, as in OTP: the TCP write side ends and
%% the connection keeps reading, so data the peer still sends is delivered and
%% the peer's close is reported as ssl_closed or {error, closed}. Unlike OTP,
%% close_notify goes first, which RFC 8446 asks for before the write side
%% closes; a TLS 1.2 peer answers it with its own close_notify and closes.
handle_call({shutdown, write}, _, #st{tcp = Tcp} = St) ->
    _ = close_notify(St),
    case gen_tcp:shutdown(Tcp, write) of
        ok -> {reply, ok, St#st{wclosed = true}};
        {error, _} = Error -> {stop, Error, St#st{wclosed = true}}
    end;
handle_call({shutdown, read_write}, _, St) ->
    _ = close_notify(St),
    St1 = terminal((discard(St))#st{notified = true}),
    {reply, ok, St1};
handle_call({setopts, Options}, _, St) ->
    case check_init(Options, fun(Bad) -> {socket_options, Bad} end, St#st.active) of
        ok -> setopts_call(Options, St, []);
        {error, _} = Error -> {reply, Error, St}
    end;
handle_call({getopts, Names}, _, St) -> getopts_call(Names, St, []);
handle_call({controlling_process, NewOwner}, _, #st{owner_mon = Mon} = St) ->
    %% OTP lets any process hand the socket over, and so does this.
    erlang:demonitor(Mon, [flush]),
    NewMon = erlang:monitor(process, NewOwner),
    {reply, ok, St#st{owner = NewOwner, owner_mon = NewMon}};
handle_call(info, _, #st{core = Core, sni = Sni} = St) ->
    case ssl:nera_native(info, [Core]) of
        {Version, Suite, Alpn, Certs} ->
            {reply, {ok, #{version => Version, suite => Suite, alpn => Alpn, certs => Certs, sni => Sni}}, St};
        undefined -> {reply, {error, closed}, St}
    end;
handle_call(close, _, St) -> {stop, ok, St}.

%% A packet type with a length header sends its payload behind that header.
frame(#st{packet = N}, Data) when N =:= 1; N =:= 2; N =:= 4 ->
    Bin = iolist_to_binary(Data),
    Bits = N * 8,
    Size = byte_size(Bin),
    case Size < (1 bsl Bits) of
        true -> {ok, <<Size:Bits, Bin/binary>>};
        false -> {error, einval}
    end;
frame(_, Data) -> {ok, Data}.

setopts_call([], St, Rest) ->
    case Rest of
        [] -> {reply, ok, St};
        _ -> {reply, inet:setopts(St#st.tcp, lists:reverse(Rest)), St}
    end;
setopts_call([{active, A} | T], St, Rest) ->
    case set_active(A, St) of
        {ok, St1} -> setopts_call(T, St1, Rest);
        {error, _} = Error -> {reply, Error, St}
    end;
setopts_call([{packet, P} | T], St, Rest) ->
    Packet = case P of 0 -> raw; _ -> P end,
    setopts_call(T, St#st{packet = Packet, phase = Packet, need = 0, nl = true}, Rest);
%% A new limit applies to bytes already waiting, so the old threshold goes.
setopts_call([{packet_size, N} | T], St, Rest) -> setopts_call(T, St#st{packet_size = N, need = 0, nl = true}, Rest);
setopts_call([{mode, M} | T], St, Rest) -> setopts_call(T, St#st{mode = M}, Rest);
setopts_call([binary | T], St, Rest) -> setopts_call(T, St#st{mode = binary}, Rest);
setopts_call([list | T], St, Rest) -> setopts_call(T, St#st{mode = list}, Rest);
setopts_call([Option | T], St, Rest) -> setopts_call(T, St, [Option | Rest]).

%% {active, N} adds N to the count of messages still to deliver; a count that
%% reaches zero or below ends the active mode and sends ssl_passive.
set_active(A, #st{active = Active, owner = Owner, sock = Sock} = St) ->
    case next_active(A, Active) of
        {ok, Next, Passive} ->
            Passive andalso (Owner ! {ssl_passive, Sock}),
            {ok, St#st{active = Next}};
        error -> {error, {options, {socket_options, {active, A}}}}
    end.

next_active(A, _) when A =:= true; A =:= false; A =:= once -> {ok, A, false};
next_active(N, Active) ->
    Count = case Active of {n, C} -> C; _ -> 0 end + N,
    if
        Count > 32767 -> error;
        Count =< 0 -> {ok, false, true};
        true -> {ok, {n, Count}, false}
    end.

getopts_call([], St, Acc) -> {reply, {ok, lists:reverse(Acc)}, St};
getopts_call([Name | T], St, Acc) ->
    case Name of
        active -> getopts_call(T, St, [{active, active_value(St#st.active)} | Acc]);
        packet -> getopts_call(T, St, [{packet, packet_value(St#st.packet)} | Acc]);
        packet_size -> getopts_call(T, St, [{packet_size, St#st.packet_size} | Acc]);
        mode -> getopts_call(T, St, [{mode, St#st.mode} | Acc]);
        _ ->
            case inet:getopts(St#st.tcp, [Name]) of
                {ok, [Pair]} -> getopts_call(T, St, [Pair | Acc]);
                {error, Reason} -> {reply, {error, {options, {socket_options, Name, Reason}}}, St}
            end
    end.

packet_value(raw) -> 0;
packet_value(Packet) -> Packet.

active_value({n, Count}) -> Count;
active_value(Value) -> Value.

info({sslsocket, _, Conn}) ->
    case call(Conn, info) of
        {ok, Info} -> {ok, Info};
        {error, _} = Error -> Error
    end.

information(#{version := Version, suite := Suite, sni := Sni}) ->
    Map = case find_suite(binary_to_list(Suite)) of
              {_, M, _, _} -> M;
              false -> #{}
          end,
    Base = [{protocol, Version}, {session_resumption, false}, {selected_cipher_suite, Map}],
    WithSni = case Sni of
                  undefined -> Base;
                  _ -> Base ++ [{server_name_indication, Sni}]
              end,
    WithSni.
