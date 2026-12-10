%% EXPECT: bif_list_to_integer_text_ok
%% OTP 29 regression: list_to_integer/1 rejects underscores even when
%% removing them would leave a valid signed decimal integer or bignum.
-module(bif_list_to_integer_text).
-export([test/0]).

test() ->
    Cases = [{"1_0", "10", 10},
             {"+4_2", "+42", 42},
             {"-18_446744073709551616", "-18446744073709551616", -18446744073709551616},
             {"9_", "9", 9}],
    Results = lists:map(fun({WithUnderscore, Decimal, _}) ->
        Rejected = outcome(WithUnderscore),
        Accepted = outcome(Decimal),
        io:format("~p -> ~p; ~p -> ~p~n", [WithUnderscore, Rejected, Decimal, Accepted]),
        {Rejected, Accepted}
    end, Cases),
    Expected = [{{error, badarg}, {returned, Integer}} || {_, _, Integer} <- Cases],
    Expected = Results,
    io:format("bif_list_to_integer_text_ok~n"),
    ok.

outcome(Text) ->
    try list_to_integer(Text) of
        Integer -> {returned, Integer}
    catch
        error:Reason -> {error, Reason}
    end.
