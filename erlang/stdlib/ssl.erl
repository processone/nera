%% OTP's ssl client API over the rustls connection core behind ssl:nera_native/2.
%%
%% The core only turns bytes into bytes. Everything that touches a socket is
%% here, written once over gen_tcp and inet, so the Unix reactor, Windows and
%% the blocking fallback all run the same code. A connection is one process
%% that owns the TCP socket and the core: it reads the socket one message at a
%% time, only while the caller wants data (an active mode, or a pending recv),
%% and answers calls from any process. Messages for the owner are
%% {ssl, Socket, Data}, {ssl_closed, Socket}, {ssl_error, Socket, Reason} and
%% {ssl_passive, Socket}.
%%
%% Differences from OTP are listed in docs/KNOWN_LIMITS.md: a customize_hostname_check
%% match_fun and a verify_fun are accepted and not called, only TLS 1.2 and 1.3
%% with ECDHE suites are offered, and connection_information/1 reports a short
%% list of keys.
-module(ssl).
-export([start/0, start/1, stop/0, versions/0, connect/2, connect/3, connect/4,
         send/2, recv/2, recv/3, close/1, close/2, shutdown/2, setopts/2, getopts/2,
         controlling_process/2, peername/1, sockname/1, peercert/1,
         negotiated_protocol/1, connection_information/1, connection_information/2,
         getstat/1, getstat/2, cipher_suites/2, cipher_suites/3, filter_cipher_suites/2,
         str_to_suite/1, suite_to_str/1, suite_to_openssl_str/1, format_error/1]).
-export([conn_main/5]).

