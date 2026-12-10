%% EXPECT: record_badrecord_ok
%% Regression: Expr#rec.fld and Expr#rec{...} on a value that is not a rec
%% record raise error:{badrecord, Value} as on BEAM. A rec record is a tuple
%% of the record's size whose first element is rec. Before the fix, Nera read
%% or rewrote a field of another record or of a tuple of the wrong size, and
%% raised error:badarg for a value that is not a tuple.
%% In a guard, the same access fails the guard test instead, as on BEAM.
%% Run this same fixture on native Nera and BEAM.
-module(record_badrecord).
-export([test/0]).
-compile(nowarn_deprecated_catch).

-record(rec, {fld = 1, other = two}).
-record(plain, {x = 10, y = 20}).
-record(outer, {inner}).
-record(empty, {}).

test() ->
    lists:foreach(fun({Name, Expected, Fun}) ->
        case result(Fun) of
            Expected -> ok;
            Actual -> erlang:error({wrong_result, Name, Expected, Actual})
        end
    end, cases()),
    update_values(),
    guards(),
    uncaught(),
    io:format("record_badrecord_ok~n"),
    ok.

cases() ->
    reported() ++ access() ++ update() ++ valid().

%% The reported cases.
reported() ->
    P = #plain{},
    [{access_other_record, bad(P), fun() -> (id(P))#rec.fld end},
     {access_atom, bad(not_a_record), fun() -> (id(not_a_record))#rec.fld end},
     {access_short_tuple, bad({rec, 1}), fun() -> (id({rec, 1}))#rec.fld end},
     {update_other_record, bad(P), fun() -> (id(P))#rec{fld = 5} end}].

%% Any value that is not a rec record is reported unchanged.
access() ->
    Fun = fun id/1,
    [{wrong_tag_same_size, bad({other, 1, 2}), fun() -> (id({other, 1, 2}))#rec.fld end},
     {long_tuple, bad({rec, 1, 2, 3}), fun() -> (id({rec, 1, 2, 3}))#rec.other end},
     {empty_tuple, bad({}), fun() -> (id({}))#rec.fld end},
     {integer, bad(7), fun() -> (id(7))#rec.fld end},
     {list, bad([rec, 1, 2]), fun() -> (id([rec, 1, 2]))#rec.fld end},
     {map, bad(#{fld => 1}), fun() -> (id(#{fld => 1}))#rec.fld end},
     {binary, bad(<<1, 2>>), fun() -> (id(<<1, 2>>))#rec.fld end},
     {function, bad(Fun), fun() -> (id(Fun))#rec.fld end},
     {inner_not_record, bad(#plain{}),
      fun() -> (id(#outer{inner = #plain{}}))#outer.inner#rec.fld end},
     {outer_not_record, bad(x), fun() -> (id(x))#outer.inner#rec.fld end},
     {in_catch, {'EXIT', bad_reason(x)}, fun() -> strip(catch (id(x))#rec.fld) end}].

update() ->
    P = #plain{},
    [{update_atom, bad(not_a_record), fun() -> (id(not_a_record))#rec{fld = 5} end},
     {update_short_tuple, bad({rec, 1}), fun() -> (id({rec, 1}))#rec{fld = 5} end},
     {update_wrong_tag, bad({other, 1, 2}), fun() -> (id({other, 1, 2}))#rec{fld = 5} end},
     {update_no_fields, bad(P), fun() -> (id(P))#rec{} end},
     {update_every_field, bad(P), fun() -> (id(P))#rec{fld = 5, other = 6} end},
     {update_empty_record, bad({}), fun() -> (id({}))#empty{} end},
     {update_nested, bad(P),
      fun() -> O = id(#outer{inner = P}), O#outer{inner = (O#outer.inner)#rec{fld = 5}} end}].

%% Records, and tuples of the record's shape however they were built, still
%% read and update.
valid() ->
    [{read_default, 1, fun() -> (id(#rec{}))#rec.fld end},
     {read_tuple, b, fun() -> (id({rec, a, b}))#rec.other end},
     {read_nested, 1, fun() -> (id(#outer{inner = #rec{}}))#outer.inner#rec.fld end},
     {update_record, {rec, 5, two}, fun() -> (id(#rec{}))#rec{fld = 5} end},
     {update_tuple, {rec, a, c}, fun() -> (id({rec, a, b}))#rec{other = c} end},
     {update_no_fields_valid, {rec, 1, two}, fun() -> (id(#rec{}))#rec{} end},
     {update_empty_valid, {empty}, fun() -> (id({empty}))#empty{} end}].

%% The new values are computed before the record is checked: their effects
%% happen, and their own errors are raised, even when the record is wrong.
update_values() ->
    P = #plain{},
    {{error, {badrecord, P}}, [{value, 5}]} =
        traced(fun() -> (id(P))#rec{fld = trace(5)} end),
    {error, boom} = result(fun() -> (id(P))#rec{fld = erlang:error(boom)} end),
    ok.

%% In a guard, an access to a value that is not a rec record fails the guard
%% test, even inside orelse; another guard of a disjunction still runs.
guards() ->
    one = classify(#rec{}),
    other = classify(#rec{fld = 9}),
    other = classify(#plain{x = 1}),
    other = classify({rec, 1}),
    other = classify(x),
    other = classify_orelse(#plain{}),
    matched = classify_orelse(#rec{}),
    atom = classify_disjunction(x),
    other = classify_disjunction(#plain{x = 1}),
    one = classify_disjunction(#rec{}),
    [#rec{}] = [X || X <- id([#rec{}, #plain{x = 1}, {rec, 1}, x]), X#rec.fld =:= 1],
    ok.

classify(R) when R#rec.fld =:= 1 -> one;
classify(_) -> other.

classify_orelse(R) when R#rec.fld =:= 10 orelse true -> matched;
classify_orelse(_) -> other.

classify_disjunction(R) when R#rec.fld =:= 1; is_atom(R) ->
    case is_atom(R) of true -> atom; false -> one end;
classify_disjunction(_) -> other.

%% Outside any try, the badrecord error ends the process with the error and
%% its stack trace as the exit reason.
uncaught() ->
    {Pid, Ref} = spawn_monitor(fun() -> fld(id(#plain{})) end),
    receive
        {'DOWN', Ref, process, Pid, {{badrecord, #plain{}}, Stack}} when is_list(Stack) -> ok;
        {'DOWN', Ref, process, Pid, Other} -> erlang:error({wrong_exit, Other})
    after 5000 -> erlang:error(no_down)
    end.

fld(R) -> R#rec.fld.

bad(Term) -> {error, {badrecord, Term}}.

bad_reason(Term) -> {badrecord, Term}.

strip({'EXIT', {Reason, Stack}}) when is_list(Stack) -> {'EXIT', Reason};
strip(Other) -> Other.

traced(Fun) ->
    put(trace, []),
    Result = result(Fun),
    {Result, lists:reverse(erase(trace))}.

result(Fun) ->
    try Fun() catch Class:Reason -> {Class, Reason} end.

trace(X) -> put(trace, [{value, X} | get(trace)]), X.

id(X) -> X.
