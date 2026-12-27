%% OTP's crypto API over the aws-lc-rs primitives behind crypto:nera_native/2.
%% hash/2 and strong_rand_bytes/1 stay native. This module owns argument forms
%% and error terms; the arithmetic is in the runtime.
%%
%% Differences from OTP 29, all of them errors rather than wrong answers:
%%  * only the algorithms in supports/0 exist; others raise notsup or OTP's
%%    "Bad digest type" style badarg;
%%  * `{digest, D}` messages are not signed or verified;
%%  * GCM needs a 12-byte IV, and RSA signing needs the full CRT key list;
%%  * crypto_init/crypto_update cover AES CTR, CBC and ECB without padding.
-module(crypto).
-export([mac/3, mac/4, macN/5, pbkdf2_hmac/5, hash_equals/2, exor/2,
         bytes_to_integer/1, mod_pow/3, rand_uniform/2, supports/0,
         crypto_one_time/4, crypto_one_time/5,
         crypto_one_time_aead/6, crypto_one_time_aead/7,
         crypto_init/4, crypto_update/2,
         generate_key/2, generate_key/3, compute_key/4,
         sign/4, sign/5, verify/5, verify/6]).

%% ---------------------------------------------------------------------
%% Errors. OTP raises {badarg, {SourceFile, Line}, Description}; the file and
%% line are those of the OpenSSL-backed NIF and are kept for the cases a caller
%% could have matched on.

bad(File, Line, Desc) -> erlang:error({badarg, {File, Line}, Desc}).

native(Op, Args) ->
    case crypto:nera_native(Op, Args) of
        {nera_fail, Desc} -> native_error(Op, binary_to_list(Desc));
        Result -> Result
    end.

native_error(Op, Desc) when Op =:= mac ->
    bad("mac.c", 264, Desc);
native_error(Op, Desc) when Op =:= pbkdf2 ->
    bad("pbkdf2_hmac.c", 34, Desc);
native_error(Op, Desc) when Op =:= cipher ->
    case Desc of
        "Bad key size" -> bad("api_ng.c", 244, Desc);
        "Bad iv size" -> bad("api_ng.c", 307, Desc);
        _ -> erlang:error({error, {"api_ng.c", 400}, Desc})
    end;
native_error(aead, "Can't get Tag" = Desc) ->
    erlang:error({error, {"aead.c", 156}, Desc});
native_error(aead, Desc) ->
    bad("aead.c", 100, Desc);
native_error(Op, Desc) when Op =:= generate; Op =:= from_private ->
    bad("ec.c", 389, Desc);
native_error(dh, Desc) ->
    erlang:error({error, {"ecdh.c", 78}, Desc});
native_error(Op, Desc) when Op =:= ecdsa_sign; Op =:= ecdsa_verify ->
    case Desc of
        "Bad digest type" -> bad("pkey.c", 138, Desc);
        _ -> bad("pkey.c", 440, Desc)
    end;
native_error(_, Desc) ->
    bad("pkey.c", 138, Desc).

bin(Data) ->
    try erlang:iolist_to_binary(Data)
    catch error:badarg -> erlang:error(badarg)
    end.

%% ---------------------------------------------------------------------
%% MAC and key derivation

mac(poly1305, _Key, _Data) -> erlang:error(notsup);
mac(Type, _Key, _Data) when is_atom(Type) ->
    bad("mac.c", 234, "Unknown mac algorithm").

mac(hmac, SubType, Key, Data) ->
    K = bin(Key),
    D = try erlang:iolist_to_binary(Data)
        catch error:badarg -> bad("mac.c", 176, "Bad text")
        end,
    native(mac, [SubType, K, D]);
mac(Type, _SubType, _Key, _Data) when Type =:= cmac; Type =:= poly1305 ->
    erlang:error(notsup);
mac(_Type, _SubType, _Key, _Data) ->
    bad("mac.c", 234, "Unknown mac algorithm").

macN(Type, SubType, Key, Data, MacLength) when is_integer(MacLength), MacLength >= 0 ->
    Mac = mac(Type, SubType, Key, Data),
    binary:part(Mac, 0, MacLength).

