%% EXPECT: ok
%% timer intervals, cancel and now_diff match OTP 29.
%% Expected values were recorded from Erlang/OTP 29 running the same expressions.
-module(stdlib_timer_more).
-export([test/0]).

test() ->
    Bad = [{N, run(F), Expected} || {N, F, Expected} <- cases(), run(F) =/= Expected],
    case Bad of
        [] -> io:format("ok~n");
        _ -> io:format("mismatches: ~p~n", [Bad]), erlang:error(mismatch)
    end.

run(F) ->
    try {ok, F()} catch Class:Reason -> {error, tag(Class, Reason)} end.

%% Only the exception class and an atom reason are compared; other reasons collapse to their class.
tag(Class, Reason) when is_atom(Reason) -> {Class, Reason};
tag(Class, {Tag, _}) when is_atom(Tag) -> {Class, Tag};
tag(Class, _) -> Class.

cases() ->
    [{1, fun() -> timer:now_diff({1, 5, 10}, {1, 2, 3}) end, {ok,3000007}},
     {2, fun() -> timer:now_diff({1, 0, 0}, {2, 0, 0}) end, {ok,-1000000000000}},
     {3, fun() -> timer:now_diff({0, 0, 5}, {0, 0, 5}) end, {ok,0}},
     {4, fun() -> begin {ok, T} = timer:send_interval(5, self(), tick), receive tick -> ok end, receive tick -> ok end, R = timer:cancel(T), receive tick -> ok after 0 -> ok end, R end end, {ok,{ok,cancel}}},
     {5, fun() -> begin {ok, T} = timer:send_interval(5, hello), receive hello -> ok end, timer:cancel(T) end end, {ok,{ok,cancel}}},
     {6, fun() -> begin Self = self(), {ok, T} = timer:apply_interval(5, erlang, send, [Self, applied]), receive applied -> ok end, receive applied -> ok end, timer:cancel(T) end end, {ok,{ok,cancel}}},
     {7, fun() -> begin {ok, T} = timer:send_interval(5, self(), tick), R = timer:cancel(T), timer:sleep(30), receive tick -> late after 0 -> none end end end, {ok,none}},
     {8, fun() -> timer:cancel(foo) end, {ok,{error,badarg}}},
     {9, fun() -> begin {ok, T} = timer:send_after(1000, self(), never), timer:cancel(T) end end, {ok,{ok,cancel}}}
    ].
