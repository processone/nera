-module(code_unstick_mod_compat).
-export([test/0]).

test() ->
    true = apply(code, stick_mod, [?MODULE]),
    true = code:unstick_mod(?MODULE),
    false = code:is_sticky(?MODULE),
    ok.
