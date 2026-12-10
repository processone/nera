%% EXPECT: binary_to_float_text_ok
%% Native binary_to_float/1 used Rust's looser float grammar and rejected
%% comma and NUL-terminated inputs that OTP 29 accepts. Run on Nera and BEAM.
-module(binary_to_float_text).
-export([test/0]).

test() ->
    <<_:1, OffsetBinary/binary>> = <<0:1, "1,5">>,
    Prefixed = <<"before", "1.5", 0, (binary:copy(<<255>>, 100))/binary>>,
    <<_:6/binary, LargeSlice/binary>> = Prefixed,
    Accepted =
        [
            {<<"1,5">>, 1.5},
            {<<"-1,5E+2">>, -150.0},
            {<<"1.5", 0>>, 1.5},
            {<<"1.5", 0, 255>>, 1.5},
            {OffsetBinary, 1.5},
            {LargeSlice, 1.5}
        ],
    lists:foreach(fun check_value/1, Accepted),
    {value, NegativeZero} = convert(<<"-1.0e-400">>),
    <<1:1, 0:63>> = <<NegativeZero/float>>,

    Rejected =
        [
            <<".5">>,
            <<"5.">>,
            <<"1.e5">>,
            <<"1e5">>,
            <<"1.5e+">>,
            <<" 1.5">>,
            <<"1.0e309">>,
            <<"1.", 0, "5">>,
            <<"1.5", 255, 0>>,
            <<"1.5", 0, 1:1>>,
            <<"1.", 16#18:7>>,
            <<>>,
            "1.5"
        ],
    lists:foreach(fun check_badarg/1, Rejected),
    io:format("binary_to_float_text_ok~n"),
    ok.

check_value({Input, Expected}) -> {value, Expected} = convert(Input).

check_badarg(Input) -> {error, badarg} = convert(Input).

convert(Input) ->
    try
        erlang:binary_to_float(Input)
    of
        Value -> {value, Value}
    catch
        Class:Reason -> {Class, Reason}
    end.
