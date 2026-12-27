%% EXPECT: ok
%% crypto_one_time/4,5, crypto_one_time_aead/6,7 and crypto_init/update.
%% Vectors: NIST SP 800-38A F.1.1, F.2.1 and F.5.1, the GCM specification's
%% test cases 2 and 4, RFC 8439 section 2.8.2. Runs unchanged on BEAM.
-module(crypto_ciphers).
-export([test/0]).

h(Hex) -> << <<(list_to_integer([A, B], 16))>> || <<A, B>> <= list_to_binary(Hex) >>.

test() ->
    Key = h("2b7e151628aed2a6abf7158809cf4f3c"),
    Pt = h("6bc1bee22e409f96e93d7e117393172a"),
    IV = h("000102030405060708090a0b0c0d0e0f"),
    C1 = h("7649abac8119b246cee98e9b12e9197d"),
    C1 = crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, true),
    Pt = crypto:crypto_one_time(aes_128_cbc, Key, IV, C1, [{encrypt, false}]),
    E1 = h("3ad77bb40d7a3660a89ecaf32466ef97"),
    E1 = crypto:crypto_one_time(aes_128_ecb, Key, Pt, true),
    E1 = crypto:crypto_one_time(aes_128_ecb, Key, <<0:128>>, Pt, true),
    CtrIV = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff"),
    T1 = h("874d6191b620e3261bef6864990db6ce"),
    T1 = crypto:crypto_one_time(aes_128_ctr, Key, CtrIV, Pt, true),
    T1 = crypto:crypto_one_time(aes_ctr, Key, CtrIV, Pt, true),
    <<16#87, 16#4d, 16#61, 16#91>> = crypto:crypto_one_time(aes_128_ctr, Key, CtrIV, <<16#6b, 16#c1, 16#be, 16#e2>>, true),

    %% AES-CFB128, NIST SP 800-38A F.3.13 and F.3.14; any length, no padding.
    Cfb1 = h("3b3fd92eb72dad20333449f8e83cfb4a"),
    Cfb1 = crypto:crypto_one_time(aes_128_cfb128, Key, IV, Pt, true),
    Pt = crypto:crypto_one_time(aes_128_cfb128, Key, IV, Cfb1, false),
    <<16#3b, 16#3f, 16#d9>> = crypto:crypto_one_time(aes_cfb128, Key, IV, <<16#6b, 16#c1, 16#be>>, true),
    ok = bad_at("api_ng.c", 309, "Bad iv size", fun() -> crypto:crypto_one_time(aes_128_cfb128, Key, Pt, true) end),

    %% PKCS#7 and zero padding round trip.
    Padded = crypto:crypto_one_time(aes_128_cbc, Key, IV, <<"abc">>,
                                    [{encrypt, true}, {padding, pkcs_padding}]),
    16 = byte_size(Padded),
    <<"abc">> = crypto:crypto_one_time(aes_128_cbc, Key, IV, Padded,
                                       [{encrypt, false}, {padding, pkcs_padding}]),
    16 = byte_size(crypto:crypto_one_time(aes_128_cbc, Key, IV, <<"abc">>,
                                          [{encrypt, true}, {padding, zero}])),

    ok = bad_at("api_ng.c", 244, "Unknown cipher", fun() -> crypto:crypto_one_time(foo, Key, IV, Pt, true) end),
    ok = bad_at("api_ng.c", 246, "Bad key size", fun() -> crypto:crypto_one_time(aes_128_cbc, <<1>>, IV, Pt, true) end),
    ok = bad_at("api_ng.c", 246, "Bad key size", fun() -> crypto:crypto_one_time(aes_256_cbc, Key, IV, Pt, true) end),
    ok = bad_at("api_ng.c", 309, "Bad iv size", fun() -> crypto:crypto_one_time(aes_128_cbc, Key, <<1>>, Pt, true) end),
    ok = bad_at("api_ng.c", 122, "Options are not a boolean or a proper list",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, yes) end),

    %% A cipher that takes an IV does not default one; ECB takes none.
    ok = bad_at("api_ng.c", 309, "Bad iv size", fun() -> crypto:crypto_one_time(aes_128_cbc, Key, Pt, true) end),
    ok = bad_at("api_ng.c", 309, "Bad iv size", fun() -> crypto:crypto_one_time(aes_128_ctr, Key, Pt, false) end),
    ok = bad_at("api_ng.c", 309, "Bad iv size", fun() -> crypto:crypto_one_time(aes_128_cbc, Key, <<>>, Pt, true) end),

    %% Only the boolean form and an omitted padding option drop a partial block;
    %% an explicit padding option does not.
    Part = <<Pt/binary, "tail">>,
    Pt16 = byte_size(Pt),
    Pt16 = byte_size(crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, true)),
    Pt16 = byte_size(crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, [{encrypt, true}])),
    Pt16 = byte_size(crypto:crypto_one_time(aes_128_ecb, Key, Part, true)),
    {error, {"api_ng.c", 608}, "Padding 'none' but unfilled last block"} =
        catch_error(fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, [{encrypt, true}, {padding, none}]) end),
    {error, {"api_ng.c", 608}, "Padding 'none' but unfilled last block"} =
        catch_error(fun() -> crypto:crypto_one_time(aes_128_ecb, Key, Part, [{padding, none}]) end),
    {error, {"api_ng.c", 636}, "Can't finalize"} =
        catch_error(fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, [{encrypt, false}, {padding, zero}]) end),
    {error, {"api_ng.c", 636}, "Can't finalize"} =
        catch_error(fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, [{encrypt, false}, {padding, none}]) end),
    {error, {"api_ng.c", 636}, "Can't finalize"} =
        catch_error(fun() -> crypto:crypto_one_time(aes_128_ecb, Key, Part, [{encrypt, false}, {padding, none}]) end),
    32 = byte_size(crypto:crypto_one_time(aes_128_cbc, Key, IV, Part, [{encrypt, true}, {padding, zero}])),
    24 = byte_size(crypto:crypto_one_time(aes_128_ctr, Key, IV, <<Pt/binary, "12345678">>, [{padding, none}])),

    %% Malformed option lists are refused with OTP's descriptions.
    ok = bad_at("api_ng.c", 176, "Bad tag in option: bogus",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, [{encrypt, true}, {bogus, 1}]) end),
    ok = bad_at("api_ng.c", 146, "'encrypt' option is present more than once!",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, [{encrypt, true}, {encrypt, false}]) end),
    ok = bad_at("api_ng.c", 141, "Options must be a property list!",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, [encrypt]) end),
    ok = bad_at("api_ng.c", 154, "The 'encrypt' option must be a boolean!",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, [{encrypt, foo}]) end),
    ok = bad_at("api_ng.c", 170, "Bad 'padding' option value",
                fun() -> crypto:crypto_one_time(aes_128_cbc, Key, IV, Pt, [{padding, foo}]) end),

    %% AES-GCM, test cases 2 and 4.
    Zero = <<0:128>>,
    {Z1, Z2} = {h("0388dace60b6a392f328c2b971b2fe78"), h("ab6e47d42cec13bdf53a67b21257bddf")},
    {Z1, Z2} = crypto:crypto_one_time_aead(aes_128_gcm, Zero, <<0:96>>, Zero, <<>>, true),
    GKey = h("feffe9928665731c6d6a8f9467308308"),
    GIV = h("cafebabefacedbaddecaf888"),
    GPt = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39"),
    GAad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2"),
    GCt = h("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091"),
    GTag = h("5bc94fbc3221a5db94fae95ae7121a47"),
    {GCt, GTag} = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, true),
    {GCt, GTag} = crypto:crypto_one_time_aead(aes_gcm, GKey, GIV, GPt, GAad, 16, true),
    GPt = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, GTag, false),
    {GCt, <<GShort:8/binary>>} = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, 8, true),
    GShort = binary:part(GTag, 0, 8),
    GPt = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, GShort, false),
    <<GBad:15/binary, _>> = GTag,
    error = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, <<GBad/binary, 0>>, false),
    error = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, <<"other">>, GTag, false),
    function_clause = catch_error(fun() ->
        crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, {GCt, GTag}, GAad, false) end),
    ok = bad_at("aead.c", 180, "Bad enc flag",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, 16, notaflag) end),
    %% /6 has only the true clause. The /7 errors are OTP 29.1.3's aead.c, in the
    %% order of its checks; the tag errors differ for encrypt and decrypt.
    function_clause = catch_error(fun() ->
        crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, notaflag) end),
    function_clause = catch_error(fun() ->
        crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, 16) end),
    {badarg, "Not an AEAD cipher"} = catch_error(fun() ->
        crypto:crypto_one_time_aead(foo, GKey, GIV, GPt, GAad, true) end),
    ok = bad_at("aead.c", 201, "Bad Tag length",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, tag, true) end),
    ok = bad_at("aead.c", 201, "Bad Tag length",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, -1, true) end),
    ok = bad_at("aead.c", 205, "non-binary Tag",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, tag, false) end),
    ok = bad_at("aead.c", 189, "non-binary key",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, key, GIV, GPt, GAad, 16, true) end),
    ok = bad_at("aead.c", 193, "non-binary text",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, text, GAad, 16, true) end),
    ok = bad_at("aead.c", 187, "non-atom cipher type",
                fun() -> crypto:crypto_one_time_aead("aes_128_gcm", GKey, GIV, GPt, GAad, 16, true) end),
    ok = bad_at("aead.c", 218, "Unknown cipher or invalid key size",
                fun() -> crypto:crypto_one_time_aead(foo, GKey, GIV, GPt, GAad, 16, true) end),
    ok = bad_at("aead.c", 218, "Unknown cipher or invalid key size",
                fun() -> crypto:crypto_one_time_aead(aes_256_gcm, GKey, GIV, GPt, GAad, 16, true) end),
    ok = bad_at("aead.c", 222, "Not aead cipher",
                fun() -> crypto:crypto_one_time_aead(aes_128_cbc, GKey, GIV, GPt, GAad, 16, true) end),
    ok = bad_at("aead.c", 215, "binary too long",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GPt, GAad, 16#80000000, true) end),
    %% A tag OpenSSL cannot set fails the open; it is not an exception.
    error = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, <<>>, false),
    error = crypto:crypto_one_time_aead(aes_128_gcm, GKey, GIV, GCt, GAad, <<GTag/binary, 0>>, false),
    ok = bad_at("aead.c", 281, "Bad IV length",
                fun() -> crypto:crypto_one_time_aead(chacha20_poly1305, <<0:256>>, <<0:96, 1>>, GPt, GAad, 16, true) end),
    %% A bad nonce is reported before any tag problem (aead.c 281 before 351).
    ok = bad_at("aead.c", 281, "Bad IV length",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, <<>>, GCt, GAad, <<>>, false) end),
    ok = bad_at("aead.c", 281, "Bad IV length",
                fun() -> crypto:crypto_one_time_aead(aes_128_gcm, GKey, <<>>, GCt, GAad, <<GTag/binary, 0>>, false) end),
    ok = bad_at("aead.c", 281, "Bad IV length",
                fun() -> crypto:crypto_one_time_aead(chacha20_poly1305, <<0:256>>, <<>>, GPt, GAad, <<0:64>>, false) end),

    %% RFC 8439 section 2.8.2.
    CKey = h("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f"),
    CIV = h("070000004041424344454647"),
    CAad = h("50515253c0c1c2c3c4c5c6c7"),
    CPt = <<"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.">>,
    CCt = h("d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b6116"),
    CTag = h("1ae10b594f09e26a7e902ecbd0600691"),
    {CCt, CTag} = crypto:crypto_one_time_aead(chacha20_poly1305, CKey, CIV, CPt, CAad, 16, true),
    CPt = crypto:crypto_one_time_aead(chacha20_poly1305, CKey, CIV, CCt, CAad, CTag, false),
    error = crypto:crypto_one_time_aead(chacha20_poly1305, CKey, CIV, CCt, CAad, <<0:128>>, false),

    ok = streaming(),
    ok = handle_is_not_a_monitor(),
    io:format("ok~n").