pbkdf2_hmac(Digest, Pass, Salt, Iter, KeyLen)
  when is_integer(Iter), is_integer(KeyLen) ->
    native(pbkdf2, [Digest, bin(Pass), bin(Salt), Iter, KeyLen]).

hash_equals(A, B) when is_binary(A), is_binary(B), byte_size(A) =:= byte_size(B) ->
    native(equals, [A, B]);
hash_equals(_, _) ->
    erlang:error(badarg).

exor(A, B) ->
    X = bin(A), Y = bin(B),
    case byte_size(X) =:= byte_size(Y) of
        true -> native(exor, [X, Y]);
        false -> erlang:error(badarg)
    end.

%% ---------------------------------------------------------------------
%% Integers

bytes_to_integer(Bin) when is_binary(Bin) ->
    decode_unsigned(Bin, 0).

decode_unsigned(<<>>, Acc) -> Acc;
decode_unsigned(<<B, Rest/binary>>, Acc) -> decode_unsigned(Rest, (Acc bsl 8) bor B).

mod_pow(N, P, M) ->
    case {as_integer(N), as_integer(P), as_integer(M)} of
        {_, _, 0} -> erlang:error(badarg);
        {A, E, Mod} when A >= 0, E >= 0, Mod > 0 ->
            binary:encode_unsigned(pow_mod(A rem Mod, E, Mod, 1));
        _ -> erlang:error(badarg)
    end.

as_integer(X) when is_integer(X) -> X;
as_integer(X) when is_binary(X) -> bytes_to_integer(X);
as_integer(_) -> erlang:error(badarg).

pow_mod(_Base, 0, Mod, Acc) -> Acc rem Mod;
pow_mod(Base, E, Mod, Acc) when E band 1 =:= 1 ->
    pow_mod(Base * Base rem Mod, E bsr 1, Mod, Acc * Base rem Mod);
pow_mod(Base, E, Mod, Acc) ->
    pow_mod(Base * Base rem Mod, E bsr 1, Mod, Acc).

%% A uniform integer in [Lo, Hi). Rejection sampling over whole bytes keeps it
%% unbiased.
rand_uniform(Lo, Hi) when is_integer(Lo), is_integer(Hi) ->
    case Lo < Hi of
        true -> Lo + uniform_below(Hi - Lo);
        false -> erlang:error(badarg)
    end.

uniform_below(Range) ->
    Bytes = (bit_size_of(Range) + 7) div 8,
    Bits = Bytes * 8,
    <<N:Bits>> = crypto:strong_rand_bytes(Bytes),
    Limit = (1 bsl Bits) - ((1 bsl Bits) rem Range),
    case N < Limit of
        true -> N rem Range;
        false -> uniform_below(Range)
    end.

bit_size_of(N) -> bit_size_of(N, 0).
bit_size_of(0, Acc) -> Acc;
bit_size_of(N, Acc) -> bit_size_of(N bsr 1, Acc + 1).

supports() ->
    [{hashs, [sha512, sha384, sha256, sha224, sha, md5]},
     {ciphers, [aes_256_ctr, aes_192_ctr, aes_128_ctr,
                aes_256_cbc, aes_192_cbc, aes_128_cbc,
                aes_256_ecb, aes_192_ecb, aes_128_ecb,
                aes_256_gcm, aes_192_gcm, aes_128_gcm,
                chacha20_poly1305, aes_cbc, aes_ecb, aes_ctr, aes_gcm]},
     {public_keys, [rsa, ecdsa, ecdh, eddsa, eddh]},
     {macs, [hmac]},
     {curves, [secp256r1, prime256v1, secp384r1, secp521r1, ed25519, x25519]},
     {rsa_opts, [rsa_pkcs1_pss_padding, rsa_pss_saltlen, signature_md,
                 rsa_pkcs1_padding]}].

%% ---------------------------------------------------------------------
%% One-shot ciphers

crypto_one_time(Cipher, Key, Data, FlagOrOptions) ->
    one_time(Cipher, Key, <<0:128>>, Data, FlagOrOptions).

