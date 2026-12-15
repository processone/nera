%% EXPECT: json_wide_objects_ok
%% Wide JSON finalization must keep the Nera decoder's first-member-wins
%% rule and callback behavior, including when a string callback changes key types.
-module(json_wide_objects).
-export([test/0]).

test() ->
    Fields = [[<<",\"reading-">>, integer_to_binary(N), <<"\":">>,
               integer_to_binary(N)] || N <- lists:seq(1, 24)],
    Payload = binary:copy(<<"retained sensor data;">>, 64),
    Doc = iolist_to_binary([<<"{\"sensor\":\"">>, Payload, <<$">>, Fields,
                            <<",\"bit\":41,\"byte\":42,\"\\u0073ensor\":null} tail">>]),
    Parent = self(),
    {Pid, Ref} = spawn_monitor(fun() ->
        {Map, outside, <<" tail">>} = json:decode(Doc, outside, #{}),
        Parent ! {decoded, Map}
    end),
    receive {'DOWN', Ref, process, Pid, normal} -> ok end,
    receive {decoded, Map} ->
        true = erlang:garbage_collect(),
        27 = map_size(Map),
        #{<<"sensor">> := Payload, <<"reading-24">> := 24} = Map
    end,
    Types = fun(<<"bit">>) -> <<1:1>>;
               (<<"byte">>) -> <<128>>;
               (String) -> String
            end,
    {Mixed, outside, <<" tail">>} = json:decode(Doc, outside, #{string => Types}),
    27 = map_size(Mixed),
    #{<<1:1>> := 41, <<128>> := 42} = Mixed,
    Finish = fun(Members, Outer) -> {Members, {finished, Outer}} end,
    {Members, {finished, outside}, <<" tail">>} =
        json:decode(Doc, outside, #{object_finish => Finish}),
    [{<<"sensor">>, null}, {<<"byte">>, 42}, {<<"bit">>, 41} | _] = Members,
    28 = length(Members),
    io:format("json_wide_objects_ok~n").
