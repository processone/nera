%% EXPECT: otp_form_map_comprehension_ok
%% EEP 58 map comprehensions: #{K => V || ...} and K := V <- Map generators.
-module(otp_form_map_comprehension).
-export([test/0]).

catch_error(F) ->
    try F() of
        V -> {returned, V}
    catch
        Class:Reason -> {Class, Reason}
    end.

test() ->
    #{1 := 2, 2 := 4, 3 := 6} = #{X => X * 2 || X <- [1, 2, 3]},
    #{} = #{X => X || X <- []},
    M = #{a => 1, b => 2, c => 3},
    #{a := 2, b := 4, c := 6} = #{K => V * 2 || K := V <- M},
    #{a := 1, c := 3} = #{K => V || K := V <- M, V =/= 2},
    [1, 2, 3] = lists:sort([V || _ := V <- M]),
    [a, b, c] = lists:sort([K || K := _ <- M]),
    #{1 := b} = #{X => Y || X <- [1, 1], Y <- [a, b]},
    #{{a, 1} := true, {b, 2} := true} = #{{K, V} => true || K := V <- #{a => 1, b => 2}, is_atom(K)},
    #{a := 1} = #{K => V || K := V <- #{a => 1, b => x}, is_integer(V)},
    #{x := 1, y := 2} = #{K => V || {K, V} <- [{x, 1}, {y, 2}]},
    #{a := 1} = #{K => V || K := V <- #{a => 1, 2 => 2}, is_atom(K)},
    #{a := 1} = #{K => V || K := V <:- #{a => 1}},
    #{b := 3} = #{K => W || K := V <- #{a => 1, b => 2}, W <- [V + 1], K =:= b},
    {error, {bad_generator, not_a_map}} = catch_error(fun() -> #{K => V || K := V <- not_a_map} end),
    {error, {bad_generator, [a]}} = catch_error(fun() -> [K || K := _ <- [a]] end),
    {error, {badmatch, {2, 2}}} = catch_error(fun() -> #{K => 1 || K := 1 <:- #{1 => 1, 2 => 2}} end),
    #{1 := 1} = #{K => 1 || K := 1 <- #{1 => 1, 2 => 2}},
    #{1 := #{x := 1}} = #{I => #{x => I} || I <- [1]},
    io:format("otp_form_map_comprehension_ok~n"),
    ok.
