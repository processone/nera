%% EXPECT: ok
%% Intent: public_key decodes and re-encodes real certificates. Inputs are
%% Mozilla's root bundle (the data certifi ships) and certificates OpenSSL made
%% with RSA, EC and Ed25519 keys. Every expectation below is an invariant of the
%% input (re-encoding gives the DER back, a field is what the certificate was
%% made with), so the module runs unchanged on BEAM.
-module(public_key_certs).
-export([test/0]).
-include_lib("public_key/include/public_key.hrl").

fixture(Name) ->
    {ok, Bin} = file:read_file(filename:join("tests/public_key_fixtures", Name)),
    Bin.

test() ->
    ok = bundle(),
    ok = openssl_certificates(),
    ok = plain_form(),
    ok = sign_types_and_hostname(),
    ok = errors(),
    io:format("ok~n").

%% All 113 roots decode in both forms and encode back to the same DER.
bundle() ->
    Entries = public_key:pem_decode(fixture("mozilla_cacert.pem")),
    113 = length(Entries),
    lists:foreach(
      fun({'Certificate', Der, not_encrypted}) ->
              Plain = public_key:pkix_decode_cert(Der, plain),
              Der = public_key:pkix_encode('Certificate', Plain, plain),
              Otp = public_key:pkix_decode_cert(Der, otp),
              Der = public_key:pkix_encode('OTPCertificate', Otp, otp),
              Der = public_key:der_encode('Certificate', public_key:der_decode('Certificate', Der))
      end, Entries),
    %% The bundle wraps at 76 columns and PEM encoding at 64, so compare the
    %% base64 bodies without line breaks.
    Blocks = pem_blocks(fixture("mozilla_cacert.pem")),
    113 = length(Blocks),
    Blocks = pem_blocks(public_key:pem_encode(Entries)),
    ok.

%% A Windows checkout can give the fixture CRLF line ends, which pem_decode
%% accepts, so both ends split a line.
pem_blocks(Bin) ->
    blocks(binary:split(Bin, [<<"\r\n">>, <<"\n">>], [global]), false, [], []).

blocks([], _, _, Acc) -> lists:reverse(Acc);
blocks([<<"-----BEGIN ", _/binary>> = Begin | T], false, _, Acc) -> blocks(T, true, {Begin, []}, Acc);
blocks([<<"-----END ", _/binary>> | T], true, {Begin, Lines}, Acc) ->
    blocks(T, false, [], [{Begin, iolist_to_binary(lists:reverse(Lines))} | Acc]);
blocks([L | T], true, {Begin, Lines}, Acc) -> blocks(T, true, {Begin, [L | Lines]}, Acc);
blocks([_ | T], false, Cur, Acc) -> blocks(T, false, Cur, Acc).

