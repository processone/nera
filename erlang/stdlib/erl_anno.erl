-module(erl_anno).
-export([new/1]).

new(Line) when is_integer(Line), Line >= 0 -> Line;
new({Line, Column} = Location) when is_integer(Line), Line >= 0,
                                  is_integer(Column), Column >= 1 -> Location;
new(Location) -> erlang:error(badarg, [Location]).
