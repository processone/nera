%% Project-owned JSON decoder with the results, callbacks and error reasons of
%% OTP's json:decode/1,3. No OTP implementation is vendored. The encoder
%% returns iodata and takes the same Encoder callback as OTP.
%%
%% Nesting lives in an explicit stack, so input depth never grows the call
%% stack.
-module(json).
-export([decode/1, decode/3]).
-export([encode/1, encode/2, encode_value/2, encode_atom/2, encode_list/2,
         encode_key_value_list/2]).

-record(decoders, {
    array_start = fun(_) -> [] end,
    array_push = fun(Value, Acc) -> [Value | Acc] end,
    array_finish = fun(Acc, Outer) -> {lists:reverse(Acc), Outer} end,
    object_start = fun(_) -> [] end,
    object_push = fun(Key, Value, Acc) -> [{Key, Value} | Acc] end,
    %% The members arrive newest first, so the first of a repeated key wins.
    object_finish = fun(Acc, Outer) -> {nera_internal:json_object_map(Acc), Outer} end,
    float = fun erlang:binary_to_float/1,
    integer = fun erlang:binary_to_integer/1,
    string = fun(String) -> String end,
    null = null
}).

-define(IS_WS(C), (C =:= $\s orelse C =:= $\t orelse C =:= $\n orelse C =:= $\r)).
-define(IS_DIGIT(C), (C >= $0 andalso C =< $9)).

