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
native_error(pbkdf2, _Desc) ->
    erlang:error({error, {"pbkdf2_hmac.c", 54}, "Can't allocate binary"});
native_error(Op, Desc) when Op =:= cipher ->
    case Desc of
        "Bad key size" -> bad("api_ng.c", 244, Desc);
        "Bad iv size" -> bad("api_ng.c", 307, Desc);
        "Padding 'none' but unfilled last block" -> erlang:error({error, {"api_ng.c", 606}, Desc});
        "Can't finalize" -> erlang:error({error, {"api_ng.c", 634}, Desc});
        _ -> erlang:error({error, {"api_ng.c", 400}, Desc})
    end;
native_error(Op, "Can't EVP_PKEY_new_raw_private_key" = Desc)
  when Op =:= from_private; Op =:= eddsa_sign ->
    erlang:error({error, {"evp.c", 151}, Desc});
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
    binary:part(Mac, 0, min(MacLength, byte_size(Mac))).

pbkdf2_hmac(Digest, Pass, Salt, Iter, KeyLen) ->
    lists:member(Digest, [sha, sha224, sha256, sha384, sha512])
        orelse pbkdf2_digest_error(Digest),
    is_binary(Pass) orelse bad("pbkdf2_hmac.c", 41, "Not binary"),
    is_binary(Salt) orelse bad("pbkdf2_hmac.c", 44, "Not binary"),
    is_integer(Iter) andalso Iter >= 0 andalso Iter < 1 bsl 64
        orelse bad("pbkdf2_hmac.c", 75, "Not integer"),
    is_integer(KeyLen) andalso KeyLen >= 0 andalso KeyLen < 1 bsl 64
        orelse bad("pbkdf2_hmac.c", 80, "Not integer"),
    Iter > 0 orelse bad("pbkdf2_hmac.c", 77, "Must be > 0"),
    KeyLen > 0 orelse bad("pbkdf2_hmac.c", 82, "Must be > 0"),
    native(pbkdf2, [Digest, Pass, Salt, Iter, KeyLen]).

pbkdf2_digest_error(md5) -> bad("pbkdf2_hmac.c", 38, "Not eligible digest type");
pbkdf2_digest_error(D) when is_atom(D) -> bad("pbkdf2_hmac.c", 34, "Bad digest type");
pbkdf2_digest_error(_) -> bad("pbkdf2_hmac.c", 34, "Bad digest type").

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
block_cipher(_) -> bad("api_ng.c", 242, "Unknown cipher").

check_key_size(any, _Key) -> ok;
check_key_size(Size, Key) when byte_size(Key) =:= Size -> ok;
check_key_size(_, _) -> bad("api_ng.c", 244, "Bad key size").

%% The boolean form leaves the padding at `default`, which keeps whole blocks
%% only; an explicit `none` is strict. The option errors are OTP's.
cipher_options(Flag) when is_boolean(Flag) -> {Flag, default};
cipher_options(Opts) when is_list(Opts) ->
    cipher_options(Opts, undefined, undefined);
cipher_options(_) ->
    bad("api_ng.c", 120, "Options are not a boolean or a proper list").

cipher_options([], Encrypt, Padding) ->
    {case Encrypt of undefined -> true; _ -> Encrypt end,
     case Padding of undefined -> default; _ -> Padding end};
cipher_options([{encrypt, Value} | Rest], Encrypt, Padding) ->
    Encrypt =:= undefined orelse
        bad("api_ng.c", 144, "'encrypt' option is present more than once!"),
    is_boolean(Value) orelse bad("api_ng.c", 152, "The 'encrypt' option must be a boolean!"),
    cipher_options(Rest, Value, Padding);
cipher_options([{padding, Value} | Rest], Encrypt, Padding) ->
    Padding =:= undefined orelse
        bad("api_ng.c", 160, "'padding' option is present more than once!"),
    cipher_options(Rest, Encrypt, padding_value(Value));
