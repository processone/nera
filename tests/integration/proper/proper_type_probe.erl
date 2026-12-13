-module(proper_type_probe).
-include_lib("proper/include/proper.hrl").
-export([start/0]).

-define(MAX_PRIORITY, 4).
-type delivery(T) :: {ok, T} | {error, unavailable}.
-type message() :: delivery({-?MAX_PRIORITY..?MAX_PRIORITY, proper_type_wire:payload()}).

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

start() ->
    [io:format("RESULT:~p:~p:~p~n", [?MODULE, P, check(?MODULE:P())])
     || P <- [prop_message_matches_declarations, prop_message_is_never_delivered]],
    io:format("PROBE_DONE~n").

check(Property) ->
    Setup = fun() ->
        rand:seed(exsplus, {101, 202, 303}),
        fun() -> ok end
    end,
    proper:quickcheck(proper:setup(Setup, Property), [quiet, {numtests, 100}]).
