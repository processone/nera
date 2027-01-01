-module(binary_to_term_options_compat).
-export([test/0]).

test() ->
    Term = {configuration, #{storage => [enabled, 4096]}},
    Encoded = term_to_binary(Term),
    Term = binary_to_term(Encoded, [safe]),
    {Term, Used} = binary_to_term(<<Encoded/binary, 1, 2>>, [safe, used]),
    Used = byte_size(Encoded),
    try binary_to_term(Encoded, [unsupported]) of
        _ -> erlang:error(expected_badarg)
    catch error:badarg -> ok end,
    %% OTP 29 encoded this external atom in a different VM, so this program has not interned it.
    External = <<131,119,30,110,101,114,97,95,101,120,116,101,114,110,97,108,
                 95,117,110,115,101,101,110,95,108,111,103,95,101,118,101,110,116>>,
    try binary_to_term(External, [safe]) of
        _ -> erlang:error(expected_unknown_atom_error)
    catch error:badarg -> ok end.
