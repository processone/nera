%% OTP's crypto API over the aws-lc-rs primitives behind crypto:nera_native/2.
%% hash/2 and strong_rand_bytes/1 stay native. This module owns argument forms
%% and error terms; the arithmetic is in the runtime.
%%
%% Differences from OTP 29, all of them errors rather than wrong answers; the
%% full list is the crypto entry of docs/KNOWN_LIMITS.md:
%%  * only the algorithms in supports/0 exist; others raise notsup or OTP's
%%    "Bad digest type" style badarg;
%%  * `{digest, D}` messages are not signed or verified;
%%  * GCM needs a 12-byte IV, ChaCha20-Poly1305 a 16-byte tag, and RSA signing
%%    the full CRT key list;
%%  * crypto_init/crypto_update cover AES CTR, CBC and ECB without padding.
-module(crypto).
-export([mac/3, mac/4, macN/5, pbkdf2_hmac/5, hash_equals/2, exor/2,
         bytes_to_integer/1, mod_pow/3, rand_uniform/2, supports/0,
         crypto_one_time/4, crypto_one_time/5,
         crypto_one_time_aead/6, crypto_one_time_aead/7,
         crypto_init/4, crypto_update/2,
         generate_key/2, generate_key/3, compute_key/4,
         sign/4, sign/5, verify/5, verify/6,
         public_encrypt/4, private_decrypt/4, private_encrypt/4, public_decrypt/4,
         ec_curves/0]).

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
    bad("mac.c", 281, Desc);
native_error(pbkdf2, "Must be <= INT_MAX" = Desc) ->
    bad("pbkdf2_hmac.c", 61, Desc);
native_error(pbkdf2, _Desc) ->
    erlang:error({error, {"pbkdf2_hmac.c", 64}, "Can't allocate binary"});
native_error(Op, Desc) when Op =:= cipher ->
    case Desc of
        "Bad key size" -> bad("api_ng.c", 246, Desc);
        "Bad iv size" -> bad("api_ng.c", 309, Desc);
        "Padding 'none' but unfilled last block" -> erlang:error({error, {"api_ng.c", 608}, Desc});
        "Can't finalize" -> erlang:error({error, {"api_ng.c", 636}, Desc});
        _ -> erlang:error({error, {"api_ng.c", 400}, Desc})
    end;
native_error(eddsa_sign, "Can't EVP_PKEY_new_raw_private_key") ->
    bad("pkey.c", 520, "Couldn't get EDDSA private key");
native_error(eddsa_verify, "Couldn't get EDDSA public key" = Desc) ->
    bad("pkey.c", 712, Desc);
native_error(from_private, "Can't EVP_PKEY_new_raw_private_key" = Desc) ->
    erlang:error({error, {"evp.c", 273}, Desc});
native_error(aead, "Can't get Tag" = Desc) ->
    erlang:error({error, {"aead.c", 332}, Desc});
native_error(aead, "Bad key size") ->
    bad("aead.c", 218, "Unknown cipher or invalid key size");
native_error(aead, "Bad iv size") ->
    bad("aead.c", 281, "Bad IV length");
native_error(aead, Desc) ->
    bad("aead.c", 100, Desc);
native_error(Op, Desc) when Op =:= generate; Op =:= from_private ->
    bad("ec.c", 391, Desc);
native_error(Op, "Can't do peer fromdata") when Op =:= dh; Op =:= dh_peer ->
    erlang:error({error, {"ecdh.c", 80}, "Can't do fromdata"});
native_error(dh, Desc) ->
    erlang:error({error, {"ecdh.c", 100}, Desc});
native_error(Op, Desc) when Op =:= ecdsa_sign; Op =:= ecdsa_verify ->
    case {Op, Desc} of
        {_, "Bad digest type"} -> bad("pkey.c", 278, Desc);
        {ecdsa_sign, "Couldn't get ECDSA private key"} -> bad("pkey.c", 511, Desc);
        {ecdsa_verify, "Couldn't get ECDSA public key"} -> bad("pkey.c", 703, Desc);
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
    bad("mac.c", 251, "Unknown mac algorithm").

mac(hmac, SubType, Key, Data) ->
    K = bin(Key),
    D = try erlang:iolist_to_binary(Data)
        catch error:badarg -> bad("mac.c", 193, "Bad text")
        end,
    native(mac, [SubType, K, D]);
