%% EXPECT: list_to_float_text_ok
%% Regression: erlang:list_to_float/1 had no native implementation, so a
%% module calling it failed to build with "unresolved function". The expected
%% values are BEAM OTP 29's. The text needs digits on both sides of a `.` or
%% `,` radix, allows a sign and an exponent and nothing else, and ends at a
%% NUL. A value beyond the float range raises badarg, and so do digits beyond
%% it before a `,` radix; a value below it becomes a subnormal or zero. Run
%% this fixture on native Nera and BEAM.
-module(list_to_float_text).
-export([test/0]).

test() ->
    Max = 1.7976931348623157e308,
    Zeros = lists:duplicate(100000, $0),
    %% The integer halfway between the largest float and 2^1024 rounds to
    %% 2^1024, beyond the float range; one below it rounds to Max.
    Halfway = integer_to_list((1 bsl 1024) - (1 bsl 970)),
    BelowHalfway = integer_to_list((1 bsl 1024) - (1 bsl 970) - 1),
    Accepted =
        [{"1.5", 1.5}, {"+1.5", 1.5}, {"-1.5", -1.5}, {"0.0", 0.0},
         {"1.5E3", 1.5e3}, {"1.5e+3", 1.5e3}, {"1.5e-3", 0.0015},
         {"1.5e-0", 1.5}, {"1.5e0003", 1.5e3}, {"00001.50000", 1.5},
         {"1,5", 1.5}, {"1,5e3", 1.5e3},
         {"123456789012345678901234567890.123456789012345678901234567890",
          1.2345678901234568e29},
         %% The edges of the float range, and values that underflow.
         {"1.7976931348623158e308", Max},
         {"2.2250738585072014e-308", 2.2250738585072014e-308},
         {"4.9406564584124654e-324", 5.0e-324},
         {"1.0e-400", 0.0}, {"2.4e-324", 0.0},
         {"1.0e-99999999999999999999", 0.0}, {"0.0e99999999999999999999", 0.0},
         {lists:duplicate(308, $9) ++ ".0", 1.0e308},
         {"0." ++ Zeros ++ "1", 0.0}, {"1." ++ Zeros ++ "1", 1.0},
         %% The exponent counts exactly against the zeros of the digits.
         {"0." ++ Zeros ++ "1e100001", 1.0}, {"1" ++ Zeros ++ ".0e-1000000", 0.0},
         %% With a `.` radix, digits beyond the float range are read with
         %% their exponent; with a `,` radix, digits within it are too.
         {"1" ++ lists:duplicate(309, $0) ++ ".0e-300", 1.0e9},
         {Halfway ++ ".0e-1", 1.7976931348623158e307},
         {BelowHalfway ++ ",0e-1", 1.7976931348623158e307},
         %% The text ends at the first NUL; the bytes after it are not read.
         {[$1, $., $5, 0, $x], 1.5}],
    lists:foreach(
        fun({Text, Value}) ->
            Value = list_to_float(id(Text)),
            Value = erlang:list_to_float(id(Text)),
            Value = apply(erlang, list_to_float, [id(Text)]),
            Value = (fun erlang:list_to_float/1)(id(Text))
        end, Accepted),
    <<1:1, 0:63>> = <<(list_to_float(id("-0.0")))/float>>,
    <<1:1, 0:63>> = <<(list_to_float(id("-1.0e-400")))/float>>,
    <<0:64>> = <<(list_to_float(id("1.0e-400")))/float>>,
    <<1:1, 0:63>> = <<(list_to_float(id("-1" ++ Zeros ++ ".0e-1000000")))/float>>,
    Rejected =
        ["1", "1_0.0", "1.0e309", "-1.0e309", "1.7976931348623159e308",
         lists:duplicate(400, $9) ++ ".0", "1.0e99999999999999999999",
         "0." ++ Zeros ++ "1e1000000",
         %% Before a `,` radix BEAM reads the digits alone, and rejects them
         %% when they are beyond the float range.
         "1" ++ lists:duplicate(309, $0) ++ ",0e-300", Halfway ++ ",0e-1",
         ".5", "5.", "1.e5", "1.5e", "1.5e+", "1..5", "1.5.5", "--1.5",
         "+-1.5", "1,5,5", "1.5,5", "1.5e3.0", " 1.5", "1.5 ", "\t1.5",
         "1.5\n", "", "inf", "nan", "1.0inf", "1.5f", "0x1.8p1",
         [16#661, $., 16#665], [$1, 0, $., $5], [0],
         %% Every element must be a byte, also after a NUL.
         [$1, $., $5 | x], [$1, $., 256], [$1, $., -1], [$1, [$.], $5],
         [$1, $., $5, 0, 256],
         <<"1.5">>, '1.5', 1.5, 15, {"1.5"}],
    lists:foreach(
        fun(Text) ->
            {error, badarg} = protect(fun() -> list_to_float(id(Text)) end),
            {error, badarg} = protect(fun() -> erlang:list_to_float(id(Text)) end),
            {error, badarg} = protect(fun() -> apply(erlang, list_to_float, [id(Text)]) end),
            {error, badarg} = protect(fun() -> (fun erlang:list_to_float/1)(id(Text)) end)
        end, Rejected),
    %% Text that float_to_list/1,2 writes reads back as the same float.
    lists:foreach(
        fun(F) ->
            F = list_to_float(float_to_list(id(F))),
            F = list_to_float(float_to_list(id(F), [short]))
        end, [0.1, -2.5, 1.0e100, Max, 5.0e-324]),
    %% Outside try, the process exits with badarg and runs nothing after.
    badarg = uncaught(fun() -> list_to_float(id("1.0e309")) end),
    nothing = receive Late -> {late, Late} after 100 -> nothing end,
    io:format("list_to_float_text_ok~n"),
    ok.

protect(F) ->
    try F() of
        Value -> {value, Value}
    catch
        Class:Reason -> {Class, Reason}
    end.

%% Runs F in a new process that sends a message after F returns, and gives
%% its exit reason without the stack.
uncaught(F) ->
    Parent = self(),
    {Pid, Ref} = spawn_monitor(fun() -> Result = F(), Parent ! {ran_on, Result} end),
    receive
        {'DOWN', Ref, process, Pid, {Reason, Stack}} when is_list(Stack) -> Reason;
        {'DOWN', Ref, process, Pid, Reason} -> Reason
    after 5000 -> timeout
    end.

id(X) -> X.
