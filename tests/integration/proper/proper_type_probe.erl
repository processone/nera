-module(proper_type_probe).
-include_lib("proper/include/proper.hrl").
-export([start/0]).

-define(MAX_PRIORITY, 4).
-type delivery(T) :: {ok, T} | {error, unavailable}.
-type message() :: delivery({-?MAX_PRIORITY..?MAX_PRIORITY, proper_type_wire:payload()}).
-define(NUMBERED(N), numbered(N)).
-type numbered(N) :: {sequence, N}.
-type received_session() :: proper_opaque_session:session().
-type pending_session() :: proper_opaque_session:pending_session().
-type resumed_session() :: proper_opaque_session:resumed_session().

%% A native ?FORALL type can refer to a parameterized local alias and use
%% another module's exported type from a declaration.
prop_message_matches_declarations() ->
    ?FORALL(Message, message(),
        case Message of
            {ok, {Priority, Bytes}} ->
                is_integer(Priority) andalso abs(Priority) =< ?MAX_PRIORITY
                    andalso Bytes =/= [] andalso is_binary(list_to_binary(Bytes));
            {error, unavailable} -> true;
            _ -> false
        end).

%% Reject a real property counterexample, not a generator error.
prop_message_is_never_delivered() ->
    ?FORALL(Message, message(), element(1, Message) =/= ok).

prop_macro_uses_each_argument() ->
    ?FORALL({First, Second, Third},
        {?NUMBERED(1), ?LET(T, ?NUMBERED(2), T), ?LETSHRINK(Ts, [?NUMBERED(3)], Ts)},
        {First, Second, Third} =:= {{sequence, 1}, {sequence, 2}, [{sequence, 3}]}).

prop_macro_uses_expanded_line() ->
    Line = ?LINE + 1,
    ?FORALL(Value, ?NUMBERED(?LINE), Value =:= {sequence, Line}).

%% The type body permits any positive revision, but the constructor sets 999.
prop_opaque_uses_constructor() ->
    ?FORALL(Session, received_session(),
        case Session of
            {session, 999, Payload} -> is_binary(Payload);
            _ -> false
        end).

%% BEAM falls back to the body. Nera must report the missing constructor spec.
prop_opaque_requires_constructor_spec() ->
    ?FORALL(Pending, pending_session(), element(1, Pending) =:= pending).

%% Only resume/0 sets 999; dropping resume_from_byte/1 hides the counterexample.
prop_opaque_requires_all_constructor_specs() ->
    ?FORALL(Resumed, resumed_session(), Resumed =:= {resumed, 999}).

start() ->
    [io:format("RESULT:~p:~p:~w~n", [?MODULE, P, check(?MODULE:P())])
     || P <- [prop_message_matches_declarations, prop_message_is_never_delivered,
              prop_macro_uses_each_argument, prop_macro_uses_expanded_line,
              prop_opaque_uses_constructor, prop_opaque_requires_constructor_spec,
              prop_opaque_requires_all_constructor_specs]],
    io:format("PROBE_DONE~n").

check(Property) ->
    Setup = fun() ->
        rand:seed(exsplus, {101, 202, 303}),
        fun() -> ok end
    end,
    proper:quickcheck(proper:setup(Setup, Property), [quiet, {numtests, 100}]).