crypto_one_time(Cipher, Key, IV, Data, FlagOrOptions) ->
    one_time(Cipher, Key, IV, Data, FlagOrOptions).

one_time(Cipher, Key, IV, Data, FlagOrOptions) ->
    {Mode, KeyBytes} = block_cipher(Cipher),
    K = bin(Key),
    check_key_size(KeyBytes, K),
    {Encrypt, Padding} = cipher_options(FlagOrOptions),
    V = case Mode of
            ecb -> <<0:128>>;
            _ -> bin(IV)
        end,
    D = bin(Data),
    native(cipher, [Mode, K, V, D, Encrypt, Padding]).

block_cipher(aes_128_cbc) -> {cbc, 16};
block_cipher(aes_192_cbc) -> {cbc, 24};
block_cipher(aes_256_cbc) -> {cbc, 32};
block_cipher(aes_cbc) -> {cbc, any};
block_cipher(aes_128_ctr) -> {ctr, 16};
block_cipher(aes_192_ctr) -> {ctr, 24};
block_cipher(aes_256_ctr) -> {ctr, 32};
block_cipher(aes_ctr) -> {ctr, any};
block_cipher(aes_128_ecb) -> {ecb, 16};
block_cipher(aes_192_ecb) -> {ecb, 24};
block_cipher(aes_256_ecb) -> {ecb, 32};
block_cipher(aes_ecb) -> {ecb, any};
block_cipher(_) -> bad("api_ng.c", 242, "Unknown cipher").

check_key_size(any, _Key) -> ok;
check_key_size(Size, Key) when byte_size(Key) =:= Size -> ok;
check_key_size(_, _) -> bad("api_ng.c", 244, "Bad key size").

cipher_options(Flag) when is_boolean(Flag) -> {Flag, none};
cipher_options(Opts) when is_list(Opts) ->
    Encrypt = proplists:get_value(encrypt, Opts, true),
    Padding = case proplists:get_value(padding, Opts, none) of
                  none -> none;
                  pkcs_padding -> pkcs7;
                  zero -> zero;
                  _ -> erlang:error(notsup)
              end,
    case is_boolean(Encrypt) of
        true -> {Encrypt, Padding};
        false -> bad("api_ng.c", 120, "Options are not a boolean or a proper list")
    end;
cipher_options(_) ->
    bad("api_ng.c", 120, "Options are not a boolean or a proper list").

%% ---------------------------------------------------------------------
%% AEAD

crypto_one_time_aead(Cipher, Key, IV, InText, AAD, true) ->
    aead(Cipher, Key, IV, InText, AAD, 16, true, <<>>).

crypto_one_time_aead(Cipher, Key, IV, InText, AAD, TagLength, true)
  when is_integer(TagLength) ->
    aead(Cipher, Key, IV, InText, AAD, TagLength, true, <<>>);
crypto_one_time_aead(Cipher, Key, IV, InText, AAD, Tag, false) ->
    aead(Cipher, Key, IV, InText, AAD, 0, false, bin(Tag)).

aead(Cipher, Key, IV, InText, AAD, TagLength, Encrypt, Tag) ->
    {Native, KeyBytes} = aead_cipher(Cipher),
    K = bin(Key),
    check_key_size(KeyBytes, K),
    case native(aead, [Native, K, bin(IV), bin(InText), bin(AAD), TagLength,
                       Encrypt, Tag]) of
        [Out, T] -> {Out, T};
        Other -> Other
    end.

aead_cipher(aes_128_gcm) -> {aes_gcm, 16};
aead_cipher(aes_192_gcm) -> {aes_gcm, 24};
aead_cipher(aes_256_gcm) -> {aes_gcm, 32};
aead_cipher(aes_gcm) -> {aes_gcm, any};
aead_cipher(chacha20_poly1305) -> {chacha20_poly1305, 32};
aead_cipher(_) -> bad("api_ng.c", 242, "Unknown cipher").

