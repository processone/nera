-module(strict_list_generator).
-export([test/0]).

%% EXPECT: strict_list_generator_ok

test() ->
    % Strictness applies to pattern matching, not to filters.
    [2, 3] = ids([{1, hidden}, {2, visible}, {3, visible}]),
    {badmatch, broken} = failure(fun() -> ids([{2, visible}, broken]) end),
    [2] = [Id || {Id, _} <- [{2, visible}, broken]],

    % A malformed source or tail is still bad_generator, not badmatch.
    {bad_generator, tail} = failure(fun() -> ids([{2, visible} | tail]) end),

    % The inner strict list generator also works in a binary comprehension.
    <<4, 5>> = encode([[{4, visible}], [{5, visible}]]),
    {badmatch, truncated} = failure(fun() -> encode([[{4, visible}], [truncated]]) end),
    io:format("strict_list_generator_ok~n"),
    ok.

ids(Rows) -> [Id || {Id, State} <:- Rows, State =:= visible].

encode(Batches) -> << <<Id>> || Rows <- Batches, {Id, _} <:- Rows >>.

failure(Fun) ->
    try Fun() of
        _ -> erlang:error(expected_generator_error)
    catch
        error:{Tag, Value} -> {Tag, Value}
    end.
