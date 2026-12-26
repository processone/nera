-module(erl_anno).
-export([new/1, is_anno/1, line/1, location/1, set_line/2, set_generated/2]).

new(Line) when is_integer(Line), Line >= 0 -> Line;
new({Line, Column} = Location) when is_integer(Line), Line >= 0,
                                  is_integer(Column), Column >= 1 -> Location;
new(Location) -> erlang:error(badarg, [Location]).

%% An annotation is a location (Line or {Line, Column}) or a list of
%% {location, L}, {file, F}, {generated, B}, {record, B} and {text, T}.
is_anno(Line) when is_integer(Line) -> Line >= 0;
is_anno({Line, Col}) -> is_integer(Line) andalso Line >= 0 andalso is_integer(Col) andalso Col >= 1;
is_anno([_ | _] = Items) -> lists:all(fun is_item/1, Items);
is_anno(_) -> false.

is_item({location, L}) -> is_anno(L) andalso not is_list(L);
is_item({file, F}) -> is_list(F);
is_item({generated, B}) -> is_boolean(B);
is_item({record, B}) -> is_boolean(B);
is_item({text, T}) -> is_list(T);
is_item(_) -> false.

location(Anno) when is_list(Anno) ->
    case lists:keyfind(location, 1, Anno) of
        {location, L} -> L;
        false -> 0
    end;
location(Anno) -> Anno.

line(Anno) ->
    case location(Anno) of
        {Line, _} -> Line;
        Line -> Line
    end.

set_line(Line, Anno) when is_list(Anno) ->
    put_item(location, with_line(Line, location(Anno)), Anno);
set_line(Line, Anno) -> with_line(Line, Anno).

with_line(Line, {_, Col}) -> {Line, Col};
with_line(Line, _) -> Line.

set_generated(true, Anno) -> put_item(generated, true, as_list(Anno));
set_generated(false, Anno) -> drop_item(generated, as_list(Anno)).

as_list(Anno) when is_list(Anno) -> Anno;
as_list(Loc) -> [{location, Loc}].

%% Replaces in place or goes first; a list that is only a location collapses.
put_item(Key, Value, Items) ->
    New = case lists:keymember(Key, 1, Items) of
              true -> lists:keyreplace(Key, 1, Items, {Key, Value});
              false -> [{Key, Value} | Items]
          end,
    collapse(New).

drop_item(Key, Items) -> collapse(lists:keydelete(Key, 1, Items)).

collapse([{location, L}]) -> L;
collapse([]) -> 0;
collapse(Items) -> Items.
