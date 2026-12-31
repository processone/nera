-module(code_load_binary_compat).
-export([test/0]).

test() ->
    {error, badfile} = code:load_binary(nera_missing_code_fixture, "invalid.beam", <<1, 2, 3>>),
    ok.