decode(Binary) when is_binary(Binary) ->
    case value(Binary, ok, [], #decoders{}) of
        {Value, _, <<>>} -> Value;
        {_, _, <<C, _/binary>>} -> error({invalid_byte, C})
    end.

decode(Binary, Acc, Decoders) when is_binary(Binary) ->
    value(Binary, Acc, [], maps:fold(fun decoder/3, #decoders{}, Decoders)).

decoder(array_start, F, D) when is_function(F, 1) -> D#decoders{array_start = F};
decoder(array_push, F, D) when is_function(F, 2) -> D#decoders{array_push = F};
decoder(array_finish, F, D) when is_function(F, 2) -> D#decoders{array_finish = F};
decoder(object_start, F, D) when is_function(F, 1) -> D#decoders{object_start = F};
decoder(object_push, F, D) when is_function(F, 3) -> D#decoders{object_push = F};
decoder(object_finish, F, D) when is_function(F, 2) -> D#decoders{object_finish = F};
decoder(float, F, D) when is_function(F, 1) -> D#decoders{float = F};
decoder(integer, F, D) when is_function(F, 1) -> D#decoders{integer = F};
decoder(string, F, D) when is_function(F, 1) -> D#decoders{string = F};
decoder(null, Null, D) -> D#decoders{null = Null}.

value(<<C, Rest/binary>>, Acc, Stack, D) when ?IS_WS(C) ->
    value(Rest, Acc, Stack, D);
value(<<$", Rest/binary>>, Acc, Stack, D) ->
    chars(Rest, Rest, 0, <<>>, Acc, Stack, D);
value(<<$[, Rest/binary>>, Acc, Stack, D) ->
    array(Rest, Acc, Stack, D);
value(<<${, Rest/binary>>, Acc, Stack, D) ->
    object(Rest, Acc, Stack, D);
value(<<"true", Rest/binary>>, Acc, Stack, D) ->
    next(Rest, true, Acc, Stack, D);
value(<<"false", Rest/binary>>, Acc, Stack, D) ->
    next(Rest, false, Acc, Stack, D);
value(<<"null", Rest/binary>>, Acc, Stack, D) ->
    next(Rest, D#decoders.null, Acc, Stack, D);
value(<<$t, Rest/binary>>, _, _, _) ->
    unexpected(Rest, 3);
value(<<$f, Rest/binary>>, _, _, _) ->
    unexpected(Rest, 4);
value(<<$n, Rest/binary>>, _, _, _) ->
    unexpected(Rest, 3);
value(<<$-, $0, Rest/binary>>, Acc, Stack, D) ->
    zero(Rest, <<"-0.">>, Acc, Stack, D);
value(<<$-, C, Rest/binary>> = Number, Acc, Stack, D) when ?IS_DIGIT(C) ->
    integer_digits(Rest, Number, 2, Acc, Stack, D);
value(<<$-, Rest/binary>>, _, _, _) ->
    unexpected(Rest, 0);
value(<<$0, Rest/binary>>, Acc, Stack, D) ->
    zero(Rest, <<"0.">>, Acc, Stack, D);
value(<<C, Rest/binary>> = Number, Acc, Stack, D) when ?IS_DIGIT(C) ->
    integer_digits(Rest, Number, 1, Acc, Stack, D);
value(Binary, _, _, _) ->
    unexpected(Binary, 0).

%% Input that ends within the expected text is incomplete, anything longer
%% holds a wrong byte.
unexpected(Binary, Expected) when byte_size(Binary) =< Expected ->
    error(unexpected_end);
unexpected(<<C, _/binary>>, _) ->
    error({invalid_byte, C}).

next(Binary, Value, Acc, [], _) ->
    {Value, Acc, trailing(Binary, Binary)};
next(Binary, Value, Acc, [{array, _} | _] = Stack, D) ->
    after_element(Binary, Value, Acc, Stack, D);
next(Binary, Key, Acc, [{key, Outer} | Stack], D) ->
    colon(Binary, Acc, [{member, Key, Outer} | Stack], D);
next(Binary, Value, Acc, [{member, _, _} | _] = Stack, D) ->
    after_member(Binary, Value, Acc, Stack, D).

%% Whitespace alone is dropped; otherwise all that follows the value is kept.
trailing(<<C, Rest/binary>>, All) when ?IS_WS(C) -> trailing(Rest, All);
trailing(<<>>, _) -> <<>>;
trailing(_, All) -> All.

array(<<C, Rest/binary>>, Acc, Stack, D) when ?IS_WS(C) ->
    array(Rest, Acc, Stack, D);
array(<<$], Rest/binary>>, Acc, Stack, D) ->
    finish(Rest, D#decoders.array_finish, (D#decoders.array_start)(Acc), Acc, Stack, D);
array(<<>>, _, _, _) ->
    error(unexpected_end);
array(Binary, Acc, Stack, D) ->
    value(Binary, (D#decoders.array_start)(Acc), [{array, Acc} | Stack], D).

after_element(<<C, Rest/binary>>, Value, Acc, Stack, D) when ?IS_WS(C) ->
    after_element(Rest, Value, Acc, Stack, D);
after_element(<<$,, Rest/binary>>, Value, Acc, Stack, D) ->
    value(Rest, (D#decoders.array_push)(Value, Acc), Stack, D);
after_element(<<$], Rest/binary>>, Value, Acc, [{array, Outer} | Stack], D) ->
    Items = (D#decoders.array_push)(Value, Acc),
    finish(Rest, D#decoders.array_finish, Items, Outer, Stack, D);
after_element(Binary, _, _, _, _) ->
    unexpected(Binary, 0).

finish(Binary, Finish, Items, Outer, Stack, D) ->
    {Value, Acc} = Finish(Items, Outer),
    next(Binary, Value, Acc, Stack, D).

object(<<C, Rest/binary>>, Acc, Stack, D) when ?IS_WS(C) ->
    object(Rest, Acc, Stack, D);
object(<<$}, Rest/binary>>, Acc, Stack, D) ->
    finish(Rest, D#decoders.object_finish, (D#decoders.object_start)(Acc), Acc, Stack, D);
object(<<$", Rest/binary>>, Acc, Stack, D) ->
    chars(Rest, Rest, 0, <<>>, (D#decoders.object_start)(Acc), [{key, Acc} | Stack], D);
object(Binary, _, _, _) ->
    unexpected(Binary, 0).

colon(<<C, Rest/binary>>, Acc, Stack, D) when ?IS_WS(C) ->
    colon(Rest, Acc, Stack, D);
colon(<<$:, Rest/binary>>, Acc, Stack, D) ->
    value(Rest, Acc, Stack, D);
colon(Binary, _, _, _) ->
    unexpected(Binary, 0).

after_member(<<C, Rest/binary>>, Value, Acc, Stack, D) when ?IS_WS(C) ->
    after_member(Rest, Value, Acc, Stack, D);
after_member(<<$,, Rest/binary>>, Value, Acc, [{member, Key, Outer} | Stack], D) ->
    key(Rest, (D#decoders.object_push)(Key, Value, Acc), [{key, Outer} | Stack], D);
after_member(<<$}, Rest/binary>>, Value, Acc, [{member, Key, Outer} | Stack], D) ->
    Members = (D#decoders.object_push)(Key, Value, Acc),
    finish(Rest, D#decoders.object_finish, Members, Outer, Stack, D);
after_member(Binary, _, _, _, _) ->
    unexpected(Binary, 0).

key(<<C, Rest/binary>>, Acc, Stack, D) when ?IS_WS(C) ->
    key(Rest, Acc, Stack, D);
key(<<$", Rest/binary>>, Acc, Stack, D) ->
    chars(Rest, Rest, 0, <<>>, Acc, Stack, D);
key(Binary, _, _, _) ->
    unexpected(Binary, 0).

%% Start begins the current run of unescaped bytes, Length bytes long so far;
%% String holds what earlier runs and escapes produced.
chars(<<$", Rest/binary>>, Start, Length, String, Acc, Stack, D) ->
    Whole = append(String, binary_part(Start, 0, Length)),
    next(Rest, (D#decoders.string)(Whole), Acc, Stack, D);
chars(<<$\\, Rest/binary>>, Start, Length, String, Acc, Stack, D) ->
    escape(Rest, append(String, binary_part(Start, 0, Length)), Acc, Stack, D);
chars(<<C, Rest/binary>>, Start, Length, String, Acc, Stack, D) when C >= 32, C < 128 ->
    chars(Rest, Start, Length + 1, String, Acc, Stack, D);
chars(<<C, _/binary>>, _, _, _, _, _, _) when C < 32 ->
    error({invalid_byte, C});
chars(<<C/utf8, Rest/binary>>, Start, Length, String, Acc, Stack, D) ->
    chars(Rest, Start, Length + utf8_size(C), String, Acc, Stack, D);
chars(<<>>, _, _, _, _, _, _) ->
    error(unexpected_end);
chars(Binary, _, _, _, _, _, _) ->
    invalid_utf8(Binary).

append(<<>>, Part) -> Part;
append(String, Part) -> <<String/binary, Part/binary>>.

utf8_size(C) when C < 16#800 -> 2;
utf8_size(C) when C < 16#10000 -> 3;
utf8_size(_) -> 4.

%% The reason names the first byte that cannot continue the sequence.
invalid_utf8(<<C, Rest/binary>>) when C >= 16#C2, C =< 16#DF ->
    continuation(Rest, [{16#80, 16#BF}]);
invalid_utf8(<<16#E0, Rest/binary>>) ->
    continuation(Rest, [{16#A0, 16#BF}, {16#80, 16#BF}]);
invalid_utf8(<<16#ED, Rest/binary>>) ->
    continuation(Rest, [{16#80, 16#9F}, {16#80, 16#BF}]);
invalid_utf8(<<C, Rest/binary>>) when C >= 16#E1, C =< 16#EF ->
    continuation(Rest, [{16#80, 16#BF}, {16#80, 16#BF}]);
invalid_utf8(<<16#F0, Rest/binary>>) ->
    continuation(Rest, [{16#90, 16#BF}, {16#80, 16#BF}, {16#80, 16#BF}]);
invalid_utf8(<<C, Rest/binary>>) when C >= 16#F1, C =< 16#F3 ->
    continuation(Rest, [{16#80, 16#BF}, {16#80, 16#BF}, {16#80, 16#BF}]);
invalid_utf8(<<16#F4, Rest/binary>>) ->
    continuation(Rest, [{16#80, 16#8F}, {16#80, 16#BF}, {16#80, 16#BF}]);
invalid_utf8(<<C, _/binary>>) ->
    error({invalid_byte, C}).

continuation(<<>>, _) ->
    error(unexpected_end);
continuation(<<C, Rest/binary>>, [{Low, High} | Ranges]) when C >= Low, C =< High ->
    continuation(Rest, Ranges);
continuation(<<C, _/binary>>, _) ->
    error({invalid_byte, C}).

escape(<<$u, Hex:4/binary, Rest/binary>>, String, Acc, Stack, D) ->
    Sequence = <<"\\u", Hex/binary>>,
    case code_unit(Hex) of
        High when High >= 16#D800, High =< 16#DBFF ->
            low_surrogate(Rest, High, Sequence, String, Acc, Stack, D);
        Code when is_integer(Code), Code < 16#DC00 orelse Code > 16#DFFF ->
            resume(Rest, <<String/binary, Code/utf8>>, Acc, Stack, D);
        _ ->
            error({unexpected_sequence, Sequence})
    end;
escape(<<$u, _/binary>>, _, _, _, _) ->
    error(unexpected_end);
escape(<<C, Rest/binary>>, String, Acc, Stack, D) ->
    resume(Rest, <<String/binary, (escaped(C))>>, Acc, Stack, D);
escape(<<>>, _, _, _, _) ->
    error(unexpected_end).

low_surrogate(<<"\\u", Hex:4/binary, Rest/binary>>, High, First, String, Acc, Stack, D) ->
    case code_unit(Hex) of
        Low when is_integer(Low), Low >= 16#DC00, Low =< 16#DFFF ->
            Code = 16#10000 + ((High band 16#3FF) bsl 10) + (Low band 16#3FF),
            resume(Rest, <<String/binary, Code/utf8>>, Acc, Stack, D);
        _ ->
            error({unexpected_sequence, <<First/binary, "\\u", Hex/binary>>})
    end;
low_surrogate(Binary, _, _, _, _, _, _) ->
    unexpected(Binary, 5).

resume(Binary, String, Acc, Stack, D) ->
    chars(Binary, Binary, 0, String, Acc, Stack, D).

escaped($") -> $";
escaped($\\) -> $\\;
escaped($/) -> $/;
escaped($b) -> $\b;
escaped($f) -> $\f;
escaped($n) -> $\n;
escaped($r) -> $\r;
escaped($t) -> $\t;
escaped(C) -> error({invalid_byte, C}).

%% binary_to_integer/2 would also accept a sign, so each digit is checked.
code_unit(<<A, B, C, E>>) ->
    case {hex(A), hex(B), hex(C), hex(E)} of
        {W, X, Y, Z} when is_integer(W), is_integer(X), is_integer(Y), is_integer(Z) ->
            (W bsl 12) bor (X bsl 8) bor (Y bsl 4) bor Z;
        _ ->
            invalid
    end.

hex(C) when ?IS_DIGIT(C) -> C - $0;
hex(C) when C >= $a, C =< $f -> C - $a + 10;
hex(C) when C >= $A, C =< $F -> C - $A + 10;
hex(_) -> invalid.

%% A leading zero ends the integer part. OTP keeps the sign of "-0" only
%% before a fraction.
zero(<<$., Rest/binary>>, WithDot, Acc, Stack, D) ->
    fraction(Rest, WithDot, Acc, Stack, D);
zero(<<E, Rest/binary>>, _, Acc, Stack, D) when E =:= $e; E =:= $E ->
    whole_exponent(Rest, <<"0">>, Acc, Stack, D);
zero(Binary, _, Acc, Stack, D) ->
    next(Binary, (D#decoders.integer)(<<"0">>), Acc, Stack, D).

integer_digits(<<C, Rest/binary>>, Number, Length, Acc, Stack, D) when ?IS_DIGIT(C) ->
    integer_digits(Rest, Number, Length + 1, Acc, Stack, D);
integer_digits(<<$., Rest/binary>>, Number, Length, Acc, Stack, D) ->
    fraction(Rest, binary_part(Number, 0, Length + 1), Acc, Stack, D);
integer_digits(<<E, Rest/binary>>, Number, Length, Acc, Stack, D) when E =:= $e; E =:= $E ->
    whole_exponent(Rest, binary_part(Number, 0, Length), Acc, Stack, D);
integer_digits(Binary, Number, Length, Acc, Stack, D) ->
    Integer = (D#decoders.integer)(binary_part(Number, 0, Length)),
    next(Binary, Integer, Acc, Stack, D).

%% The float callback gets the number as written, except that an exponent
%% without a fraction gains ".0" so that binary_to_float/1 accepts it.
whole_exponent(Binary, Prefix, Acc, Stack, D) ->
    {Exponent, Rest} = exponent(Binary),
    float_value(Rest, <<Prefix/binary, ".0e", Exponent/binary>>, Acc, Stack, D).

fraction(Binary, Prefix, Acc, Stack, D) ->
    {Digits, Rest} = digits(Binary),
    case Rest of
        <<E, Rest1/binary>> when E =:= $e; E =:= $E ->
            {Exponent, Rest2} = exponent(Rest1),
            Token = <<Prefix/binary, Digits/binary, E, Exponent/binary>>,
            float_value(Rest2, Token, Acc, Stack, D);
        _ ->
            float_value(Rest, <<Prefix/binary, Digits/binary>>, Acc, Stack, D)
    end.

exponent(<<Sign, Rest/binary>>) when Sign =:= $+; Sign =:= $- ->
    {Digits, Rest1} = digits(Rest),
    {<<Sign, Digits/binary>>, Rest1};
exponent(Binary) ->
    digits(Binary).

%% At least one digit.
digits(<<C, Rest/binary>> = Binary) when ?IS_DIGIT(C) ->
    digits(Rest, Binary, 1);
digits(Binary) ->
    unexpected(Binary, 0).

digits(<<C, Rest/binary>>, All, Length) when ?IS_DIGIT(C) ->
    digits(Rest, All, Length + 1);
digits(Binary, All, Length) ->
    {binary_part(All, 0, Length), Binary}.

float_value(Binary, Token, Acc, Stack, D) ->
    try (D#decoders.float)(Token) of
        Float -> next(Binary, Float, Acc, Stack, D)
    catch
        _:_ -> error({unexpected_sequence, Token})
    end.

%% ---- Encoding -------------------------------------------------------------

encode(Term) -> encode(Term, fun encode_value/2).

encode(Term, Encoder) when is_function(Encoder, 2) -> Encoder(Term, Encoder).

%% The default encoder: Encode is called again for every nested value.
encode_value(Value, _Encode) when is_integer(Value) -> integer_to_binary(Value);
encode_value(Value, _Encode) when is_float(Value) -> float_to_binary(Value, [short]);
encode_value(Value, Encode) when is_atom(Value) -> encode_atom(Value, Encode);
encode_value(Value, _Encode) when is_binary(Value) -> escape_string(Value);
encode_value(Value, Encode) when is_list(Value) -> encode_list(Value, Encode);
encode_value(Value, Encode) when is_map(Value) ->
    encode_key_value_list(maps:to_list(Value), Encode);
encode_value(Value, _Encode) -> erlang:error({unsupported_type, Value}).

encode_atom(null, _Encode) -> <<"null">>;
encode_atom(true, _Encode) -> <<"true">>;
encode_atom(false, _Encode) -> <<"false">>;
encode_atom(Atom, _Encode) -> escape_string(atom_to_binary(Atom, utf8)).

encode_list(List, Encode) when is_list(List) ->
    [$[ | join_items([Encode(Item, Encode) || Item <- List], $,)] ++ [$]].

encode_key_value_list(List, Encode) when is_list(List) ->
    Pairs = [[encode_key(K), $:, Encode(V, Encode)] || {K, V} <- List],
    [${ | join_items(Pairs, $,)] ++ [$}].

encode_key(Key) when is_binary(Key) -> escape_string(Key);
encode_key(Key) when is_atom(Key) -> escape_string(atom_to_binary(Key, utf8));
encode_key(Key) when is_integer(Key) -> escape_string(integer_to_binary(Key));
encode_key(Key) when is_float(Key) -> escape_string(float_to_binary(Key, [short])).

join_items([], _) -> [];
join_items([H | T], Sep) -> [H | [[Sep, X] || X <- T]].

%% Quote, backslash and control characters are escaped; other characters,
%% non-ASCII included, stay as UTF-8.
escape_string(Bin) -> [$", escape_chars(Bin), $"].

escape_chars(<<>>) -> [];
escape_chars(<<$", T/binary>>) -> ["\\\"" | escape_chars(T)];
escape_chars(<<$\\, T/binary>>) -> ["\\\\" | escape_chars(T)];
escape_chars(<<$\n, T/binary>>) -> ["\\n" | escape_chars(T)];
escape_chars(<<$\r, T/binary>>) -> ["\\r" | escape_chars(T)];
escape_chars(<<$\t, T/binary>>) -> ["\\t" | escape_chars(T)];
escape_chars(<<$\b, T/binary>>) -> ["\\b" | escape_chars(T)];
escape_chars(<<$\f, T/binary>>) -> ["\\f" | escape_chars(T)];
escape_chars(<<C, T/binary>>) when C < 32 ->
    [io_lib:format("\\u~4.16.0B", [C]) | escape_chars(T)];
escape_chars(<<C, T/binary>>) -> [C | escape_chars(T)].