mac(Type, _SubType, _Key, _Data) when Type =:= cmac; Type =:= poly1305 ->
    erlang:error(notsup);
mac(_Type, _SubType, _Key, _Data) ->
    bad("mac.c", 251, "Unknown mac algorithm").

macN(Type, SubType, Key, Data, MacLength) when is_integer(MacLength), MacLength >= 0 ->
    Mac = mac(Type, SubType, Key, Data),
    binary:part(Mac, 0, min(MacLength, byte_size(Mac))).

%% OTP 29.1.3 order (pbkdf2_hmac.c): Iter type and > 0, KeyLen type and > 0
%% (all in the outer NIF), then digest, Pass, Salt, then Iter and KeyLen against
%% INT_MAX, all before the output is allocated. Pass and Salt are limited to
%% INT_MAX bytes as well, checked right after their type.
pbkdf2_hmac(Digest, Pass, Salt, Iter, KeyLen) ->
    is_integer(Iter) andalso Iter >= 0 andalso Iter < 1 bsl 64
        orelse bad("pbkdf2_hmac.c", 85, "Not integer"),
    Iter > 0 orelse bad("pbkdf2_hmac.c", 87, "Must be > 0"),
    is_integer(KeyLen) andalso KeyLen >= 0 andalso KeyLen < 1 bsl 64
        orelse bad("pbkdf2_hmac.c", 90, "Not integer"),
    KeyLen > 0 orelse bad("pbkdf2_hmac.c", 92, "Must be > 0"),
    lists:member(Digest, [sha, sha224, sha256, sha384, sha512])
        orelse pbkdf2_digest_error(Digest),
    is_binary(Pass) orelse bad("pbkdf2_hmac.c", 43, "Not binary"),
    byte_size(Pass) =< 16#7fffffff orelse bad("pbkdf2_hmac.c", 45, "Must be <= INT_MAX"),
    is_binary(Salt) orelse bad("pbkdf2_hmac.c", 48, "Not binary"),
    byte_size(Salt) =< 16#7fffffff orelse bad("pbkdf2_hmac.c", 50, "Must be <= INT_MAX"),
    Iter =< 16#7fffffff orelse bad("pbkdf2_hmac.c", 56, "Must be <= INT_MAX"),
    KeyLen =< 16#7fffffff orelse bad("pbkdf2_hmac.c", 61, "Must be <= INT_MAX"),
    native(pbkdf2, [Digest, Pass, Salt, Iter, KeyLen]).

pbkdf2_digest_error(md5) -> bad("pbkdf2_hmac.c", 40, "Not eligible digest type");
pbkdf2_digest_error(D) when is_atom(D) -> bad("pbkdf2_hmac.c", 36, "Bad digest type");
pbkdf2_digest_error(_) -> bad("pbkdf2_hmac.c", 36, "Bad digest type").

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

%% OTP returns the empty binary for a zero result, where
%% binary:encode_unsigned/1 gives <<0>>.
mod_pow(N, P, M) ->
    case {as_integer(N), as_integer(P), as_integer(M)} of
        {_, _, 0} -> erlang:error(badarg);
        {A, E, Mod} when A >= 0, E >= 0, Mod > 0 ->
            case pow_mod(A rem Mod, E, Mod, 1) of
                0 -> <<>>;
                R -> binary:encode_unsigned(R)
            end;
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
                aes_256_cfb128, aes_192_cfb128, aes_128_cfb128, aes_cfb128,
                aes_256_ecb, aes_192_ecb, aes_128_ecb,
                aes_256_gcm, aes_192_gcm, aes_128_gcm,
                chacha20_poly1305, aes_cbc, aes_ecb, aes_ctr, aes_gcm]},
     {kems, []},
     {public_keys, [rsa, ecdsa, ecdh, eddsa, eddh]},
     {macs, [hmac]},
     {curves, [secp256r1, prime256v1, secp384r1, secp521r1, ed25519, x25519]},
     {rsa_opts, [rsa_pkcs1_pss_padding, rsa_pss_saltlen,
                 rsa_pkcs1_padding]}].

%% ---------------------------------------------------------------------
%% One-shot ciphers

%% With no IV argument a cipher that takes one gets the empty IV, which the
%% size check rejects; only ECB runs without one.
crypto_one_time(Cipher, Key, Data, FlagOrOptions) ->
    one_time(Cipher, Key, <<>>, Data, FlagOrOptions).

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

