-module(stdin_driver).
-export([test/0]).

test() ->
    {ok, [{atom,1,alpha},{dot,1}], 1} = io:scan_erl_exprs(standard_io, "", 1),
    "remaining text\n" = io:get_line(standard_io, ""),
    ok.