openssl_certificates() ->
    [{'Certificate', RsaDer, not_encrypted}] = public_key:pem_decode(fixture("rsa_cert.pem")),
    Rsa = public_key:pkix_decode_cert(RsaDer, otp),
    #'OTPCertificate'{tbsCertificate = Tbs} = Rsa,
    v3 = Tbs#'OTPTBSCertificate'.version,
    {rdnSequence, Subject} = Tbs#'OTPTBSCertificate'.issuer,
    [<<"FR">>, <<"Nera Test">>, <<"rsa.test">>] = lists:sort(
        [attribute_text(V) || [#'AttributeTypeAndValue'{value = V}] <- Subject]),
    #'OTPSubjectPublicKeyInfo'{algorithm = #'PublicKeyAlgorithm'{algorithm = ?rsaEncryption},
                               subjectPublicKey = #'RSAPublicKey'{publicExponent = 65537}} =
        Tbs#'OTPTBSCertificate'.subjectPublicKeyInfo,
    #'SignatureAlgorithm'{algorithm = ?'sha256WithRSAEncryption'} =
        Tbs#'OTPTBSCertificate'.signature,
    Exts = Tbs#'OTPTBSCertificate'.extensions,
    #'Extension'{critical = true,
                 extnValue = #'BasicConstraints'{cA = true, pathLenConstraint = 2}} =
        lists:keyfind(?'id-ce-basicConstraints', #'Extension'.extnID, Exts),
    #'Extension'{extnValue = Sans} =
        lists:keyfind(?'id-ce-subjectAltName', #'Extension'.extnID, Exts),
    [{dNSName, "rsa.test"}, {dNSName, "*.rsa.test"}, {iPAddress, <<192, 0, 2, 1>>},
     {rfc822Name, "a@rsa.test"}] = Sans,
    #'Extension'{extnValue = [digitalSignature, keyEncipherment]} =
        lists:keyfind(?'id-ce-keyUsage', #'Extension'.extnID, Exts),
    #'Extension'{extnValue = [?'id-kp-serverAuth', ?'id-kp-clientAuth']} =
        lists:keyfind(?'id-ce-extKeyUsage', #'Extension'.extnID, Exts),
    RsaDer = public_key:pkix_encode('OTPCertificate', Rsa, otp),
    true = public_key:pkix_is_self_signed(Rsa),
    true = public_key:pkix_verify(RsaDer, Tbs#'OTPTBSCertificate'.subjectPublicKeyInfo#'OTPSubjectPublicKeyInfo'.subjectPublicKey),

    [{'Certificate', EcDer, _}] = public_key:pem_decode(fixture("ec_cert.pem")),
    #'OTPCertificate'{tbsCertificate = EcTbs, signatureAlgorithm = EcSig} =
        public_key:pkix_decode_cert(EcDer, otp),
    #'SignatureAlgorithm'{algorithm = ?'ecdsa-with-SHA384'} = EcSig,
    #'OTPSubjectPublicKeyInfo'{algorithm = #'PublicKeyAlgorithm'{algorithm = ?'id-ecPublicKey',
                                                                 parameters = {namedCurve, ?'secp256r1'}},
                               subjectPublicKey = #'ECPoint'{point = <<4, _:64/binary>>}} =
        EcTbs#'OTPTBSCertificate'.subjectPublicKeyInfo,
    EcDer = public_key:pkix_encode('OTPCertificate', public_key:pkix_decode_cert(EcDer, otp), otp),

    [{'Certificate', EdDer, _}] = public_key:pem_decode(fixture("ed_cert.pem")),
    #'OTPCertificate'{tbsCertificate = EdTbs} = Ed = public_key:pkix_decode_cert(EdDer, otp),
    #'OTPSubjectPublicKeyInfo'{algorithm = #'PublicKeyAlgorithm'{algorithm = ?'id-Ed25519'},
                               subjectPublicKey = #'ECPoint'{point = <<_:32/binary>>}} =
        EdTbs#'OTPTBSCertificate'.subjectPublicKeyInfo,
    EdDer = public_key:pkix_encode('OTPCertificate', Ed, otp),
    ok.

attribute_text({utf8String, Bin}) -> Bin;
attribute_text({printableString, S}) -> list_to_binary(S);
attribute_text(S) when is_list(S) -> list_to_binary(S).

%% The plain form keeps extension values as DER and parameters undecoded.
plain_form() ->
    [{'Certificate', Der, _}] = public_key:pem_decode(fixture("rsa_cert.pem")),
    #'Certificate'{tbsCertificate = Tbs, signatureAlgorithm = SigAlg, signature = Sig} =
        public_key:pkix_decode_cert(Der, plain),
    v3 = Tbs#'TBSCertificate'.version,
    true = is_binary(Sig),
    #'Certificate_algorithmIdentifier'{algorithm = ?'sha256WithRSAEncryption'} = SigAlg,
    [#'Extension'{extnID = ?'id-ce-subjectKeyIdentifier', extnValue = <<4, 20, _:20/binary>>} | _] =
        [E || E = #'Extension'{extnID = ?'id-ce-subjectKeyIdentifier'} <- Tbs#'TBSCertificate'.extensions],
    ok.

sign_types_and_hostname() ->
    {sha256, rsa} = public_key:pkix_sign_types(?'sha256WithRSAEncryption'),
    {sha384, ecdsa} = public_key:pkix_sign_types(?'ecdsa-with-SHA384'),
    {none, eddsa} = public_key:pkix_sign_types(?'id-Ed25519'),
    [{'Certificate', Der, _}] = public_key:pem_decode(fixture("rsa_cert.pem")),
    Cert = public_key:pkix_decode_cert(Der, otp),
    true = public_key:pkix_verify_hostname(Cert, [{dns_id, "rsa.test"}]),
    false = public_key:pkix_verify_hostname(Cert, [{dns_id, "www.rsa.test"}]),
    false = public_key:pkix_verify_hostname(Cert, [{dns_id, "other.test"}]),
    true = public_key:pkix_verify_hostname(Cert, [{ip, {192, 0, 2, 1}}]),
    Fun = public_key:pkix_verify_hostname_match_fun(https),
    true = is_function(Fun, 2),
    true = public_key:pkix_verify_hostname(Cert, [{dns_id, "x.rsa.test"}],
                                           [{match_fun, Fun}]),
    ok.

errors() ->
    {'EXIT', _} = (catch public_key:pkix_decode_cert(<<1, 2, 3>>, otp)),
    {'EXIT', _} = (catch public_key:der_decode('Certificate', <<48, 3, 2, 1, 5>>)),
    [] = public_key:pem_decode(<<"not a pem">>),
    ok.
