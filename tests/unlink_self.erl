-module(unlink_self).
-export([test/0]).

%% EXPECT: unlink_self_ok

%% Unlinking the calling process returns true and lets it continue, as on BEAM.
test() ->
    true = unlink(self()),
    io:format("unlink_self_ok~n").