-record(st, {tcp, core, owner, owner_mon, sock, active = false, mode = binary,
             packet = raw, packet_size = 0, buf = <<>>, armed = false, recv,
             closed = false, error, sni}).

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
%% after the first group are accepted and have no effect here.
-define(SSL_OPTIONS, [verify, cacerts, cacertfile, server_name_indication, customize_hostname_check,
    versions, alpn_advertised_protocols, certfile, keyfile, cert, key, password, ciphers,
    depth, verify_fun, partial_chain, session_tickets, reuse_session, reuse_sessions,
    secure_renegotiation, log_level, signature_algs, signature_algs_cert, eccs, supported_groups,
    middlebox_comp_mode, handshake, honor_cipher_order, client_renegotiation, crl_check,
    crl_cache, padding_check, fallback, hibernate_after, keep_secret, cb_info, protocol,
    max_handshake_size, receiver_spawn_opts, sender_spawn_opts, cert_policy_opts,
    use_ticket, early_data, key_update_at, anti_replay, certs_keys, user_lookup_fun,
    psk_identity, srp_identity, sni_hosts, sni_fun, dh, dhfile, fail_if_no_peer_cert,
    verify_client_once, next_protocols_advertised, alpn_preferred_protocols, beast_mitigation]).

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
    case split_options(Options) of
        {ok, Ssl, Tcp} ->
            case check_options(Ssl, Host) of
                {ok, Spec} ->
                    Deadline = deadline(Timeout),
                    {Init, Plain} = initial_options(Tcp),
                    case gen_tcp:connect(Host, Port, Plain ++ [binary, {active, false}, {packet, raw}], Timeout) of
                        {ok, TcpSock} -> start_tls(TcpSock, Spec#{init => Init}, Deadline);
                        {error, _} = Error -> Error
                    end;
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end;
connect(_, _, _, _) -> erlang:error(badarg).

upgrade(TcpSock, Options, Timeout) ->
    case split_options(Options) of
        {ok, Ssl, Tcp} ->
            case check_options(Ssl, undefined) of
                {ok, Spec} ->
                    {Init, Plain} = initial_options(Tcp),
                    case inet:setopts(TcpSock, Plain ++ [binary, {active, false}, {packet, raw}]) of
                        ok -> start_tls(TcpSock, Spec#{init => Init}, deadline(Timeout));
                        {error, _} = Error -> Error
                    end;
                {error, _} = Error -> Error
            end;
        {error, _} = Error -> Error
    end.

%% The options that describe how the owner reads: they belong to the ssl socket,
%% not to the TCP socket under it.
initial_options(Options) ->
    lists:partition(fun({active, _}) -> true; ({packet, _}) -> true; ({packet_size, _}) -> true;
                       ({mode, _}) -> true; (binary) -> true; (list) -> true; (_) -> false end,
                    Options).

is_host(Host) -> is_list(Host) orelse is_atom(Host) orelse is_tuple(Host).

send({sslsocket, _, Conn}, Data) ->
    case catch iolist_size(Data) of
        N when is_integer(N) -> call(Conn, {send, Data});
        _ -> erlang:error(badarg)
    end.

recv(Socket, Length) -> recv(Socket, Length, infinity).

recv({sslsocket, _, Conn}, Length, Timeout) when is_integer(Length), Length >= 0 ->
    call(Conn, {recv, Length, Timeout}, infinity).

close({sslsocket, _, Conn}) ->
    _ = call(Conn, close),
    ok.

close(Socket, _TimeoutOrNewOwner) -> close(Socket).

shutdown({sslsocket, _, Conn}, How) when How =:= read; How =:= write; How =:= read_write ->
    call(Conn, {shutdown, How}).

setopts({sslsocket, _, Conn}, Options) when is_list(Options) ->
    call(Conn, {setopts, Options}).

getopts({sslsocket, _, Conn}, Names) when is_list(Names) ->
    call(Conn, {getopts, Names}).

controlling_process({sslsocket, _, Conn}, NewOwner) when is_pid(NewOwner) ->
    call(Conn, {controlling_process, NewOwner}).

peername({sslsocket, Tcp, _}) -> inet:peername(Tcp).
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

getstat({sslsocket, Tcp, _}) -> inet:getstat(Tcp).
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
    Bad = [Option || {Key, Value} = Option <- Ssl,
                     not valid_option(Key, Value)],
    case Bad of
        [First | _] -> {error, {options, First}};
        [] ->
            case versions(Versions0) of
                {error, _} = Error -> Error;
                {ok, Versions} -> check_options(Ssl, Host, Verify, Versions, Alpn, Sni)
            end
    end.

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

check_options(Ssl, Host, Verify, Versions, Alpn, Sni) ->
    case {anchors(Verify, Ssl), identity(Ssl), ciphers(Ssl)} of
        {{error, _} = Error, _, _} -> Error;
        {_, {error, _} = Error, _} -> Error;
        {_, _, {error, _} = Error} -> Error;
        {{ok, Roots}, {ok, Chain, KeyKind, Key}, {ok, Suites}} ->
            {ok, Name, SniFlags, SniText} = name_and_sni(Sni, Host),
            Flags = SniFlags bor case Verify of verify_peer -> 2; verify_none -> 0 end,
            Spec = [Name, Flags, Roots, version_bits(Versions), Alpn, Chain, KeyKind, Key, Suites],
            {ok, #{spec => Spec, sni => SniText}}
    end.

valid_option(verify, V) -> V =:= verify_peer orelse V =:= verify_none;
valid_option(versions, V) -> is_list(V);
valid_option(alpn_advertised_protocols, V) -> is_list(V) andalso lists:all(fun is_binary/1, V);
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
        {Certs, undefined} -> der_list(Certs);
        {undefined, File} -> pem_certs(File);
        {Certs, File} ->
            case {der_list(Certs), pem_certs(File)} of
                {{ok, A}, {ok, B}} -> {ok, A ++ B};
                {{error, _} = Error, _} -> Error;
                {_, {error, _} = Error} -> Error
            end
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

%% The client identity: certfile and keyfile, or cert and key.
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
deadline(Timeout) when is_integer(Timeout), Timeout >= 0 ->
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

start_tls(TcpSock, Spec, Deadline) ->
    Ref = erlang:make_ref(),
    Caller = self(),
    #{spec := Args, sni := Sni, init := Init} = Spec,
    case ssl:nera_native(client, Args) of
        {error, Reason} ->
            _ = gen_tcp:close(TcpSock),
            {error, {options, Reason}};
        {ok, Core} ->
            Pid = spawn(fun() -> conn_main(Caller, Ref, TcpSock, Core, {Sni, Init, Deadline}) end),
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
            end
    end.

conn_main(Caller, Ref, Tcp, Core, {Sni, Init, Deadline}) ->
    CallerMon = erlang:monitor(process, Caller),
    receive
        {Ref, go} -> ok;
        {'DOWN', CallerMon, process, Caller, _} -> exit(normal)
    end,
    Sock = {sslsocket, Tcp, self()},
    St = #st{tcp = Tcp, core = Core, owner = Caller, owner_mon = CallerMon, sock = Sock,
             sni = Sni},
    Hello = ssl:nera_native(flush, [Core]),
    case handshake(St, Hello, Deadline) of
        {ok, St1} ->
            Caller ! {Ref, {ok, Sock}},
            %% ssl sockets are active by default, as OTP's are.
            {reply, _, St2} = setopts_call(Init, St1#st{active = true}, []),
            loop(want_data(deliver(St2)));
        {error, Reason} ->
            _ = gen_tcp:close(Tcp),
            Caller ! {Ref, {error, Reason}}
    end.

handshake(#st{tcp = Tcp, core = Core} = St, Out, Deadline) ->
    case send_out(Tcp, Out) of
        {error, _} = Error -> Error;
        ok ->
            case ssl:nera_native(info, [Core]) of
                undefined -> handshake_read(St, Deadline);
                _ -> {ok, St}
            end
    end.

handshake_read(#st{tcp = Tcp, core = Core} = St, Deadline) ->
    case gen_tcp:recv(Tcp, 0, left(Deadline)) of
        {ok, Data} ->
            case ssl:nera_native(feed, [Core, Data]) of
                {ok, Plain, Out, Flags} ->
                    St1 = St#st{buf = <<(St#st.buf)/binary, Plain/binary>>},
                    case send_out(Tcp, Out) of
                        {error, _} = Error -> Error;
                        ok when Flags band 1 =:= 1 -> {ok, St1};
                        ok -> handshake_read(St1, Deadline)
                    end;
                {error, Out, Alert, Text, FromPeer} ->
                    _ = send_out(Tcp, Out),
                    {error, alert_error(Alert, Text, FromPeer)}
            end;
        {error, timeout} -> {error, timeout};
        {error, _} -> {error, closed}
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
        {tcp, Tcp, Data} -> loop(want_data(on_data(St#st{armed = false}, Data)));
        {tcp_closed, Tcp} -> loop(want_data(on_closed(St#st{armed = false}, closed)));
        {tcp_error, Tcp, Reason} -> loop(want_data(on_closed(St#st{armed = false}, Reason)));
        {ssl_call, From, Request} ->
            case handle_call(Request, From, St) of
                {reply, Reply, St1} -> reply(From, Reply), loop(want_data(deliver(St1)));
                {noreply, St1} -> loop(want_data(deliver(St1)));
                {stop, Reply, St1} -> reply(From, Reply), shutdown_conn(St1)
            end;
        {timeout, TRef, {recv_timeout, RecvRef}} ->
            case St#st.recv of
                {From, RecvRef, _, TRef} ->
                    reply(From, {error, timeout}),
                    loop(want_data(St#st{recv = undefined}));
                _ -> loop(St)
            end;
        {'DOWN', Mon, process, Owner, _} -> shutdown_conn(St);
        _Other -> loop(St)
    end.

reply({Pid, Ref}, Reply) -> Pid ! {Ref, Reply}, ok.

shutdown_conn(#st{tcp = Tcp, core = Core, closed = Closed}) ->
    case Closed of
        false ->
            _ = send_out(Tcp, ssl:nera_native(close_notify, [Core])),
            ok;
        true -> ok
    end,
    _ = gen_tcp:close(Tcp),
    ok.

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
                {error, _} -> on_closed(St, closed)
            end;
        false -> St
    end.

on_data(#st{core = Core, tcp = Tcp} = St, Data) ->
    case ssl:nera_native(feed, [Core, Data]) of
        {ok, Plain, Out, Flags} ->
            case send_out(Tcp, Out) of
                ok ->
                    St1 = St#st{buf = <<(St#st.buf)/binary, Plain/binary>>},
                    case Flags band 2 of
                        2 -> deliver(St1#st{closed = true});
                        0 -> deliver(St1)
                    end;
                {error, _} -> deliver(St#st{closed = true})
            end;
        {error, Out, Alert, Text, FromPeer} ->
            _ = send_out(Tcp, Out),
            fail(St, alert_error(Alert, Text, FromPeer))
    end.

%% A TLS failure ends the connection: an active owner gets the error and then
%% the close, a waiting recv gets the error.
fail(#st{active = Active, owner = Owner, sock = Sock} = St, Reason) ->
    case Active =/= false of
        true -> Owner ! {ssl_error, Sock, Reason};
        false -> ok
    end,
    deliver(St#st{closed = true, error = Reason}).

on_closed(St, _Reason) -> deliver(St#st{closed = true}).

%%% Delivery

%% Satisfies a pending recv first, then an active owner, from the decrypted
%% bytes in buf. After the bytes are gone a closed connection is reported.
deliver(#st{recv = {From, _, Length, TRef}} = St) ->
    case take(St, Length) of
        {ok, Data, St1} ->
            cancel(TRef),
            reply(From, {ok, convert(St1, Data)}),
            deliver(St1#st{recv = undefined});
        more when St#st.closed ->
            cancel(TRef),
            reply(From, closed_reply(St)),
            St#st{recv = undefined};
        more -> St;
        {error, Reason} ->
            cancel(TRef),
            reply(From, {error, Reason}),
            St#st{recv = undefined}
    end;
deliver(#st{active = false} = St) -> St;
deliver(#st{owner = Owner, sock = Sock} = St) ->
    case take(St, 0) of
        {ok, Data, St1} ->
            Owner ! {ssl, Sock, convert(St1, Data)},
            deliver(count(St1));
        more when St#st.closed ->
            Owner ! {ssl_closed, Sock},
            St#st{active = false};
        more -> St;
        {error, Reason} ->
            Owner ! {ssl_error, Sock, Reason},
            St#st{active = false}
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

%% The next unit of data: Length bytes of a raw stream (0 for whatever there
%% is), or one packet of the socket's packet type.
take(#st{buf = <<>>}, _) -> more;
take(#st{packet = raw, buf = Buf} = St, 0) -> {ok, Buf, St#st{buf = <<>>}};
take(#st{packet = raw, buf = Buf} = St, Length) ->
    case Buf of
        <<Data:Length/binary, Rest/binary>> -> {ok, Data, St#st{buf = Rest}};
        _ -> more
    end;
take(#st{packet = Packet, buf = Buf, packet_size = Max} = St, _) ->
    case nera_packet:decode(Packet, Buf, [{packet_size, Max}]) of
        {ok, Data, Rest} -> {ok, Data, St#st{buf = Rest}};
        {more, _} -> more;
        {error, _} -> {error, emsgsize}
    end.

convert(#st{mode = list}, Data) when is_binary(Data) -> binary_to_list(Data);
convert(_, Data) -> Data.

cancel(TRef) when is_reference(TRef) -> _ = erlang:cancel_timer(TRef), ok;
cancel(_) -> ok.

%%% Calls

call(Conn, Request) -> call(Conn, Request, 5000).

call(Conn, Request, Timeout) when is_pid(Conn) ->
    Ref = erlang:monitor(process, Conn),
    Conn ! {ssl_call, {self(), Ref}, Request},
    receive
        {Ref, Reply} -> erlang:demonitor(Ref, [flush]), Reply;
        {'DOWN', Ref, process, Conn, _} -> {error, closed}
    after Timeout ->
        erlang:demonitor(Ref, [flush]),
        {error, timeout}
    end.

handle_call({send, _}, _, #st{closed = true} = St) -> {reply, {error, closed}, St};
handle_call({send, Data}, _, #st{core = Core, tcp = Tcp} = St) ->
    case ssl:nera_native(write, [Core, Data]) of
        {ok, Out} ->
            case send_out(Tcp, Out) of
                ok -> {reply, ok, St};
                {error, _} -> {reply, {error, closed}, St#st{closed = true}}
            end;
        {error, _, Alert, Text, FromPeer} -> {reply, {error, alert_error(Alert, Text, FromPeer)}, St}
    end;
handle_call({recv, _, _}, _, #st{active = Active} = St) when Active =/= false ->
    {reply, {error, einval}, St};
handle_call({recv, _, _}, _, #st{recv = Recv} = St) when Recv =/= undefined ->
    {reply, {error, ealready}, St};
handle_call({recv, Length, Timeout}, From, St) ->
    RecvRef = erlang:make_ref(),
    TRef = case Timeout of
               infinity -> undefined;
               _ when is_integer(Timeout), Timeout >= 0 ->
                   erlang:start_timer(Timeout, self(), {recv_timeout, RecvRef})
           end,
    {noreply, deliver(St#st{recv = {From, RecvRef, Length, TRef}})};
handle_call({shutdown, How}, _, #st{core = Core, tcp = Tcp, closed = Closed} = St) ->
    case How of
        read -> {reply, ok, St};
        _ when Closed -> {reply, {error, closed}, St};
        _ ->
            _ = send_out(Tcp, ssl:nera_native(close_notify, [Core])),
            {reply, gen_tcp:shutdown(Tcp, write), St}
    end;
handle_call({setopts, Options}, _, St) -> setopts_call(Options, St, []);
handle_call({getopts, Names}, _, St) -> getopts_call(Names, St, []);
handle_call({controlling_process, NewOwner}, _, #st{owner_mon = Mon} = St) ->
    %% OTP lets any process hand the socket over, and so does this.
    erlang:demonitor(Mon, [flush]),
    NewMon = erlang:monitor(process, NewOwner),
    {reply, ok, St#st{owner = NewOwner, owner_mon = NewMon}};
handle_call(info, _, #st{core = Core, sni = Sni} = St) ->
    case ssl:nera_native(info, [Core]) of
        {Version, Suite, Alpn, Certs, _} ->
            {reply, {ok, #{version => Version, suite => Suite, alpn => Alpn, certs => Certs, sni => Sni}}, St};
        undefined -> {reply, {error, closed}, St}
    end;
handle_call(close, _, St) -> {stop, ok, St}.

setopts_call([], St, Rest) ->
    case Rest of
        [] -> {reply, ok, St};
        _ -> {reply, inet:setopts(St#st.tcp, lists:reverse(Rest)), St}
    end;
setopts_call([{active, A} | T], St, Rest) ->
    case A of
        _ when A =:= true; A =:= false; A =:= once -> setopts_call(T, St#st{active = A}, Rest);
        N when is_integer(N), N > 0 -> setopts_call(T, St#st{active = {n, N}}, Rest);
        N when is_integer(N), N =< 0 -> setopts_call(T, St#st{active = false}, Rest);
        _ -> {reply, {error, einval}, St}
    end;
setopts_call([{packet, P} | T], St, Rest)
  when P =:= raw; P =:= 0; P =:= 1; P =:= 2; P =:= 4; P =:= line; P =:= http; P =:= httph;
       P =:= http_bin; P =:= httph_bin ->
    setopts_call(T, St#st{packet = P}, Rest);
setopts_call([{packet_size, N} | T], St, Rest) when is_integer(N), N >= 0 ->
    setopts_call(T, St#st{packet_size = N}, Rest);
setopts_call([{mode, M} | T], St, Rest) when M =:= binary; M =:= list ->
    setopts_call(T, St#st{mode = M}, Rest);
setopts_call([binary | T], St, Rest) -> setopts_call(T, St#st{mode = binary}, Rest);
setopts_call([list | T], St, Rest) -> setopts_call(T, St#st{mode = list}, Rest);
setopts_call([{packet, _} | _], St, _) -> {reply, {error, einval}, St};
setopts_call([Option | T], St, Rest) -> setopts_call(T, St, [Option | Rest]).

getopts_call([], St, Acc) -> {reply, {ok, lists:reverse(Acc)}, St};
getopts_call([Name | T], St, Acc) ->
    case Name of
        active -> getopts_call(T, St, [{active, active_value(St#st.active)} | Acc]);
        packet -> getopts_call(T, St, [{packet, St#st.packet} | Acc]);
        packet_size -> getopts_call(T, St, [{packet_size, St#st.packet_size} | Acc]);
        mode -> getopts_call(T, St, [{mode, St#st.mode} | Acc]);
        _ ->
            case inet:getopts(St#st.tcp, [Name]) of
                {ok, [Pair]} -> getopts_call(T, St, [Pair | Acc]);
                {error, Reason} -> {reply, {error, {options, {socket_options, Name, Reason}}}, St}
            end
    end.

active_value({n, _}) -> true;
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
