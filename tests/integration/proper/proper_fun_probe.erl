-module(proper_fun_probe).
-include_lib("proper/include/proper.hrl").
-export([start/0]).

%% PropEr builds generated functions through proper_gen:create_fun/3,
%% whose body is 'MAKE_FUN'/3 expanded by PropEr's vararg transform.
prop_function0_returns_atom() ->
    ?FORALL(F, function0(atom()), is_atom(F())).

prop_function2_is_pure() ->
    ?FORALL({F, A, B}, {function2(integer()), term(), term()},
            is_integer(F(A, B)) andalso F(A, B) =:= F(A, B)).

prop_function20_takes_twenty() ->
    ?FORALL(F, function(20, boolean()),
            is_function(F, 20) andalso is_boolean(apply(F, lists:seq(1, 20)))).

%% Deliberately false: some generated function returns a negative integer.
prop_function1_never_negative() ->
    ?FORALL(F, function1(integer()), F(x) >= 0).

%% Arity 21 is past PropEr's limit: create_fun's Err() branch runs.
prop_function21_past_limit() ->
    ?FORALL(F, function(21, integer()), is_function(F, 21)).

start() ->
    %% Find properties as erlang.mk's proper target does.
    Props = lists:sort([F || {F, 0} <- ?MODULE:module_info(exports),
                             is_prop(atom_to_list(F))]),
    [io:format("RESULT:~p:~p:~p~n",
               [?MODULE, P, proper:quickcheck(?MODULE:P(), [quiet, {numtests, 100}])])
     || P <- Props],
    io:format("PROBE_DONE~n").

is_prop("prop_" ++ _) -> true;
is_prop(_) -> false.
