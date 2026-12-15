%% EXPECT: json_wide_objects_ok
%% Wide JSON finalization must keep the Nera decoder's duplicate rule,
%% callback behavior and binary ownership across process transfer.
-module(json_wide_objects).
-export([test/0]).

test() ->
    transfer_keeps_backing(),
    callbacks_keep_terms(),
    dispatch_keeps_call_modes(nera_internal, json_object_map),
    io:format("json_wide_objects_ok~n").

transfer_keeps_backing() ->
    Parent = self(),
    {Pid, Ref} = spawn_monitor(fun() ->
        send_wide_map(Parent),
        %% The document and sender-side map are no longer roots at this GC.
        true = erlang:garbage_collect()
    end),
    receive {'DOWN', Ref, process, Pid, normal} -> ok end,
    receive {decoded, Map} ->
        true = erlang:garbage_collect(),
        25 = map_size(Map),
        Key = sensor_key(),
        Value = sensor_value(),
        [MapKey] = [K || K <- maps:keys(Map), K =:= Key],
        Value = maps:get(Key, Map),
        Backing = binary:referenced_byte_size(MapKey),
        Backing = binary:referenced_byte_size(maps:get(Key, Map)),
        true = Backing > byte_size(Key),
        true = Backing > byte_size(Value),
        24 = maps:get(<<"reading-24">>, Map)
    end.

send_wide_map(Parent) ->
    Doc = iolist_to_binary([<<"{\"">>, sensor_key(), <<"\":\"">>, sensor_value(), <<$">>, fields(), <<$}>>]),
    Parent ! {decoded, json:decode(Doc)},
    ok.

sensor_key() -> binary:copy(<<"weather-station/">>, 8).
sensor_value() -> binary:copy(<<"retained sensor data;">>, 12).

fields() ->
    [[<<",\"reading-">>, integer_to_binary(N), <<"\":">>, integer_to_binary(N)]
     || N <- lists:seq(1, 24)].

callbacks_keep_terms() ->
    Doc = iolist_to_binary([<<"{\"sensor\":7">>, fields(),
                            <<",\"bit\":41,\"byte\":42,\"\\u0073ensor\":null} tail">>]),
    Types = fun(<<"bit">>) -> <<1:1>>;
               (<<"byte">>) -> <<128>>;
               (String) -> String
            end,
    {Default, outside, <<" tail">>} = json:decode(Doc, outside, #{}),
    #{<<"sensor">> := 7} = Default,
    {Mixed, outside, <<" tail">>} = json:decode(Doc, outside, #{string => Types}),
    27 = map_size(Mixed),
    #{<<1:1>> := 41, <<128>> := 42, <<"sensor">> := 7} = Mixed,
    Finish = fun(Members, Outer) -> {Members, {finished, Outer}} end,
    {Members, {finished, outside}, <<" tail">>} =
        json:decode(Doc, outside, #{object_finish => Finish}),
    [{<<"sensor">>, null}, {<<"byte">>, 42}, {<<"bit">>, 41} | _] = Members,
    28 = length(Members).

dispatch_keeps_call_modes(Module, Name) ->
    Expected = #{<<"sensor">> => 7},
    Members = [{<<"sensor">>, 9}, {<<"sensor">>, 7}],
    Expected = nera_internal:json_object_map(Members),
    Expected = erlang:apply(Module, Name, [Members]),
    External = fun Module:Name/1,
    Expected = External(Members).
