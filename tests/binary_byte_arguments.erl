%% EXPECT: binary_byte_arguments_ok
%% OTP 29 regression: byte-only BIFs reject a partial last byte, and
%% binary_to_integer/1 rejects underscores in decimal text.
-module(binary_byte_arguments).
-export([test/0]).

test() ->
    %% The seven bits are the high bits of an ASCII digit. Rounding the
    %% length up would let the integer parser see a valid decimal string.
    IntegerBits = id(<<"1", 16#18:7>>),
    AtBits = id(<<1, 1:1>>),
    CopyBits = id(<<1:1>>),
    Underscored = id(<<"1_0">>),
    Rejections = [
        {integer_partial_byte, outcome(fun() -> binary_to_integer(IntegerBits) end)},
        {integer_underscore, outcome(fun() -> binary_to_integer(Underscored) end)},
        {at_complete_byte, outcome(fun() -> binary:at(AtBits, 0) end)},
        {at_partial_byte, outcome(fun() -> binary:at(AtBits, 1) end)},
        {copy_partial_byte, outcome(fun() -> binary:copy(CopyBits) end)}
    ],
    [{integer_partial_byte, {error, badarg}},
     {integer_underscore, {error, badarg}},
     {at_complete_byte, {error, badarg}},
     {at_partial_byte, {error, badarg}},
     {copy_partial_byte, {error, badarg}}] = Rejections,
    42 = binary_to_integer(id(<<"+0042">>)),
    $K = binary:at(id(<<"OK">>), 1),
    <<"OK">> = binary:copy(id(<<"OK">>)),
    io:format("binary_byte_arguments_ok~n"),
    ok.

outcome(Fun) ->
    try Fun() of
        Value -> {returned, Value}
    catch
        error:Reason -> {error, Reason}
    end.

id(Value) -> Value.
