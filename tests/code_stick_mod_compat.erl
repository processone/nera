-module(code_stick_mod_compat).
-export([test/0]).

test() ->
    true = code:stick_mod(?MODULE),
    true = code:is_sticky(?MODULE),
    true = apply(code, unstick_mod, [?MODULE]),
    ok.
