#!/usr/bin/env escript
%% Inventory the OTP calls made by each library's src/ tree.
%% Usage: scan.escript CORPUS_DIR OUT_TSV
%% Writes one tab-separated row per call site: kind, library, file, module,
%% function, arity. Kinds: call (remote call, fun M:F/A reference, or an
%% unqualified call to an imported or auto-imported BIF) and behaviour.
%% Only targets whose module lives under code:root_dir() are written.
%% Run with ERL_LIBS pointing at a folder of application-name symlinks so
%% include_lib/1 resolves.
main([Corpus, Out]) ->
    Root = code:root_dir(),
    Repos = lists:sort(filelib:wildcard(filename:join(Corpus, "*"))),
    IncDirs = lists:usort([filename:dirname(F) || F <- filelib:fold_files(Corpus, "\\.hrl$", true, fun(X, A) -> [X|A] end, []), not lists:member("test", filename:split(F))]),
    {ok, Fd} = file:open(Out, [write]),
    lists:foreach(fun(Repo) -> scan_repo(Repo, Root, IncDirs, Fd) end, Repos),
    file:close(Fd).

scan_repo(Repo, Root, IncDirs, Fd) ->
    Name = filename:basename(Repo),
    Files = [F || F <- filelib:fold_files(Repo, "\\.erl$", true, fun(X, A) -> [X|A] end, []),
                  lists:member("src", filename:split(F)),
                  not lists:member("deps", filename:split(F)),
                  not lists:member("_build", filename:split(F)),
                  not lists:member("test", filename:split(F)),
                  not lists:member("examples", filename:split(F))],
    lists:foreach(fun(F) -> scan_file(Name, F, Root, IncDirs, Fd) end, Files).

scan_file(Name, F, Root, IncDirs, Fd) ->
    Incs = [filename:dirname(F), filename:join(filename:dirname(filename:dirname(F)), "include") | IncDirs],
    Rel = relative(F, Name),
    case epp:parse_file(F, [{includes, Incs}, {macros, []}]) of
        {ok, Forms} ->
            Local = sets:from_list([{Fn, A} || {function, _, Fn, A, _} <- Forms]),
            Imports = lists:append([[{Fn, A, M} || {Fn, A} <- L] || {attribute, _, import, {M, L}} <- Forms]),
            Behs = [B || {attribute, _, Kind, B} <- Forms, Kind =:= behaviour orelse Kind =:= behavior],
            lists:foreach(fun(B) -> emit(Fd, behaviour, Name, Rel, B, behaviour_info, 1, Root) end, Behs),
            Calls = collect(Forms, Local, Imports, []),
            lists:foreach(fun({M, Fn, A}) -> emit(Fd, call, Name, Rel, M, Fn, A, Root) end, Calls);
        {error, E} ->
            io:format(Fd, "parse_error\t~s\t~s\t~w~n", [Name, Rel, E])
    end.

relative(F, Name) ->
    [_ | _] = Parts = lists:dropwhile(fun(P) -> P =/= Name end, filename:split(F)),
    filename:join(tl(Parts)).

emit(Fd, Kind, Name, Rel, M, Fn, A, Root) ->
    case is_otp(M, Root) of
        true -> io:format(Fd, "~s\t~s\t~s\t~s\t~s\t~w~n", [Kind, Name, Rel, M, Fn, A]);
        false -> ok
    end.

is_otp(M, Root) when is_atom(M) ->
    case code:which(M) of
        preloaded -> true;
        P when is_list(P) -> lists:prefix(Root, P);
        _ -> false
    end;
is_otp(_, _) -> false.

collect({call, _, {remote, _, {atom, _, M}, {atom, _, F}}, Args}, L, I, Acc) ->
    collect(Args, L, I, [{M, F, length(Args)} | Acc]);
collect({call, _, {atom, _, F}, Args}, L, I, Acc) ->
    A = length(Args),
    Acc1 = case sets:is_element({F, A}, L) of
               true -> Acc;
               false ->
                   case lists:keyfind(F, 1, [{Fn, Ar, M} || {Fn, Ar, M} <- I, Ar =:= A]) of
                       {_, _, M} -> [{M, F, A} | Acc];
                       false ->
                           case erl_internal:bif(F, A) of
                               true -> [{erlang, F, A} | Acc];
                               false -> Acc
                           end
                   end
           end,
    collect(Args, L, I, Acc1);
collect({'fun', _, {function, {atom, _, M}, {atom, _, F}, {integer, _, A}}}, _L, _I, Acc) ->
    [{M, F, A} | Acc];
collect(T, L, I, Acc) when is_tuple(T) ->
    collect(tuple_to_list(T), L, I, Acc);
collect([H | Tl], L, I, Acc) ->
    collect(Tl, L, I, collect(H, L, I, Acc));
collect(_, _, _, Acc) -> Acc.
