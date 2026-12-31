-module(code_delete_compat).
-export([test/0]).

test() ->
    false = code:delete(nera_missing_code_fixture),
    ok.
