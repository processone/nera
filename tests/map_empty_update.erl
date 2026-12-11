%% EXPECT: map_empty_update_ok
%% Regression: an empty update evaluates its base once and checks that it is
%% a map even when the result is unused. Run the same fixture on BEAM.
-module(map_empty_update).
-export([test/0]).

test() ->
    Settings = #{theme => dark, notifications => true},
    ok = check_update(#{}, {returned, #{}}),
    ok = check_update(Settings, {returned, Settings}),
    ok = check_update(bad_operand, {error, {badmap, bad_operand}}),
    ok = check_update({error, unconfigured}, {error, {badmap, {error, unconfigured}}}),
    continued = discard_update(Settings),
    rejected = discard_update(bad_operand),
    matched = in_guard(Settings),
    skipped = in_guard(bad_operand),
    io:format("map_empty_update_ok~n"),
    ok.

check_update(Operand, Expected) ->
    put(map_empty_update_reads, []),
    Outcome = try update(Operand) of
        Result -> {returned, Result}
    catch
        error:Reason -> {error, Reason}
    end,
    [Operand] = erase(map_empty_update_reads),
    io:format("~w: ~w (one evaluation)~n", [Operand, Outcome]),
    Expected = Outcome,
    ok.

update(Operand) ->
    (record_evaluation(Operand))#{}.

record_evaluation(Operand) ->
    put(map_empty_update_reads, [Operand | get(map_empty_update_reads)]),
    Operand.

discard_update(Operand) ->
    try
        _ = Operand#{},
        continued
    catch
        error:{badmap, Operand} -> rejected
    end.

in_guard(Operand) when Operand#{} =:= Operand -> matched;
in_guard(_) -> skipped.
