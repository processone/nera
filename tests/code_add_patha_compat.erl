-module(code_add_patha_compat).
-export([test/0]).

test() ->
    true = code:add_patha("tests"),
    "tests" = hd(code:get_path()),
    {error, bad_directory} = code:add_patha("nera_missing_code_directory"),
    ok.
