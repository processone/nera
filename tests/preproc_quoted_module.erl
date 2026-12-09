-module('preproc_quoted_module').
-export([test/0, hello/0]).

%% In a module declared with a quoted name, ?MODULE is the atom itself, as
%% epp substitutes it: preproc_quoted_module, not '\'preproc_quoted_module\''.
test() ->
    preproc_quoted_module = ?MODULE,
    "preproc_quoted_module" = atom_to_list(?MODULE),
    true = is_me(preproc_quoted_module),
    hi = ?MODULE:hello(),
    hi = (fun ?MODULE:hello/0)(),
    hi = apply(?MODULE, hello, []),
    true = register(?MODULE, self()),
    Self = self(),
    Self = whereis(preproc_quoted_module),
    true = unregister(preproc_quoted_module),
    ok.

hello() -> hi.

is_me(?MODULE) -> true;
is_me(_) -> false.
