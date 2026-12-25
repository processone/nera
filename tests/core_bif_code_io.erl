%% EXPECT: core_bif_code_io_ok
%% Regression for the code, io and init calls added in NERA-719; expected
%% values for the ones that do not depend on how the program is linked were
%% checked against BEAM.
-module(core_bif_code_io).
-export([test/0]).

test() ->
    {module, lists} = code:ensure_loaded(lists),
    {error, nofile} = code:ensure_loaded(no_such_module_x),
    {file, _} = code:is_loaded(lists),
    false = code:is_loaded(no_such_module_x),
    non_existing = code:which(no_such_module_x),
    true = is_atom(code:which(lists)) orelse is_list(code:which(lists)),
    {error, bad_name} = code:lib_dir(no_such_app_x),
    {error, bad_name} = code:priv_dir(no_such_app_x),
    {error, bad_name} = code:lib_dir(no_such_app_x, include),
    ok = io:format(standard_io, "~s-~p~n", ["a", b]),
    ok = io:fwrite(standard_io, "~w~n", [c]),
    ok = io:put_chars(standard_io, "chars\n"),
    ok = io:format(standard_error, "to stderr~n", []),
    Dev = spawn_link(fun device/0),
    ok = io:format(Dev, "x~p", [1]),
    Dev ! {report, self()},
    receive {got, "x1"} -> ok end,
    [] = [A || A <- init:get_plain_arguments(), A =:= none],
    "no such file or directory" = erl_posix_msg:message(enoent),
    "connection refused" = erl_posix_msg:message(econnrefused),
    "unknown POSIX error: not_an_error" = erl_posix_msg:message(not_an_error),
    ok = error_logger:start(),
    MS = ets:match_spec_compile([{{'$1', '$2'}, [{'>', '$2', 1}], ['$1']}]),
    [b, c] = ets:match_spec_run([{a, 1}, {b, 2}, {c, 3}], MS),
    true = is_list(lists:flatten(erl_error:format_exception(error, badarg, [{m, f, 1, []}]))),
    io:format("core_bif_code_io_ok~n").

device() -> device_loop([]).

device_loop(Acc) ->
    receive
        {io_request, From, Ref, {put_chars, _, Chars}} ->
            From ! {io_reply, Ref, ok},
            device_loop(Acc ++ lists:flatten(io_lib:format("~s", [Chars])));
        {io_request, From, Ref, {put_chars, _, M, F, A}} ->
            From ! {io_reply, Ref, ok},
            device_loop(Acc ++ lists:flatten(io_lib:format("~s", [apply(M, F, A)])));
        {report, To} -> To ! {got, Acc}
    end.
