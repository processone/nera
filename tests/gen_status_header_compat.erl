-module(gen_status_header_compat).
-export([test/0]).

test() ->
    "Status for generic server cache_worker" =
        gen:format_status_header("Status for generic server", cache_worker),
    "State name with spaces" = gen:format_status_header("State", 'name with spaces'),
    "Status " ++ PidText = gen:format_status_header("Status", self()),
    PidText = lists:flatten(io_lib:format("~p", [self()])),
    {"Status", {via, registry, cache_worker}} =
        gen:format_status_header("Status", {via, registry, cache_worker}),
    ok.
