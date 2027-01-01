-module(code_objfile_extension_compat).
-export([test/0]).

test() ->
    ".beam" = code:objfile_extension(),
    ok.