%% The state updates in place, so any split of the input gives one-shot output.
%% A cipher handle is a reference, but never a monitor: demonitor leaves the
%% monitors alone and flush still removes the first mailbox tuple carrying it.
handle_is_not_a_monitor() ->
    Key = h("2b7e151628aed2a6abf7158809cf4f3c"),
    IV = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff"),
    H = crypto:crypto_init(aes_128_ctr, Key, IV, true),
    {Pid, Mon} = spawn_monitor(fun() -> receive stop -> ok end end),
    true = erlang:demonitor(H),
    true = erlang:demonitor(H, [flush]),
    false = erlang:demonitor(H, [info]),
    %% The decoy is first in the mailbox and has a non-reference second field;
    %% flushing H must skip it and remove only the first tuple carrying H.
    self() ! {decoy, not_a_reference, 1, 2, 3},
    self() ! {down_like, H, a, b, c},
    self() ! {down_like, H, x, y, z},
    true = erlang:demonitor(H, [flush]),
    ok = receive {decoy, not_a_reference, 1, 2, 3} -> ok after 0 -> flush_removed_the_decoy end,
    ok = receive {down_like, H, x, y, z} -> ok after 0 -> flush_removed_the_wrong_message end,
    ok = receive {down_like, _, _, _, _} -> flush_removed_nothing_or_two after 0 -> ok end,
    Pid ! stop,
    ok = receive {'DOWN', Mon, process, Pid, normal} -> ok after 2000 -> monitor_was_removed end.

