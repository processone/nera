-module(code_load_file_compat).
-export([test/0]).

test() ->
    {module, ?MODULE} = code:load_file(?MODULE),
    {error, nofile} = code:load_file(nera_missing_code_fixture),
    ok.