%% ---------------------------------------------------------------------
%% Streaming ciphers. OTP's state is updated in place, so it lives in an atomics
%% array: slots 1-2 hold the counter (CTR) or the chaining block (CBC), slot 3
%% the number of buffered input bytes, 4-5 those bytes, slot 6 the position in
%% the current CTR block.

crypto_init(Cipher, Key, IV, FlagOrOptions) ->
    {Mode, KeyBytes} = block_cipher(Cipher),
    K = bin(Key),
    check_key_size(KeyBytes, K),
    {Encrypt, Padding} = cipher_options(FlagOrOptions),
    Padding =:= none orelse erlang:error(notsup),
    V = case Mode of
            ecb -> <<0:128>>;
            _ -> bin(IV)
        end,
    byte_size(V) =:= 16 orelse bad("api_ng.c", 307, "Bad iv size"),
    <<Hi:64, Lo:64>> = V,
    State = atomics:new(6, [{signed, false}]),
    atomics:put(State, 1, Hi),
    atomics:put(State, 2, Lo),
    atomics:put(State, 3, 0),
    atomics:put(State, 4, 0),
    atomics:put(State, 5, 0),
    atomics:put(State, 6, 0),
    {crypto_state, Mode, K, Encrypt, State}.

crypto_update({crypto_state, ctr, Key, _Enc, State}, Data) ->
    D = bin(Data),
    <<Hi:64, Lo:64>> = <<(atomics:get(State, 1)):64, (atomics:get(State, 2)):64>>,
    Offset = atomics:get(State, 6),
    Out = native(cipher, [ctr, Key, <<Hi:64, Lo:64>>, <<0:(Offset * 8), D/binary>>,
                          true, none]),
    Total = Offset + byte_size(D),
    Counter = (((Hi bsl 64) bor Lo) + Total div 16) band ((1 bsl 128) - 1),
    atomics:put(State, 1, Counter bsr 64),
    atomics:put(State, 2, Counter band 16#FFFFFFFFFFFFFFFF),
    atomics:put(State, 6, Total rem 16),
    binary:part(Out, Offset, byte_size(D));
crypto_update({crypto_state, Mode, Key, Encrypt, State}, Data) ->
    D = bin(Data),
    PendingLen = atomics:get(State, 3),
    <<Pending:PendingLen/binary, _/binary>> =
        <<(atomics:get(State, 4)):64, (atomics:get(State, 5)):64>>,
    All = <<Pending/binary, D/binary>>,
    Whole = byte_size(All) div 16 * 16,
    <<Blocks:Whole/binary, Rest/binary>> = All,
    IV = <<(atomics:get(State, 1)):64, (atomics:get(State, 2)):64>>,
    Out = case Blocks of
              <<>> -> <<>>;
              _ -> native(cipher, [Mode, Key, IV, Blocks, Encrypt, none])
          end,
    case {Blocks, Mode} of
        {<<>>, _} -> ok;
        {_, ecb} -> ok;
        _ ->
            Chain = case Encrypt of
                        true -> binary:part(Out, byte_size(Out), -16);
                        false -> binary:part(Blocks, byte_size(Blocks), -16)
                    end,
            <<CHi:64, CLo:64>> = Chain,
            atomics:put(State, 1, CHi),
            atomics:put(State, 2, CLo)
    end,
    Padded = <<Rest/binary, 0:((16 - byte_size(Rest)) * 8)>>,
    <<PHi:64, PLo:64>> = Padded,
    atomics:put(State, 3, byte_size(Rest)),
    atomics:put(State, 4, PHi),
    atomics:put(State, 5, PLo),
    Out;
crypto_update(_, _) ->
    erlang:error(badarg).

%% ---------------------------------------------------------------------
%% Key generation and agreement

generate_key(Type, Params) -> generate_key(Type, Params, undefined).

generate_key(rsa, {Bits, E}, undefined) when is_integer(Bits) ->
    Exponent = case E of
                   _ when is_integer(E) -> binary:encode_unsigned(E);
                   _ when is_binary(E) -> E
               end,
    [PubE, N, D, P, Q, DP, DQ, QI] = native(rsa_generate, [Bits, Exponent]),
    {[PubE, N], [PubE, N, D, P, Q, DP, DQ, QI]};
generate_key(Type, Curve, Private) when Type =:= ecdh; Type =:= eddh; Type =:= eddsa ->
    case Private of
        undefined ->
            [Pub, Priv] = native(generate, [curve_name(Curve)]),
            {Pub, Priv};
        _ ->
            [Pub, Priv] = native(from_private, [curve_name(Curve), bin(Private)]),
            {Pub, Priv}
    end;
generate_key(Type, _Params, _Private) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
generate_key(_, _, _) ->
    erlang:error(badarg).

curve_name(prime256v1) -> secp256r1;
curve_name(Curve) when is_atom(Curve) -> Curve;
curve_name(_) -> bad("ec.c", 389, "Couldn't get Curve definition").

compute_key(Type, OthersPublic, MyPrivate, Curve) when Type =:= ecdh; Type =:= eddh ->
    native(dh, [curve_name(Curve), bin(OthersPublic), bin(MyPrivate)]);
compute_key(Type, _, _, _) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
compute_key(_, _, _, _) ->
    erlang:error(badarg).

%% ---------------------------------------------------------------------
%% Signatures

sign(Algorithm, DigestType, Msg, Key) -> sign(Algorithm, DigestType, Msg, Key, []).

sign(_Algorithm, _DigestType, {digest, _}, _Key, _Options) ->
    erlang:error(notsup);
sign(ecdsa, DigestType, Msg, [Private, Curve], _Options) ->
    native(ecdsa_sign, [DigestType, curve_name(Curve), bin(Msg), bin(Private)]);
sign(eddsa, none, Msg, [Private, ed25519], _Options) ->
    native(eddsa_sign, [bin(Msg), bin(Private)]);
sign(eddsa, _, _Msg, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
sign(rsa, DigestType, Msg, Key, Options) when length(Key) =:= 8 ->
    [E, N, D, P, Q, DP, DQ, QI] = [integer_bytes(X) || X <- Key],
    native(rsa_sign, [rsa_padding(Options), DigestType, bin(Msg), E, N, D, P, Q, DP, DQ, QI]);
sign(rsa, _, _, _, _) ->
    erlang:error(notsup);
sign(_, _, _, _, _) ->
    erlang:error(badarg).

verify(Algorithm, DigestType, Msg, Signature, Key) ->
    verify(Algorithm, DigestType, Msg, Signature, Key, []).

verify(_Algorithm, _DigestType, {digest, _}, _Sig, _Key, _Options) ->
    erlang:error(notsup);
verify(ecdsa, DigestType, Msg, Signature, [Public, Curve], _Options) ->
    native(ecdsa_verify, [DigestType, curve_name(Curve), bin(Msg), bin(Signature), bin(Public)]);
verify(eddsa, none, Msg, Signature, [Public, ed25519], _Options) ->
    native(eddsa_verify, [bin(Msg), bin(Signature), bin(Public)]);
verify(eddsa, _, _Msg, _Sig, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
verify(rsa, DigestType, Msg, Signature, [E, N], Options) ->
    native(rsa_verify, [rsa_padding(Options), DigestType, bin(Msg), bin(Signature),
                        integer_bytes(E), integer_bytes(N)]);
verify(_, _, _, _, _, _) ->
    erlang:error(badarg).

integer_bytes(X) when is_integer(X) -> binary:encode_unsigned(X);
integer_bytes(X) when is_binary(X) -> X;
integer_bytes(_) -> erlang:error(badarg).

%% PSS signs with a salt as long as the digest, which is OTP's default of -1;
%% another salt length cannot be asked of aws-lc-rs.
rsa_padding(Options) ->
    case proplists:get_value(rsa_padding, Options, rsa_pkcs1_padding) of
        rsa_pkcs1_padding -> pkcs1;
        rsa_pkcs1_pss_padding ->
            case proplists:get_value(rsa_pss_saltlen, Options, -1) of
                -1 -> pss;
                _ -> erlang:error(notsup)
            end;
        _ -> erlang:error(notsup)
    end.
