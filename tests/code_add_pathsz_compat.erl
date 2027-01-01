-module(code_add_pathsz_compat).
-export([test/0]).

test() ->
    ok = code:add_pathsz(["nera_missing_code_directory", "tests"]),
    true = lists:member("tests", code:get_path()),
    false = lists:member("nera_missing_code_directory", code:get_path()),
    ok.
