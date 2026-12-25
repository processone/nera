%% EXPECT: otp_form_local_import_fun_ok
%% A local function named import: `fun import/2` is a local fun reference
%% (recon src/recon_rec.erl).
-module(otp_form_local_import_fun).
-export([test/0, import/1]).

import(Modules) when is_list(Modules) ->
    lists:foldl(fun import/2, [], Modules);
import(Module) ->
    import(Module, []).

import(Module, Acc) -> [{imported, Module} | Acc].

test() ->
    [{imported, b}, {imported, a}] = import([a, b]),
    [{imported, c}] = import(c),
    io:format("otp_form_local_import_fun_ok~n"),
    ok.