cipher_options([{Tag, _} | _], _, _) when is_atom(Tag) ->
    bad("api_ng.c", 174, "Bad tag in option: " ++ atom_to_list(Tag));
cipher_options([{_, _} | _], _, _) ->
    bad("api_ng.c", 174, "Bad tag in option");
cipher_options([_ | _], _, _) ->
    bad("api_ng.c", 139, "Options must be a property list!");
cipher_options(_, _, _) ->
    bad("api_ng.c", 120, "Options are not a boolean or a proper list").

padding_value(none) -> none;
padding_value(pkcs_padding) -> pkcs7;
padding_value(zero) -> zero;
padding_value(random) -> erlang:error(notsup);
padding_value(_) -> bad("api_ng.c", 168, "Bad 'padding' option value").

%% ---------------------------------------------------------------------
%% AEAD

crypto_one_time_aead(Cipher, Key, IV, InText, AAD, true) ->
    aead(Cipher, Key, IV, InText, AAD, 16, true, <<>>);
crypto_one_time_aead(_Cipher, _Key, _IV, _InText, _AAD, Flag) when not is_boolean(Flag) ->
    bad("aead.c", 54, "Bad enc flag").

crypto_one_time_aead(Cipher, Key, IV, InText, AAD, TagLength, true)
  when is_integer(TagLength) ->
    aead(Cipher, Key, IV, InText, AAD, TagLength, true, <<>>);
crypto_one_time_aead(Cipher, Key, IV, InText, AAD, Tag, false) ->
    aead(Cipher, Key, IV, InText, AAD, 0, false, bin(Tag));
crypto_one_time_aead(_Cipher, _Key, _IV, _InText, _AAD, _TagOrLength, Flag)
  when not is_boolean(Flag) ->
    bad("aead.c", 54, "Bad enc flag").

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
%% Streaming ciphers. OTP's state is a reference updated in place, and the key
%% never appears in a printed term, so the whole state is one atomics array.
%% Slots: 1 mode (1 ctr, 2 cbc, 3 ecb), 2 encrypt flag, 3 key size, 4-7 key,
%% 8-9 counter (CTR) or chaining block (CBC), 10 buffered byte count, 11-12 the
%% buffered bytes, 13 position in the current CTR block, 14 a tag that marks the
%% array as a crypto state. A call computes its result before it writes any
%% slot, so a failing call leaves the state as it was.