streaming() ->
    Key = h("2b7e151628aed2a6abf7158809cf4f3c"),
    IV = h("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff"),
    Data = list_to_binary(lists:seq(1, 100)),
    Whole = crypto:crypto_one_time(aes_128_ctr, Key, IV, Data, true),
    S = crypto:crypto_init(aes_128_ctr, Key, IV, true),
    Whole = split_update(S, Data, [1, 15, 16, 17, 3, 48]),
    %% CTR counter carry across the 64-bit boundary.
    Edge = h("00000000000000ffffffffffffffffff"),
    EdgeWhole = crypto:crypto_one_time(aes_128_ctr, Key, Edge, Data, true),
    EdgeWhole = split_update(crypto:crypto_init(aes_128_ctr, Key, Edge, true), Data, [10, 10, 20, 60]),

    Blocks = binary:part(Data, 0, 96),
    CbcWhole = crypto:crypto_one_time(aes_128_cbc, Key, IV, Blocks, true),
    CbcWhole = split_update(crypto:crypto_init(aes_128_cbc, Key, IV, true), Blocks, [5, 20, 40, 31]),
    Blocks = split_update(crypto:crypto_init(aes_128_cbc, Key, IV, false), CbcWhole, [16, 1, 31, 48]),
    EcbWhole = crypto:crypto_one_time(aes_128_ecb, Key, Blocks, true),
    EcbWhole = split_update(crypto:crypto_init(aes_128_ecb, Key, <<>>, true), Blocks, [7, 89]),

    %% The state is opaque: the key is not in the printed term, and anything that
    %% is not a state is refused. A refused update leaves the state usable.
    St = crypto:crypto_init(aes_128_cbc, Key, IV, true),
    false = is_tuple(St),
    false = is_list(St),
    nomatch = binary:match(term_to_binary(St), Key),
    true = is_reference(St),
    lists:foreach(fun(F) -> badarg = catch_error(F) end,
                  [fun() -> atomics:get(St, 1) end,
                   fun() -> atomics:put(St, 1, 0) end,
                   fun() -> atomics:info(St) end]),
    ok = bad_at("api_ng.c", 729, "Bad State", fun() -> crypto:crypto_update({crypto_state, ctr, Key, true, St}, <<>>) end),
    ok = bad_at("api_ng.c", 729, "Bad State", fun() -> crypto:crypto_update(atomics:new(14, []), <<>>) end),
    ok = bad_at("api_ng.c", 729, "Bad State", fun() -> crypto:crypto_update(make_ref(), <<>>) end),
    ok = bad_at("api_ng.c", 745, "expected binary", fun() -> crypto:crypto_update(St, foo) end),
    %% A bare byte is not iodata, and the data is checked before the state.
    ok = bad_at("api_ng.c", 745, "expected binary", fun() -> crypto:crypto_update(St, 5) end),
    ok = bad_at("api_ng.c", 745, "expected binary", fun() -> crypto:crypto_update(make_ref(), 5) end),
    First = crypto:crypto_update(St, binary:part(Blocks, 0, 20)),
    ok = bad_at("api_ng.c", 745, "expected binary", fun() -> crypto:crypto_update(St, foo) end),
    Second = crypto:crypto_update(St, binary:part(Blocks, 20, 76)),
    CbcWhole = <<First/binary, Second/binary>>,
    ok.

split_update(S, Data, Sizes) -> split_update(S, Data, Sizes, <<>>).

split_update(S, <<>>, _, Acc) -> iolist_to_binary([Acc, crypto:crypto_update(S, <<>>)]);
split_update(S, Data, [N | Rest], Acc) when byte_size(Data) >= N ->
    <<Chunk:N/binary, Tail/binary>> = Data,
    split_update(S, Tail, Rest, <<Acc/binary, (crypto:crypto_update(S, Chunk))/binary>>);
split_update(S, Data, _, Acc) ->
    <<Acc/binary, (crypto:crypto_update(S, Data))/binary>>.

bad_at(File, Line, Desc, F) ->
    case catch_error(F) of
        {badarg, {File, Line}, Desc} -> ok;
        Other -> {wrong, Other}
    end.

catch_error(F) ->
    try F() of V -> {unexpected, V}
    catch error:R -> R
    end.
