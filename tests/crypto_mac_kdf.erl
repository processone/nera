%% EXPECT: ok
%% crypto:mac, macN, pbkdf2_hmac, hash_equals, exor, bytes_to_integer, mod_pow,
%% rand_uniform and supports. Vectors: RFC 4231, RFC 2202, RFC 6070. Runs
%% unchanged on BEAM.
-module(crypto_mac_kdf).
-export([test/0]).

h(Hex) -> << <<(list_to_integer([A, B], 16))>> || <<A, B>> <= list_to_binary(Hex) >>.

test() ->
    Key = binary:copy(<<16#0b>>, 20),
    lists:foreach(fun({D, Want}) -> Want1 = h(Want), Want1 = crypto:mac(hmac, D, Key, <<"Hi There">>) end,
      [{sha224, "896fb1128abbdf196832107cd49df33f47b4b1169912ba4f53684b22"},
       {sha256, "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"},
       {sha384, "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6"},
       {sha512, "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854"}]),
    Jefe = h("5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"),
    Jefe = crypto:mac(hmac, sha256, "Jefe", ["what do ya want ", [<<"for nothing?">>]]),
    <<16#92, 16#94, 16#72, 16#7a>> = crypto:macN(hmac, md5, binary:copy(<<16#0b>>, 16), <<"Hi There">>, 4),
    %% OTP 29 returns the whole MAC when more is asked for than the digest has.
    Full = crypto:mac(hmac, md5, binary:copy(<<16#0b>>, 16), <<"Hi There">>),
    16 = byte_size(Full),
    Full = crypto:macN(hmac, md5, binary:copy(<<16#0b>>, 16), <<"Hi There">>, 100),
    <<>> = crypto:macN(hmac, md5, binary:copy(<<16#0b>>, 16), <<"Hi There">>, 0),
    H1 = h("b617318655057264e28bc0b6fb378c8ef146be00"),
    H1 = crypto:mac(hmac, sha, Key, <<"Hi There">>),
    ok = bad_at("mac.c", 281, "Bad digest algorithm for HMAC", fun() -> crypto:mac(hmac, foo, <<>>, <<>>) end),
    ok = bad_at("mac.c", 251, "Unknown mac algorithm", fun() -> crypto:mac(foo, sha256, <<>>, <<>>) end),
    ok = bad_at("mac.c", 193, "Bad text", fun() -> crypto:mac(hmac, sha256, <<"k">>, foo) end),
    badarg = (catch_error(fun() -> crypto:mac(hmac, sha256, foo, <<"d">>) end)),

    lists:foreach(fun({Iter, Len, Want, P, S}) ->
        Want1 = h(Want),
        Want1 = crypto:pbkdf2_hmac(sha, list_to_binary(P), list_to_binary(S), Iter, Len)
    end, [{1, 20, "0c60c80f961f0e71f3a9b524af6012062fe037a6", "password", "salt"},
          {2, 20, "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957", "password", "salt"},
          {4096, 20, "4b007901b765489abead49d926f721d065a429c1", "password", "salt"},
          {4096, 25, "3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038",
           "passwordPASSWORDpassword", "saltSALTsaltSALTsaltSALTsaltSALTsalt"}]),
    ok = bad_at("pbkdf2_hmac.c", 36, "Bad digest type", fun() -> crypto:pbkdf2_hmac(foo, <<"p">>, <<"s">>, 1, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 40, "Not eligible digest type", fun() -> crypto:pbkdf2_hmac(md5, <<"p">>, <<"s">>, 1, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 43, "Not binary", fun() -> crypto:pbkdf2_hmac(sha, "p", <<"s">>, 1, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 48, "Not binary", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, ["s"], 1, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 87, "Must be > 0", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, 0, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 92, "Must be > 0", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, 1, 0) end),
    ok = bad_at("pbkdf2_hmac.c", 85, "Not integer", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, a, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 90, "Not integer", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, 1, -1) end),

    %% A call with two faults reports the count checks before the digest and
    %% the byte arguments, and Iter before KeyLen.
    ok = bad_at("pbkdf2_hmac.c", 87, "Must be > 0", fun() -> crypto:pbkdf2_hmac(foo, <<"p">>, <<"s">>, 0, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 92, "Must be > 0", fun() -> crypto:pbkdf2_hmac(foo, <<"p">>, <<"s">>, 1, 0) end),
    ok = bad_at("pbkdf2_hmac.c", 87, "Must be > 0", fun() -> crypto:pbkdf2_hmac(sha, "p", <<"s">>, 0, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 85, "Not integer", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, ["s"], a, -1) end),
    ok = bad_at("pbkdf2_hmac.c", 87, "Must be > 0", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, 0, 0) end),
    ok = bad_at("pbkdf2_hmac.c", 36, "Bad digest type", fun() -> crypto:pbkdf2_hmac(foo, "p", <<"s">>, 1, 20) end),
    %% OTP 29.1.3 checks the INT_MAX limits after the digest, Pass and Salt, and
    %% before it allocates, so these return without deriving anything.
    Over = 16#80000000,
    ok = bad_at("pbkdf2_hmac.c", 56, "Must be <= INT_MAX", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, Over, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 61, "Must be <= INT_MAX", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, 1, Over) end),
    ok = bad_at("pbkdf2_hmac.c", 56, "Must be <= INT_MAX", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, <<"s">>, Over, Over) end),
    ok = bad_at("pbkdf2_hmac.c", 36, "Bad digest type", fun() -> crypto:pbkdf2_hmac(foo, <<"p">>, <<"s">>, Over, Over) end),
    ok = bad_at("pbkdf2_hmac.c", 43, "Not binary", fun() -> crypto:pbkdf2_hmac(sha, "p", <<"s">>, Over, 20) end),
    ok = bad_at("pbkdf2_hmac.c", 48, "Not binary", fun() -> crypto:pbkdf2_hmac(sha, <<"p">>, "s", 1, Over) end),

    true = crypto:hash_equals(<<1, 2>>, <<1, 2>>),
    false = crypto:hash_equals(<<1, 2>>, <<1, 3>>),
    badarg = catch_error(fun() -> crypto:hash_equals(<<1>>, <<1, 2>>) end),
    <<2, 1>> = crypto:exor(<<1, 2>>, <<3, 3>>),
    <<2, 1>> = crypto:exor([1, <<2>>], "\3\3"),
    badarg = catch_error(fun() -> crypto:exor(<<1, 2>>, <<3>>) end),

    256 = crypto:bytes_to_integer(<<1, 0>>),
    0 = crypto:bytes_to_integer(<<>>),
    function_clause = catch_error(fun() -> crypto:bytes_to_integer(foo) end),

    <<1, 189>> = crypto:mod_pow(4, 13, 497),
    <<1, 189>> = crypto:mod_pow(<<4>>, <<13>>, <<1, 241>>),
    badarg = catch_error(fun() -> crypto:mod_pow(4, 13, 0) end),
    <<>> = crypto:mod_pow(0, 5, 7),
    <<>> = crypto:mod_pow(<<0>>, <<5>>, <<7>>),
    <<>> = crypto:mod_pow(14, 5, 7),

    lists:foreach(fun(_) ->
        N = crypto:rand_uniform(5, 9),
        true = N >= 5 andalso N < 9
    end, lists:seq(1, 200)),
    badarg = catch_error(fun() -> crypto:rand_uniform(5, 5) end),

    Sup = crypto:supports(),
    [sha256, sha] = [X || X <- [sha256, sha], lists:member(X, proplists:get_value(hashs, Sup))],
    true = lists:member(aes_128_gcm, proplists:get_value(ciphers, Sup)),
    true = lists:member(eddsa, proplists:get_value(public_keys, Sup)),
    true = is_list(proplists:get_value(kems, Sup)),
        io:format("ok~n").

catch_error(F) ->
    try F() of V -> {unexpected, V}
    catch error:R -> R
    end.

bad_at(File, Line, Desc, F) ->
    case catch_error(F) of
        {badarg, {File, Line}, Desc} -> ok;
        Other -> {wrong, Other}
    end.
