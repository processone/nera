%% EXPECT: tail_apply_stacktrace_ok
%% A tail-position MFA call to a raising BIF names its caller and call line,
%% as on BEAM. A tail call into compiled Erlang still elides the relay frame.
-module(tail_apply_stacktrace).
-export([test/0, from_error/1, leaf/1]).

test() ->
    ok = caught(throw, from_throw, fun from_throw/1),
    ok = caught(error, from_error, fun from_error/1),
    ok = caught(exit, from_exit, fun from_exit/1),
    ok = caught(error, from_error_2, fun from_error_2/1),
    ok = caught(error, from_error_3, fun from_error_3/1),
    ok = caught(throw, from_remote, fun(Reason) -> from_remote(erlang, Reason) end, 2),
    ok = caught(error, from_dynamic_apply,
                fun(Reason) -> from_dynamic_apply(erlang, error, Reason) end, 3),
    ok = caught(error, from_nested_apply, fun from_nested_apply/1),

    Reason = invalid_request,
    LeafTrace = capture(error, fun relay/1, leaf, 1),
    false = lists:keymember(relay, 2, LeafTrace),

    {Pid, Ref} = spawn_monitor(?MODULE, from_error, [Reason]),
    receive
        {'DOWN', Ref, process, Pid, {{Reason, Line}, Trace}} ->
            ok = top(from_error, 1, Line, Trace);
        {'DOWN', Ref, process, Pid, Unexpected} ->
            error({unexpected_down, Unexpected})
    after 5000 -> error(missing_down)
    end,
    io:format("tail_apply_stacktrace_ok~n"),
    ok.

from_throw(Input) ->
    Reason = reason(Input),
    apply(erlang, throw, [{Reason, ?LINE}]).

reason(Input) -> Input.
from_error(Reason) -> apply(erlang, error, [{Reason, ?LINE}]).
from_exit(Reason) -> erlang:apply(erlang, exit, [{Reason, ?LINE}]).
from_error_2(Reason) -> apply(erlang, error, [{Reason, ?LINE}, none]).
from_error_3(Reason) -> erlang:apply(erlang, error, [{Reason, ?LINE}, none, []]).
from_remote(M, Reason) -> M:throw({Reason, ?LINE}).
from_dynamic_apply(M, F, Reason) -> apply(M, F, [{Reason, ?LINE}]).
from_nested_apply(Reason) -> apply(erlang, apply, [erlang, error, [{Reason, ?LINE}]]).
relay(Reason) -> apply(?MODULE, leaf, [Reason]).
leaf(Reason) -> erlang:error({Reason, ?LINE}).

caught(Class, Name, Fun) -> caught(Class, Name, Fun, 1).

caught(Class, Name, Fun, Arity) ->
    _ = capture(Class, Fun, Name, Arity),
    ok.

capture(Class, Fun, Name, Arity) ->
    try Fun(invalid_request) of
        Value -> error({expected_exception, Class, Value})
    catch Class:{invalid_request, Line}:Trace ->
        ok = top(Name, Arity, Line, Trace),
        {current_stacktrace, Live} = process_info(self(), current_stacktrace),
        false = lists:keymember(Name, 2, Live),
        Trace
    end.

top(Name, Arity, Line, [{?MODULE, Name, Arity, Info} | _]) when Line > 0 ->
    {line, Line} = lists:keyfind(line, 1, Info),
    ok.
