%% EXPECT: ok
%% Where Nera's crypto deliberately differs from OTP 29, as the captain chose
%% when reviewing the crypto change: aws-lc-rs cannot detect an RSA-PSS salt
%% length, produce an MGF1 digest other than the signing digest, or run X448.
%% These cases raise notsup here where OTP signs, verifies or (for X448 with
%% X448 keys) agrees a key, so this file is not run on a BEAM.
-module(crypto_nera_limits).
-export([test/0]).

test() ->
    %% OTP 29.1.3 lists mlkem512, mlkem768 and mlkem1024; Nera has no KEM calls.
    [] = proplists:get_value(kems, crypto:supports()),
    {Pub, Priv} = crypto:generate_key(rsa, {2048, 65537}),
    Msg = <<"m">>,
    Pss = [{rsa_padding, rsa_pkcs1_pss_padding}],
    Signed = crypto:sign(rsa, sha256, Msg, Priv, Pss ++ [{rsa_pss_saltlen, -1}]),
    true = crypto:verify(rsa, sha256, Msg, Signed, Pub, Pss ++ [{rsa_pss_saltlen, -1}]),
    %% The default and -2 let OTP choose or detect the salt length.
    notsup = catch_error(fun() -> crypto:sign(rsa, sha256, Msg, Priv, Pss) end),
    notsup = catch_error(fun() -> crypto:sign(rsa, sha256, Msg, Priv, Pss ++ [{rsa_pss_saltlen, -2}]) end),
    notsup = catch_error(fun() -> crypto:verify(rsa, sha256, Msg, Signed, Pub, Pss) end),
    notsup = catch_error(fun() -> crypto:verify(rsa, sha256, Msg, Signed, Pub, Pss ++ [{rsa_pss_saltlen, -2}]) end),
    notsup = catch_error(fun() ->
        crypto:sign(rsa, sha256, Msg, Priv, Pss ++ [{rsa_pss_saltlen, -1}, {rsa_mgf1_md, sha384}]) end),
    %% PKCS#1 v1.5 has no salt, so the setting is ignored.
    P1 = crypto:sign(rsa, sha256, Msg, Priv),
    true = crypto:verify(rsa, sha256, Msg, P1, Pub, [{rsa_pss_saltlen, -2}]),
    {XPub, XPriv} = crypto:generate_key(eddh, x25519),
    notsup = catch_error(fun() -> crypto:compute_key(eddh, XPub, XPriv, x448) end),
    notsup = catch_error(fun() -> crypto:generate_key(eddh, x448) end),
    io:format("ok~n").

catch_error(F) ->
    try F() of V -> {unexpected, V}
    catch error:R -> R
    end.