-define(STATE_SLOTS, 14).
-define(STATE_TAG, 16#4E45524143525950).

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
    byte_size(V) =:= 16 orelse bad("api_ng.c", 307, "Bad iv size"),
    <<Hi:64, Lo:64>> = V,
    <<K0:64, K1:64, K2:64, K3:64>> = <<K/binary, 0:((32 - byte_size(K)) * 8)>>,
    State = atomics:new(?STATE_SLOTS, [{signed, false}]),
    Values = [mode_code(Mode), flag_code(Encrypt), byte_size(K), K0, K1, K2, K3,
              Hi, Lo, 0, 0, 0, 0, ?STATE_TAG],
    store(State, 1, Values),
    State.

mode_code(ctr) -> 1;
mode_code(cbc) -> 2;
mode_code(ecb) -> 3.

flag_code(true) -> 1;
flag_code(false) -> 0.

store(_State, _Index, []) -> ok;
store(State, Index, [V | Rest]) ->
    atomics:put(State, Index, V),
    store(State, Index + 1, Rest).

crypto_update(State, Data) ->
    Read = read_state(State),
    D = try erlang:iolist_to_binary(Data)
        catch error:badarg -> bad("api_ng.c", 743, "expected binary")
        end,
    case Read of
        {1, _Enc, Key, Hi, Lo, _Count, _Pending, Offset} -> update_ctr(State, Key, Hi, Lo, Offset, D);
        {Code, Enc, Key, Hi, Lo, Count, Pending, _} -> update_blocks(State, Code, Enc =:= 1, Key, Hi, Lo, Count, Pending, D)
    end.

read_state(State) ->
    try atomics:info(State) of
        #{size := ?STATE_SLOTS} ->
            ?STATE_TAG =:= atomics:get(State, 14) orelse bad_state(),
            KeyLen = atomics:get(State, 3),
            <<Key:KeyLen/binary, _/binary>> =
                <<(atomics:get(State, 4)):64, (atomics:get(State, 5)):64,
                  (atomics:get(State, 6)):64, (atomics:get(State, 7)):64>>,
            {atomics:get(State, 1), atomics:get(State, 2), Key, atomics:get(State, 8),
             atomics:get(State, 9), atomics:get(State, 10),
             <<(atomics:get(State, 11)):64, (atomics:get(State, 12)):64>>,
             atomics:get(State, 13)};
        _ -> bad_state()
    catch
        _:_ -> bad_state()
    end.

bad_state() -> bad("api_ng.c", 727, "Bad State").

update_ctr(State, Key, Hi, Lo, Offset, D) ->
    Out = native(cipher, [ctr, Key, <<Hi:64, Lo:64>>, <<0:(Offset * 8), D/binary>>,
                          true, none]),
    Total = Offset + byte_size(D),
    Counter = (((Hi bsl 64) bor Lo) + Total div 16) band ((1 bsl 128) - 1),
    atomics:put(State, 8, Counter bsr 64),
    atomics:put(State, 9, Counter band 16#FFFFFFFFFFFFFFFF),
    atomics:put(State, 13, Total rem 16),
    binary:part(Out, Offset, byte_size(D)).

update_blocks(State, Code, Encrypt, Key, Hi, Lo, Count, PendingBin, D) ->
    Mode = case Code of 2 -> cbc; 3 -> ecb end,
    <<Pending:Count/binary, _/binary>> = PendingBin,
    All = <<Pending/binary, D/binary>>,
    Whole = byte_size(All) div 16 * 16,
    <<Blocks:Whole/binary, Rest/binary>> = All,
    Out = case Blocks of
              <<>> -> <<>>;
              _ -> native(cipher, [Mode, Key, <<Hi:64, Lo:64>>, Blocks, Encrypt, none])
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
            atomics:put(State, 8, CHi),
            atomics:put(State, 9, CLo)
    end,
    <<PHi:64, PLo:64>> = <<Rest/binary, 0:((16 - byte_size(Rest)) * 8)>>,
    atomics:put(State, 10, byte_size(Rest)),
    atomics:put(State, 11, PHi),
    atomics:put(State, 12, PLo),
    Out.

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
    bad("ec.c", 389, "Couldn't get Curve definition");
generate_key(ecdh, Curve, Private) -> ec_key(Curve, Private);
generate_key(eddsa, ed25519, Private) -> ec_key(ed25519, Private);
generate_key(eddh, x25519, Private) -> ec_key(x25519, Private);
generate_key(Type, Curve, _Private)
  when Type =:= eddsa, Curve =:= ed448; Type =:= eddh, Curve =:= x448 ->
    erlang:error(notsup);
generate_key(Type, _Params, _Private) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
generate_key(Type, _, _) when Type =/= rsa, Type =/= ecdh, Type =/= eddsa, Type =/= eddh ->
    erlang:error(badarg).

ec_key(Curve, undefined) ->
    [Pub, Priv] = native(generate, [curve_name(Curve)]),
    {Pub, Priv};
ec_key(Curve, Private) ->
    Name = curve_name(Curve),
    [Pub, Priv] = native(from_private, [Name, ec_private(Name, Private)]),
    {Pub, Priv}.

%% A private key arrives as a binary or an integer. Integers and short binaries
%% of the NIST curves are left-padded to the curve's scalar size.
ec_private(Curve, Key) ->
    Bin = case Key of
              _ when is_integer(Key), Key >= 0 -> binary:encode_unsigned(Key);
              _ when is_integer(Key) -> erlang:error(badarg);
              _ -> bin(Key)
          end,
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
curve_name(_) -> bad("ec.c", 389, "Couldn't get Curve definition").

compute_key(Type, OthersPublic, MyPrivate, Curve) when Type =:= ecdh; Type =:= eddh ->
    Name = curve_name(Curve),
    native(dh, [Name, bin(OthersPublic), ec_private(Name, MyPrivate)]);
compute_key(Type, _, _, _) when Type =:= dh; Type =:= srp ->
    erlang:error(notsup);
compute_key(_, _, _, _) ->
    erlang:error(badarg).

%% ---------------------------------------------------------------------
%% Signatures

sign(Algorithm, DigestType, Msg, Key) -> sign(Algorithm, DigestType, Msg, Key, []).

sign(_Algorithm, _DigestType, {digest, _}, _Key, _Options) ->
    erlang:error(notsup);
sign(ecdsa, DigestType, Msg, [Private, Curve], Options) ->
    no_options(Options),
    Name = curve_name(Curve),
    native(ecdsa_sign, [DigestType, Name, bin(Msg), ec_private(Name, Private)]);
sign(eddsa, none, Msg, [Private, ed25519], Options) ->
    no_options(Options),
    native(eddsa_sign, [bin(Msg), bin(Private)]);
sign(eddsa, _, _Msg, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
sign(rsa, DigestType, Msg, Key, Options) when length(Key) =:= 8 ->
    [E, N, D, P, Q, DP, DQ, QI] = [integer_bytes(X) || X <- Key],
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
    native(ecdsa_verify, [DigestType, curve_name(Curve), bin(Msg), bin(Signature), bin(Public)]);
verify(eddsa, none, Msg, Signature, [Public, ed25519], Options) ->
    no_options(Options),
    native(eddsa_verify, [bin(Msg), bin(Signature), bin(Public)]);
verify(eddsa, _, _Msg, _Sig, [_, Curve], _Options) when Curve =/= ed25519 ->
    erlang:error(notsup);
verify(rsa, DigestType, Msg, Signature, [E, N], Options) ->
    {Padding, Salt} = rsa_options(Options, DigestType),
    native(rsa_verify, [Padding, DigestType, Salt, bin(Msg), bin(Signature),
                        integer_bytes(E), integer_bytes(N)]);
verify(_, _, _, _, _, _) ->
    erlang:error(badarg).

no_options([]) -> ok;
no_options(_) -> bad("pkey.c", 271, "Only RSA supports Options").

integer_bytes(X) when is_integer(X) -> binary:encode_unsigned(X);
integer_bytes(X) when is_binary(X) -> X;
integer_bytes(_) -> erlang:error(badarg).

%% Options as OTP reads them. A salt length of -1 is the digest length and -2
%% lets the verifier detect it; aws-lc-rs cannot detect, so a verification with
%% -2 or no setting tries the digest length and the maximum. The MGF1 digest
%% must be the signing digest, the only one aws-lc-rs offers.
rsa_options(Options, Digest) when is_list(Options) ->
    {Padding, Salt, Mgf} = rsa_options(Options, pkcs1, -2, Digest),
    Mgf =:= Digest orelse erlang:error(notsup),
    {Padding, Salt};
rsa_options(_, _) ->
    bad("pkey.c", 254, "Expected a list").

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
    bad("pkey.c", 310, "Bad value in option rsa_padding");
rsa_options([{rsa_pss_saltlen, L} | Rest], Padding, _, Mgf) when is_integer(L), L >= -2 ->
    rsa_options(Rest, Padding, L, Mgf);
rsa_options([{rsa_pss_saltlen, _} | _], _, _, _) ->
    bad("pkey.c", 316, "Bad value in option rsa_pss_saltlen");
rsa_options([{rsa_mgf1_md, Md} | Rest], Padding, Salt, _) when is_atom(Md) ->
    rsa_options(Rest, Padding, Salt, Md);
rsa_options([_ | _], _, _, _) ->
    bad("pkey.c", 319, "Bad option").
