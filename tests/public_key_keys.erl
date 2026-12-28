%% EXPECT: ok
%% Intent: public_key reads and writes the key formats OpenSSL produces (RSA,
%% EC and Ed25519 keys, plain and password protected), signs, verifies,
%% encrypts, decrypts and agrees keys. Expectations are round trips and
%% cross-checks between two operations, never a stored output of this
%% implementation, so the module runs unchanged on BEAM.
-module(public_key_keys).
-export([test/0]).
-include_lib("public_key/include/public_key.hrl").

fixture(Name) ->
    {ok, Bin} = file:read_file(filename:join("tests/public_key_fixtures", Name)),
    Bin.

entry(Name) ->
    [Entry] = public_key:pem_decode(fixture(Name)),
    Entry.

test() ->
    ok = key_formats(),
    ok = encrypted_keys(),
    ok = signatures(),
    ok = rsa_encryption(),
    ok = key_generation_and_agreement(),
    ok = der_codec(),
    ok = request(),
    io:format("ok~n").

%% Each key decodes to the record for its type and encodes back to the PEM
%% OpenSSL wrote.
key_formats() ->
    Rsa1 = entry("rsa1.pem"),
    {'RSAPrivateKey', _, not_encrypted} = Rsa1,
    #'RSAPrivateKey'{modulus = N, publicExponent = 65537} = Rsa = public_key:pem_entry_decode(Rsa1),
    true = N > (1 bsl 2046) andalso N < (1 bsl 2048),
    Rsa1 = same_entry(public_key:pem_entry_encode('RSAPrivateKey', Rsa), Rsa1),
    Rsa8 = entry("rsa8.pem"),
    {'PrivateKeyInfo', _, not_encrypted} = Rsa8,
    Rsa = public_key:pem_entry_decode(Rsa8),
    Rsa8 = same_entry(public_key:pem_entry_encode('PrivateKeyInfo', Rsa), Rsa8),

    Ec = entry("ec.pem"),
    {'ECPrivateKey', _, not_encrypted} = Ec,
    #'ECPrivateKey'{parameters = {namedCurve, ?'secp256r1'}, privateKey = <<_:32/binary>>,
                    publicKey = <<4, _:64/binary>>} = EcKey = public_key:pem_entry_decode(Ec),
    Ec = same_entry(public_key:pem_entry_encode('ECPrivateKey', EcKey), Ec),
    #'ECPrivateKey'{parameters = {namedCurve, ?'secp384r1'}, privateKey = <<_:48/binary>>} =
        public_key:pem_entry_decode(entry("ec384.pem")),
    EcKey = public_key:pem_entry_decode(entry("ec8.pem")),

    Ed = entry("ed25519.pem"),
    #'ECPrivateKey'{parameters = {namedCurve, ?'id-Ed25519'}, privateKey = <<_:32/binary>>} =
        EdKey = public_key:pem_entry_decode(Ed),
    Ed = same_entry(public_key:pem_entry_encode('PrivateKeyInfo', EdKey), Ed),

    #'RSAPublicKey'{modulus = N, publicExponent = 65537} =
        public_key:pem_entry_decode(entry("rsa_pub.pem")),
    {#'ECPoint'{point = Point}, {namedCurve, ?'secp256r1'}} =
        public_key:pem_entry_decode(entry("ec_pub.pem")),
    Point = EcKey#'ECPrivateKey'.publicKey,
    {#'ECPoint'{point = <<_:32/binary>>}, {namedCurve, ?'id-Ed25519'}} =
        public_key:pem_entry_decode(entry("ed_pub.pem")),
    {'SubjectPublicKeyInfo', _, not_encrypted} = entry("rsa_pub.pem"),
    ok.

%% pem_entry_encode returns the PEM entry; both are compared as entries.
same_entry(Made, Original) ->
    Made = Original,
    Original.

encrypted_keys() ->
    Plain = public_key:pem_entry_decode(entry("rsa1.pem")),
    Pbes2 = entry("rsa_enc8.pem"),
    {'PrivateKeyInfo', _, {_, _}} = Pbes2,
    Plain = public_key:pem_entry_decode(Pbes2, "secret"),
    Dek = entry("rsa_dek.pem"),
    {'RSAPrivateKey', _, {"AES-128-CBC", <<_:16/binary>>}} = Dek,
    Plain = public_key:pem_entry_decode(Dek, "secret"),
    {'EXIT', _} = (catch public_key:pem_entry_decode(Dek, "wrong")),
    %% Our own encrypted entries decode with the same password.
    Iv = <<0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15>>,
    Locked = public_key:pem_entry_encode('RSAPrivateKey', Plain, {{"AES-128-CBC", Iv}, "pw"}),
    {'RSAPrivateKey', _, {"AES-128-CBC", Iv}} = Locked,
    Plain = public_key:pem_entry_decode(Locked, "pw"),
    Text = public_key:pem_encode([Locked]),
    [Again] = public_key:pem_decode(Text),
    Plain = public_key:pem_entry_decode(Again, "pw"),
    ok.

signatures() ->
    Msg = <<"signed with the keys OpenSSL made">>,
    Rsa = public_key:pem_entry_decode(entry("rsa1.pem")),
    RsaPub = #'RSAPublicKey'{modulus = Rsa#'RSAPrivateKey'.modulus,
                             publicExponent = Rsa#'RSAPrivateKey'.publicExponent},
    RsaPub = public_key:pem_entry_decode(entry("rsa_pub.pem")),
    lists:foreach(
      fun(Digest) ->
              Sig = public_key:sign(Msg, Digest, Rsa),
              256 = byte_size(Sig),
              true = public_key:verify(Msg, Digest, Sig, RsaPub),
              false = public_key:verify(<<Msg/binary, "!">>, Digest, Sig, RsaPub)
      end, [sha256, sha384, sha512]),
    Pss = [{rsa_padding, rsa_pkcs1_pss_padding}, {rsa_pss_saltlen, -1}, {rsa_mgf1_md, sha256}],
    PssSig = public_key:sign(Msg, sha256, Rsa, Pss),
    true = public_key:verify(Msg, sha256, PssSig, RsaPub, Pss),
    false = public_key:verify(Msg, sha256, PssSig, RsaPub),

    EcKey = public_key:pem_entry_decode(entry("ec.pem")),
    {EcPoint, Params} = public_key:pem_entry_decode(entry("ec_pub.pem")),
    EcSig = public_key:sign(Msg, sha256, EcKey),
    true = public_key:verify(Msg, sha256, EcSig, {EcPoint, Params}),
    false = public_key:verify(<<"other">>, sha256, EcSig, {EcPoint, Params}),
    Ec384 = public_key:pem_entry_decode(entry("ec384.pem")),
    Ec384Pub = {#'ECPoint'{point = Ec384#'ECPrivateKey'.publicKey}, Ec384#'ECPrivateKey'.parameters},
    true = public_key:verify(Msg, sha384, public_key:sign(Msg, sha384, Ec384), Ec384Pub),

    EdKey = public_key:pem_entry_decode(entry("ed25519.pem")),
    EdPub = public_key:pem_entry_decode(entry("ed_pub.pem")),
    EdSig = public_key:sign(Msg, none, EdKey),
    64 = byte_size(EdSig),
    true = public_key:verify(Msg, none, EdSig, EdPub),
    false = public_key:verify(<<"other">>, none, EdSig, EdPub),

    %% The certificates' own signatures verify against their keys.
    [{'Certificate', Der, _}] = public_key:pem_decode(fixture("ec_cert.pem")),
    #'OTPCertificate'{tbsCertificate = Tbs, signature = CertSig} = public_key:pkix_decode_cert(Der, otp),
    TbsDer = public_key:pkix_encode('OTPTBSCertificate', Tbs, otp),
    #'OTPSubjectPublicKeyInfo'{subjectPublicKey = Point, algorithm = #'PublicKeyAlgorithm'{parameters = P}} =
        Tbs#'OTPTBSCertificate'.subjectPublicKeyInfo,
    true = public_key:verify(TbsDer, sha384, CertSig, {Point, P}),
    ok.

rsa_encryption() ->
    Rsa = public_key:pem_entry_decode(entry("rsa1.pem")),
    Pub = public_key:pem_entry_decode(entry("rsa_pub.pem")),
    Plain = <<"a short secret">>,
    %% Ciphertexts OpenSSL made from Plain with the key in rsa_pub.pem.
    {ok, FromOpenssl} = file:read_file("tests/public_key_fixtures/rsa_enc_pkcs1.bin"),
    Plain = public_key:decrypt_private(FromOpenssl, Rsa),
    {ok, OaepFromOpenssl} = file:read_file("tests/public_key_fixtures/rsa_enc_oaep256.bin"),
    Plain = public_key:decrypt_private(OaepFromOpenssl, Rsa,
                                       [{rsa_padding, rsa_pkcs1_oaep_padding}, {rsa_oaep_md, sha256}]),
    Pkcs1 = public_key:encrypt_public(Plain, Pub),
    256 = byte_size(Pkcs1),
    Plain = public_key:decrypt_private(Pkcs1, Rsa),
    true = Pkcs1 =/= public_key:encrypt_public(Plain, Pub),
    lists:foreach(
      fun(Md) ->
              Opts = [{rsa_padding, rsa_pkcs1_oaep_padding}, {rsa_oaep_md, Md}],
              Oaep = public_key:encrypt_public(Plain, Pub, Opts),
              Plain = public_key:decrypt_private(Oaep, Rsa, Opts)
      end, [sha, sha256, sha384, sha512]),
    Labelled = [{rsa_padding, rsa_pkcs1_oaep_padding}, {rsa_oaep_md, sha256},
                {rsa_oaep_label, <<"label">>}],
    WithLabel = public_key:encrypt_public(Plain, Pub, Labelled),
    Plain = public_key:decrypt_private(WithLabel, Rsa, Labelled),
    {'EXIT', _} = (catch public_key:decrypt_private(WithLabel, Rsa,
                                                    [{rsa_padding, rsa_pkcs1_oaep_padding},
                                                     {rsa_oaep_md, sha256}])),
    ok.

key_generation_and_agreement() ->
    #'RSAPrivateKey'{modulus = N, publicExponent = 65537, privateExponent = D} =
        Rsa = public_key:generate_key({rsa, 2048, 65537}),
    true = N > (1 bsl 2046),
    true = D > 0,
    Sig = public_key:sign(<<"m">>, sha256, Rsa),
    true = public_key:verify(<<"m">>, sha256, Sig, #'RSAPublicKey'{modulus = N, publicExponent = 65537}),

    lists:foreach(
      fun({Curve, Size}) ->
              #'ECPrivateKey'{privateKey = Priv, publicKey = <<4, _/binary>> = Pub,
                              parameters = {namedCurve, Curve}} =
                  Key = public_key:generate_key({namedCurve, Curve}),
              true = byte_size(Priv) =< Size,
              Other = public_key:generate_key({namedCurve, Curve}),
              Shared = public_key:compute_key(#'ECPoint'{point = Other#'ECPrivateKey'.publicKey}, Key),
              Shared = public_key:compute_key(#'ECPoint'{point = Pub}, Other),
              Size = byte_size(Shared)
      end, [{?'secp256r1', 32}, {?'secp384r1', 48}]),
    {namedCurve, ?'secp256r1'} = (public_key:generate_key({namedCurve, ?'secp256r1'}))#'ECPrivateKey'.parameters,

    %% Finite-field Diffie-Hellman in RFC 7919's ffdhe2048 group, from OpenSSL.
    {'DHParameter', DhDer, not_encrypted} = entry("dh_ffdhe2048.pem"),
    #'DHParameter'{prime = Prime} = Params = public_key:der_decode('DHParameter', DhDer),
    {APub, APriv} = public_key:generate_key(Params),
    {BPub, BPriv} = public_key:generate_key(Params),
    true = is_binary(APub) andalso is_binary(APriv),
    Secret = public_key:compute_key(BPub, APriv, Params),
    Secret = public_key:compute_key(APub, BPriv, Params),
    Secret = crypto:mod_pow(APub, BPriv, Prime),
    true = APub =/= BPub,
    ok.

der_codec() ->
    Rsa = public_key:pem_entry_decode(entry("rsa1.pem")),
    {'RSAPrivateKey', Der, not_encrypted} = entry("rsa1.pem"),
    Rsa = public_key:der_decode('RSAPrivateKey', Der),
    Der = public_key:der_encode('RSAPrivateKey', Rsa),
    Pub = #'RSAPublicKey'{modulus = Rsa#'RSAPrivateKey'.modulus, publicExponent = 65537},
    PubDer = public_key:der_encode('RSAPublicKey', Pub),
    Pub = public_key:der_decode('RSAPublicKey', PubDer),
    {'SubjectPublicKeyInfo', SpkiDer, _} = entry("rsa_pub.pem"),
    #'SubjectPublicKeyInfo'{subjectPublicKey = PubDer} =
        public_key:der_decode('SubjectPublicKeyInfo', SpkiDer),
    SpkiDer = public_key:der_encode('SubjectPublicKeyInfo',
                                    public_key:der_decode('SubjectPublicKeyInfo', SpkiDer)),
    Sig = public_key:der_encode('Dss-Sig-Value', #'Dss-Sig-Value'{r = 1, s = 2}),
    <<48, 6, 2, 1, 1, 2, 1, 2>> = Sig,
    #'Dss-Sig-Value'{r = 1, s = 2} = public_key:der_decode('Dss-Sig-Value', Sig),
    ok.

request() ->
    {'CertificationRequest', Der, not_encrypted} = Entry = entry("rsa.csr"),
    #'CertificationRequest'{certificationRequestInfo = #'CertificationRequestInfo'{subject = {rdnSequence, [[Cn]]}}} =
        Csr = public_key:pem_entry_decode(Entry),
    #'AttributeTypeAndValue'{type = ?'id-at-commonName'} = Cn,
    Der = public_key:der_encode('CertificationRequest', Csr),
    ok.
