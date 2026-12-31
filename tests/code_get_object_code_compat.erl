-module(code_get_object_code_compat).
-export([test/0]).

test() ->
    error = code:get_object_code(nera_missing_code_fixture),
    ok.
