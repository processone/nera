%% EXPECT: ok
%% binary:first/1, which cowlib's HTTP/2 state machine tests call. The results
%% and badarg cases are OTP 29's.
-module(binary_first).
-export([test/0]).
test() ->
    255 = binary:first(<<255,0>>),
    0 = binary:first(<<0>>),
    Large = binary:copy(<<1,2,3>>, 100),
    2 = binary:first(binary:part(Large, 1, 90)),
    lists:foreach(fun(B) -> badarg = failure(fun() -> binary:first(B) end) end,
        [<<>>, <<1:1>>, <<5,1:1>>, atom, [], 42]),
    First = fun binary:first/1,
    9 = First(<<9,8>>),
    9 = apply(binary, first, [<<9,8>>]),
    io:format("ok~n").
failure(F) -> try F() of _ -> unexpected_return catch error:R -> R end.