block_cipher(aes_128_cfb128) -> {cfb, 16};
block_cipher(aes_192_cfb128) -> {cfb, 24};
block_cipher(aes_256_cfb128) -> {cfb, 32};
block_cipher(aes_cfb128) -> {cfb, any};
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
block_cipher(_) -> bad("api_ng.c", 244, "Unknown cipher").

check_key_size(any, _Key) -> ok;
check_key_size(Size, Key) when byte_size(Key) =:= Size -> ok;
check_key_size(_, _) -> bad("api_ng.c", 246, "Bad key size").

%% The boolean form leaves the padding at `default`, which keeps whole blocks
%% only; an explicit `none` is strict. The option errors are OTP's.
cipher_options(Flag) when is_boolean(Flag) -> {Flag, default};
cipher_options(Opts) when is_list(Opts) ->
    cipher_options(Opts, undefined, undefined);
cipher_options(_) ->
    bad("api_ng.c", 122, "Options are not a boolean or a proper list").

cipher_options([], Encrypt, Padding) ->
    {case Encrypt of undefined -> true; _ -> Encrypt end,
     case Padding of undefined -> default; _ -> Padding end};
cipher_options([{encrypt, Value} | Rest], Encrypt, Padding) ->
    Encrypt =:= undefined orelse
        bad("api_ng.c", 146, "'encrypt' option is present more than once!"),
    is_boolean(Value) orelse bad("api_ng.c", 154, "The 'encrypt' option must be a boolean!"),
    cipher_options(Rest, Value, Padding);
cipher_options([{padding, Value} | Rest], Encrypt, Padding) ->
    Padding =:= undefined orelse
        bad("api_ng.c", 160, "'padding' option is present more than once!"),
    cipher_options(Rest, Encrypt, padding_value(Value));
cipher_options([{Tag, _} | _], _, _) when is_atom(Tag) ->
    bad("api_ng.c", 176, "Bad tag in option: " ++ atom_to_list(Tag));
cipher_options([{_, _} | _], _, _) ->
    bad("api_ng.c", 176, "Bad tag in option");
cipher_options([_ | _], _, _) ->
    bad("api_ng.c", 141, "Options must be a property list!");
cipher_options(_, _, _) ->
    bad("api_ng.c", 122, "Options are not a boolean or a proper list").

padding_value(none) -> none;
padding_value(pkcs_padding) -> pkcs7;
padding_value(zero) -> zero;
padding_value(random) -> erlang:error(notsup);
padding_value(_) -> bad("api_ng.c", 170, "Bad 'padding' option value").

%% ---------------------------------------------------------------------
%% AEAD

%% /6 has the single clause OTP 29.1.3 has, so any other flag is a
%% function_clause. The cipher is resolved by aead_tag_len/1 before the NIF
%% runs, so an unknown name fails there with OTP's two-element error.
crypto_one_time_aead(Cipher, Key, IV, InText, AAD, true) ->
    aead_alias_key(Cipher, Key),
    aead_tag_len(Cipher),
    aead(Cipher, Key, IV, InText, AAD, 16, true).

%% /7 checks, in the NIF's order: the flag, the cipher atom, each iodata
%% argument, then the tag or tag length; the cipher and key size follow.
crypto_one_time_aead(Cipher, Key, IV, InText, AAD, TagOrLength, Flag) ->
    aead_alias_key(Cipher, Key),
    aead(Cipher, Key, IV, InText, AAD, TagOrLength, Flag).

aead_alias_key(aes_gcm, Key) -> iolist_size(Key);
aead_alias_key(_, _) -> ok.

aead_tag_len(Cipher) when Cipher =:= aes_gcm; Cipher =:= aes_128_gcm;
                          Cipher =:= aes_192_gcm; Cipher =:= aes_256_gcm;
                          Cipher =:= chacha20_poly1305 -> 16;
aead_tag_len(Cipher) when Cipher =:= aes_ccm; Cipher =:= aes_128_ccm;
                          Cipher =:= aes_192_ccm; Cipher =:= aes_256_ccm -> erlang:error(notsup);
aead_tag_len(_) -> erlang:error({badarg, "Not an AEAD cipher"}).

