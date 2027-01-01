-module(ets_fun2ms_compat).
-include_lib("stdlib/include/ms_transform.hrl").
-export([test/0]).
-record(entry, {key, value}).

test() ->
    Limit = 3,
    Spec = ets:fun2ms(fun({Key, Value}) when Value > Limit -> {Key, Value} end),
    [{{'$1', '$2'}, [{'>', '$2', {const, 3}}], [{{'$1', '$2'}}]}] = Spec,
    RecordSpec = ets:fun2ms(fun(#entry{key = Key, value = Value} = Whole)
                                  when is_integer(Value), Value > Limit -> {Key, Value, Whole} end),
    [{{entry, '$1', '$2'}, [{is_integer, '$2'}, {'>', '$2', {const, 3}}],
      [{{'$1', '$2', '$_'}}]}] = RecordSpec,
    Alternatives = ets:fun2ms(fun({Key, Value}) when Value > 5; Key =:= a -> Value end),
    [{{'$1', '$2'}, [{'>', '$2', 5}], ['$2']},
     {{'$1', '$2'}, [{'=:=', '$1', a}], ['$2']}] = Alternatives,
    Repeated = ets:fun2ms(fun({Key, Key}) -> {'$1', Key} end),
    [{{'$1', '$1'}, [], [{{{const, '$1'}, '$1'}}]}] = Repeated,
    %% The shared lexer must not change the integer terms ets:fun2ms returns.
    CharSpec = ets:fun2ms(fun({Key, $a, #{$b := Value}}) when Value =:= $c ->
                                {Key, $\n}
                        end),
    [{{'$1', 97, #{98 := '$2'}}, [{'=:=', '$2', 99}], [{{'$1', 10}}]}] = CharSpec,
    KeyName = age,
    MapSpec = ets:fun2ms(fun({#{KeyName := Value}}) -> Value end),
    [{{#{'$1' := '$2'}}, [], ['$2']}] = MapSpec,
    age = KeyName,
    BinarySpec = ets:fun2ms(fun({_, _, Value, _}) -> Value =/= <<>> end),
    [{{'_', '_', '$1', '_'}, [], [{'=/=', '$1', <<>>}]}] = BinarySpec,
    Table = ets:new(nera_match_spec, [set]),
    true = ets:insert(Table, [{a, 2}, {b, 5}]),
    [{b, 5}] = ets:select(Table, Spec),
    ResultSpec = ets:fun2ms(fun({Key, Value}) -> #{Key => Value} end),
    Maps = ets:select(Table, ResultSpec),
    2 = length(Maps),
    true = lists:member(#{a => 2}, Maps),
    true = lists:member(#{b => 5}, Maps),
    true = ets:delete(Table),
    ok.