aead(Cipher, Key, IV, InText, AAD, TagOrLength, Flag) ->
    is_boolean(Flag) orelse bad("aead.c", 180, "Bad enc flag"),
    is_atom(Cipher) orelse bad("aead.c", 187, "non-atom cipher type"),
    K = aead_iodata(Key, 189, "non-binary key"),
    V = aead_iodata(IV, 191, "non-binary iv"),
    T = aead_iodata(InText, 193, "non-binary text"),
    A = aead_iodata(AAD, 197, "non-binary AAD"),
    {TagLength, Tag} =
        case Flag of
            true when is_integer(TagOrLength), TagOrLength >= 0, TagOrLength < 1 bsl 32 ->
                {TagOrLength, <<>>};
            true -> bad("aead.c", 201, "Bad Tag length");
            false -> {0, aead_iodata(TagOrLength, 205, "non-binary Tag")}
        end,
    (TagLength =< 16#7fffffff andalso byte_size(Tag) =< 16#7fffffff andalso byte_size(K) =< 16#7fffffff
     andalso byte_size(V) =< 16#7fffffff andalso byte_size(T) =< 16#7fffffff
     andalso byte_size(A) =< 16#7fffffff) orelse bad("aead.c", 215, "binary too long"),
    {Native, KeyBytes} = aead_cipher(Cipher, byte_size(K)),
    KeyBytes =:= any orelse byte_size(K) =:= KeyBytes
        orelse bad("aead.c", 218, "Unknown cipher or invalid key size"),
    case native(aead, [Native, K, V, T, A, TagLength, Flag, Tag]) of
        [Out, Mac] -> {Out, Mac};
        Other -> Other
    end.

aead_iodata(Data, Line, Desc) ->
    try erlang:iolist_to_binary(Data)
    catch error:badarg -> bad("aead.c", Line, Desc)
    end.

aead_cipher(aes_128_gcm, _) -> {aes_gcm, 16};
aead_cipher(aes_192_gcm, _) -> {aes_gcm, 24};
aead_cipher(aes_256_gcm, _) -> {aes_gcm, 32};
aead_cipher(aes_gcm, 16) -> {aes_gcm, 16};
aead_cipher(aes_gcm, 24) -> {aes_gcm, 24};
aead_cipher(aes_gcm, 32) -> {aes_gcm, 32};
aead_cipher(chacha20_poly1305, _) -> {chacha20_poly1305, 32};
aead_cipher(Cipher, Size) ->
    case aead_ccm(Cipher, Size) of
        true -> erlang:error(notsup);
        false ->
            case non_aead(Cipher, Size) of
                true -> bad("aead.c", 222, "Not aead cipher");
                false -> bad("aead.c", 218, "Unknown cipher or invalid key size")
            end
    end.

aead_ccm(aes_128_ccm, _) -> true;
aead_ccm(aes_192_ccm, _) -> true;
aead_ccm(aes_256_ccm, _) -> true;
aead_ccm(aes_ccm, Size) -> lists:member(Size, [16, 24, 32]);
aead_ccm(_, _) -> false.

%% Block ciphers the NIF knows by name: it finds them and then refuses them
%% as not AEAD, a different error from an unknown name or a wrong key size.
non_aead(Cipher, Size) when Cipher =:= aes_cbc; Cipher =:= aes_ctr; Cipher =:= aes_ecb;
                            Cipher =:= aes_cfb128 -> lists:member(Size, [16, 24, 32]);
non_aead(Cipher, _) ->
    lists:member(Cipher, [aes_128_cbc, aes_192_cbc, aes_256_cbc, aes_128_ctr, aes_192_ctr,
                          aes_256_ctr, aes_128_ecb, aes_192_ecb, aes_256_ecb,
                          aes_128_cfb128, aes_192_cfb128, aes_256_cfb128]).

%% ---------------------------------------------------------------------
%% Streaming ciphers. The state is an opaque native resource that owns the key,
%% the chaining block and the buffered bytes; Erlang code only passes it back
%% to crypto_update/2, and a failed update leaves it as it was.

crypto_init(Cipher, Key, IV, FlagOrOptions) ->
    {Mode, KeyBytes} = block_cipher(Cipher),
    K = bin(Key),
    check_key_size(KeyBytes, K),
    {Encrypt, Padding} = cipher_options(FlagOrOptions),
    Mode =/= cfb orelse erlang:error(notsup),
    lists:member(Padding, [none, default]) orelse erlang:error(notsup),
    V = case Mode of
            ecb -> <<0:128>>;
            _ -> bin(IV)
        end,
    byte_size(V) =:= 16 orelse bad("api_ng.c", 309, "Bad iv size"),
    crypto:nera_state_new(Mode, K, V, Encrypt).

crypto_update(State, Data) ->
    case crypto:nera_state_update(State, Data) of
        bad_state -> bad("api_ng.c", 729, "Bad State");
        bad_data -> bad("api_ng.c", 745, "expected binary");
        {nera_fail, Desc} -> native_error(cipher, binary_to_list(Desc));
        Out -> Out
    end.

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
generate_key(ecdh, Curve, Private) when Curve =:= ed25519; Curve =:= ed448 ->
    _ = Private,
    bad("ec.c", 391, "Couldn't get Curve definition");
generate_key(ecdh, Curve, Private) -> ec_key(Curve, Private);
generate_key(eddsa, ed25519, Private) -> ec_key(ed25519, Private);
generate_key(eddh, x25519, Private) -> ec_key(x25519, Private);
generate_key(Type, Curve, _Private)
  when Type =:= eddsa, Curve =:= ed448; Type =:= eddh, Curve =:= x448 ->
    erlang:error(notsup);
%% Finite-field Diffie-Hellman over mod_pow: the secret exponent is random
%% below P - 1 unless given, and the public value is G^X mod P.
generate_key(dh, [P, G | Rest], Private) when Rest =:= []; length(Rest) =:= 1 ->
    Prime = as_integer(P),
    Secret = case Private of
                 undefined -> dh_secret(Prime);
                 _ -> as_integer(Private)
             end,
    {mod_pow(G, Secret, Prime), unsigned_bin(Secret)};
generate_key(Type, _Params, _Private) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
generate_key(Type, _, _) when Type =/= rsa, Type =/= ecdh, Type =/= eddsa, Type =/= eddh ->
    erlang:error(badarg).

dh_secret(Prime) ->
    Bytes = (bit_size_of(Prime) + 7) div 8,
    Secret = bytes_to_integer(crypto:strong_rand_bytes(Bytes)) rem (Prime - 2) + 1,
    Secret.

unsigned_bin(0) -> <<>>;
unsigned_bin(N) -> binary:encode_unsigned(N).

ec_key(Curve, undefined) ->
    [Pub, Priv] = native(generate, [curve_name(Curve)]),
    {Pub, Priv};
%% Raw Ed25519 and X25519 seeds are binaries or integers, which OTP converts
%% first (unsigned bytes, or two's-complement bytes for a negative integer); any other term fails at evp.c 271 and a wrong length at 273. Only the
%% NIST curves pad short scalars.
ec_key(Curve, Private) when (Curve =:= ed25519 orelse Curve =:= x25519), is_integer(Private) ->
    ec_key(Curve, int_to_bin(Private));
ec_key(Curve, Private) when (Curve =:= ed25519 orelse Curve =:= x25519), not is_binary(Private) ->
    erlang:error({error, {"evp.c", 271}, "Can't get max size"});
ec_key(Curve, Private) ->
    Name = curve_name(Curve),
    [Pub, Priv] = native(from_private, [Name, ec_private(Name, Private, {"ec.c", 293, "Bad private key"})]),
    {Pub, Priv}.

%% OTP's crypto:int_to_bin/1: minimal big-endian bytes, signed when negative.
int_to_bin(X) when X < 0 -> int_to_bin_neg(X, []);
int_to_bin(X) -> int_to_bin_pos(X, []).

int_to_bin_pos(0, Ds = [_ | _]) -> list_to_binary(Ds);
int_to_bin_pos(X, Ds) -> int_to_bin_pos(X bsr 8, [X band 255 | Ds]).

int_to_bin_neg(-1, Ds = [MSB | _]) when MSB >= 16#80 -> list_to_binary(Ds);
int_to_bin_neg(X, Ds) -> int_to_bin_neg(X bsr 8, [X band 255 | Ds]).

%% A private key arrives as a binary or an integer. Integers and short binaries
%% of the NIST curves are left-padded to the curve's scalar size.
ec_private(Curve, Key, Where) ->
    Bin = private_bin(Key, Where),
    case scalar_size(Curve) of
        Size when byte_size(Bin) < Size -> <<0:((Size - byte_size(Bin)) * 8), Bin/binary>>;
        _ -> Bin
    end.

scalar_size(secp256r1) -> 32;
scalar_size(secp384r1) -> 48;
scalar_size(secp521r1) -> 66;
scalar_size(_) -> 0.

curve_name(prime256v1) -> secp256r1;
curve_name(Curve) when is_atom(Curve) -> Curve;
curve_name(_) -> bad("ec.c", 391, "Couldn't get Curve definition").

-define(DH_PEER, {"ecdh.c", 57, "Bad peer public key; binary expected"}).
-define(DH_PRIVATE, {"ecdh.c", 92, "Bad peer public key; binary expected"}).
%% eddh reports key-form errors from evp.c. Line 170 (peer) is read from OTP
%% 29.1.3; line 157 (private) is taken from its source and not yet observed.
-define(EDDH_PEER, {"evp.c", 170, "Binary expected"}).
-define(EDDH_PRIVATE, {"evp.c", 157, "Binary expected"}).

compute_key(ecdh, OthersPublic, MyPrivate, x25519) ->
    compute_key(eddh, OthersPublic, MyPrivate, x25519);
compute_key(ecdh, OthersPublic, MyPrivate, x448) ->
    compute_key(eddh, OthersPublic, MyPrivate, x448);
%% OTP checks the peer's type (ecdh.c 57), then resolves the curve, then imports
%% the peer and only then looks at the private term.
compute_key(ecdh, OthersPublic, MyPrivate, Curve) ->
    Peer = dh_public(OthersPublic),
    Name = curve_name(Curve),
    case Name of
        _ when Name =:= secp256r1; Name =:= secp384r1; Name =:= secp521r1 ->
            nist_agreement(Name, Peer, MyPrivate);
        _ -> erlang:error({error, {"ec.c", 84}, "Bad curve def. Expect 5-tuple."})
    end;
%% OTP's x25519 agreement (evp.c) checks the private key before the peer.
compute_key(eddh, OthersPublic, MyPrivate, x25519) ->
    Private = private_bin(MyPrivate, ?EDDH_PRIVATE),
    byte_size(Private) =:= 32 orelse bad("evp.c", 160, "Not a valid raw private key"),
    Peer = public_bin(OthersPublic, ?EDDH_PEER),
    byte_size(Peer) =:= 32 orelse bad("evp.c", 173, "Not a raw public peer key"),
    try native(dh, [x25519, Peer, Private])
    catch error:{error, {"ecdh.c", _}, _} ->
        erlang:error({error, {"evp.c", 189}, "Can't EVP_PKEY_derive"})
    end;
compute_key(eddh, _, _, x448) ->
    erlang:error(notsup);
compute_key(eddh, _, _, _) ->
    erlang:error(function_clause);
compute_key(dh, OthersPublic, MyPrivate, [P, _G | _]) ->
    mod_pow(OthersPublic, MyPrivate, P);
compute_key(Type, _, _, _) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
compute_key(_, _, _, _) ->
    erlang:error(badarg).

%% OTP imports the peer (ecdh.c 74-80) before it checks the private term (91-92),
%% so a bad private term is reported only once the peer has imported.
nist_agreement(Name, Peer, MyPrivate) ->
    try ec_private(Name, MyPrivate, ?DH_PRIVATE) of
        Private -> native(dh, [Name, Peer, Private])
    catch error:Refused ->
        true = native(dh_peer, [Name, Peer]),
        erlang:error(Refused)
    end.

%% ---------------------------------------------------------------------
%% Signatures

sign(Algorithm, DigestType, Msg, Key) -> sign(Algorithm, DigestType, Msg, Key, []).

sign(_Algorithm, _DigestType, {digest, _}, _Key, _Options) ->
    erlang:error(notsup);
sign(ecdsa, DigestType, Msg, [Private, Curve], Options) ->
    no_options(Options),
    Name = curve_name(Curve),
    native(ecdsa_sign, [DigestType, Name, bin(Msg), ec_private(Name, Private, {"pkey.c", 511, "Couldn't get ECDSA private key"})]);
sign(eddsa, none, Msg, [Private, ed25519], Options) ->
    no_options(Options),
    native(eddsa_sign, [bin(Msg), private_bin(Private, {"pkey.c", 520, "Couldn't get EDDSA private key"})]);
sign(eddsa, _, _Msg, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
sign(rsa, DigestType, Msg, Key, Options) when length(Key) =:= 8 ->
    [E, N, D, P, Q, DP, DQ, QI] = [key_bin(X) || X <- Key],
    {Padding, Salt} = rsa_options(Options, DigestType),
    native(rsa_sign, [Padding, DigestType, Salt, bin(Msg), E, N, D, P, Q, DP, DQ, QI]);
sign(rsa, _, _, _, _) ->
    erlang:error(notsup);
sign(_, _, _, _, _) ->
    erlang:error(badarg).

verify(Algorithm, DigestType, Msg, Signature, Key) ->
    verify(Algorithm, DigestType, Msg, Signature, Key, []).

verify(_Algorithm, _DigestType, {digest, _}, _Sig, _Key, _Options) ->
    erlang:error(notsup);
verify(ecdsa, DigestType, Msg, Signature, [Public, Curve], Options) ->
    no_options(Options),
    native(ecdsa_verify, [DigestType, curve_name(Curve), bin(Msg), bin(Signature),
                             public_bin(Public, {"pkey.c", 703, "Couldn't get ECDSA public key"})]);
verify(eddsa, none, Msg, Signature, [Public, ed25519], Options) ->
    no_options(Options),
    native(eddsa_verify, [bin(Msg), bin(Signature),
                              public_bin(Public, {"pkey.c", 712, "Couldn't get EDDSA public key"})]);
verify(eddsa, _, _Msg, _Sig, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
verify(rsa, DigestType, Msg, Signature, [E, N], Options) ->
    {Padding, Salt} = rsa_options(Options, DigestType),
    native(rsa_verify, [Padding, DigestType, Salt, bin(Msg), bin(Signature),
                        key_bin(E), key_bin(N)]);
verify(_, _, _, _, _, _) ->
    erlang:error(badarg).

%% ---------------------------------------------------------------------
%% RSA encryption. Padding is an atom or OTP's option list. PKCS#1 v1.5 and
%% OAEP with one digest for the label hash and the mask function go through
%% the backend; no padding, SSLv23 padding and a separate MGF1 digest are
%% notsup. private_encrypt/4 would need a raw private-key operation the
%% backend does not offer, so it is notsup too; public_decrypt/4 (a public
%% operation) strips the type 1 padding itself.

public_encrypt(rsa, Plain, [E, N], Padding) ->
    {Pad, Md, Label} = rsa_encrypt_options(Padding),
    native(rsa_encrypt, [Pad, Md, Label, key_bin(E), key_bin(N), bin(Plain)]);
public_encrypt(_, _, _, _) ->
    erlang:error(badarg).

private_decrypt(rsa, Cipher, Key, Padding) when length(Key) =:= 8 ->
    {Pad, Md, Label} = rsa_encrypt_options(Padding),
    [E, N, D, P, Q, DP, DQ, QI] = [key_bin(X) || X <- Key],
    native(rsa_decrypt, [Pad, Md, Label, E, N, D, P, Q, DP, DQ, QI, bin(Cipher)]);
private_decrypt(rsa, _, _, _) ->
    erlang:error(notsup);
private_decrypt(_, _, _, _) ->
    erlang:error(badarg).

private_encrypt(rsa, _Plain, _Key, _Padding) ->
    erlang:error(notsup);
private_encrypt(_, _, _, _) ->
    erlang:error(badarg).

public_decrypt(rsa, Cipher, [E, N], Padding) ->
    case rsa_encrypt_options(Padding) of
        {pkcs1, _, _} -> ok;
        _ -> erlang:error(notsup)
    end,
    Size = byte_size(key_bin(N)),
    C = bin(Cipher),
    Size =:= byte_size(C) orelse bad("pkey.c", 1021, "Cipher operation failed"),
    Padded = mod_pow(C, key_bin(E), key_bin(N)),
    Block = <<0:((Size - byte_size(Padded)) * 8), Padded/binary>>,
    case Block of
        <<0, 1, Rest/binary>> -> strip_type1(Rest);
        _ -> bad("pkey.c", 1021, "Cipher operation failed")
    end;
public_decrypt(_, _, _, _) ->
    erlang:error(badarg).

strip_type1(<<16#ff, Rest/binary>>) -> strip_type1(Rest);
strip_type1(<<0, Data/binary>>) -> Data;
strip_type1(_) -> bad("pkey.c", 1021, "Cipher operation failed").

rsa_encrypt_options(Padding) when is_atom(Padding) ->
    rsa_encrypt_options([{rsa_padding, Padding}]);
rsa_encrypt_options(Options) when is_list(Options) ->
    Padding = proplists:get_value(rsa_padding, Options, rsa_pkcs1_padding),
    Md = proplists:get_value(rsa_oaep_md, Options, sha),
    Mgf = proplists:get_value(rsa_mgf1_md, Options, Md),
    Label = proplists:get_value(rsa_oaep_label, Options, <<>>),
    Mgf =:= Md orelse erlang:error(notsup),
    case Padding of
        rsa_pkcs1_padding -> {pkcs1, Md, <<>>};
        rsa_pkcs1_oaep_padding -> {oaep, Md, bin(Label)};
        P when P =:= rsa_no_padding; P =:= rsa_sslv23_padding; P =:= rsa_x931_padding ->
            erlang:error(notsup);
        _ -> bad("pkey.c", 1015, "Bad value in option rsa_padding")
    end;
rsa_encrypt_options(_) ->
    erlang:error(badarg).

ec_curves() -> [secp256r1, secp384r1, secp521r1].

%% RSA components are integers or binaries; iodata is not a key form. The EC
%% helpers raise the description OTP gives for the failing key, with the C line
%% of the release the tests were compared with.
key_bin(Key) when is_binary(Key) -> Key;
key_bin(Key) when is_integer(Key), Key >= 0 -> binary:encode_unsigned(Key);
key_bin(_) -> erlang:error(badarg).

%% EC keys are non-negative integers or binaries, never iodata.
private_bin(Key, _Where) when is_binary(Key) -> Key;
private_bin(Key, _Where) when is_integer(Key), Key >= 0 -> binary:encode_unsigned(Key);
private_bin(_, {File, Line, Desc}) -> bad(File, Line, Desc).

public_bin(Key, _Where) when is_binary(Key) -> Key;
public_bin(Key, _Where) when is_integer(Key), Key >= 0 -> binary:encode_unsigned(Key);
public_bin(_, {File, Line, Desc}) -> bad(File, Line, Desc).

dh_public(Key) -> public_bin(Key, ?DH_PEER).

no_options([]) -> ok;
no_options(_) -> bad("pkey.c", 417, "Only RSA supports Options").

%% Options as OTP reads them. For PSS a salt length of -1 is the digest length
%% and a length of 0 or more is used as given. OTP's default and -2 pick or
%% detect the length, which aws-lc-rs cannot do, so those raise notsup rather
%% than guess. The MGF1 digest must be the signing digest, the only one
%% aws-lc-rs offers.
rsa_options(Options, Digest) when is_list(Options) ->
    {Padding, Salt, Mgf} = rsa_options(Options, pkcs1, -2, Digest),
    Mgf =:= Digest orelse erlang:error(notsup),
    case {Padding, Salt} of
        {pss, -2} -> erlang:error(notsup);
        _ -> {Padding, Salt}
    end;
rsa_options(_, _) ->
    bad("pkey.c", 400, "Expected a list").

rsa_options([], Padding, Salt, Mgf) -> {Padding, Salt, Mgf};
rsa_options([{rsa_padding, rsa_pkcs1_padding} | Rest], _, Salt, Mgf) ->
    rsa_options(Rest, pkcs1, Salt, Mgf);
rsa_options([{rsa_padding, rsa_pkcs1_pss_padding} | Rest], _, Salt, Mgf) ->
    rsa_options(Rest, pss, Salt, Mgf);
rsa_options([{rsa_padding, P} | _], _, _, _)
  when P =:= rsa_x931_padding; P =:= rsa_no_padding; P =:= rsa_pkcs1_oaep_padding;
       P =:= rsa_sslv23_padding ->
    erlang:error(notsup);
rsa_options([{rsa_padding, _} | _], _, _, _) ->
    bad("pkey.c", 457, "Bad value in option rsa_padding");
rsa_options([{rsa_pss_saltlen, L} | Rest], Padding, _, Mgf) when is_integer(L), L >= -2 ->
    rsa_options(Rest, Padding, L, Mgf);
rsa_options([{rsa_pss_saltlen, _} | _], _, _, _) ->
    bad("pkey.c", 463, "Bad value in option rsa_pss_saltlen");
rsa_options([{rsa_mgf1_md, Md} | Rest], Padding, Salt, _) when is_atom(Md) ->
    rsa_options(Rest, Padding, Salt, Md);
rsa_options([_ | _], _, _, _) ->
    bad("pkey.c", 466, "Bad option").
