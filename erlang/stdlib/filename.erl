%% Project-owned subset of filename. No OTP implementation is vendored.
-module(filename).
-export([basename/1, extension/1, flatten/1]).
-export([absname/1, basename/2, dirname/1, join/1, join/2, pathtype/1,
         rootname/1, split/1]).

%% The final path component. A binary drops every empty component; a string
%% drops only one trailing slash, so "a//" gives [] while <<"a//">> gives <<"a">>.
basename(Name) when is_binary(Name) ->
    case [Part || Part <- binary:split(Name, <<"/">>, [global]), Part =/= <<>>] of
        [] -> <<>>;
        Parts -> lists:last(Parts)
    end;
basename(Name) ->
    list_component(drop_trailing_slash(flatten(Name)), []).

drop_trailing_slash([$/]) -> [];
drop_trailing_slash([C | Rest]) -> [C | drop_trailing_slash(Rest)];
drop_trailing_slash([]) -> [].

%% The extension is the text from the last dot of the final path component,
%% unless that dot starts the component. Binaries give binaries; any other
%% name (atoms and nested lists, atoms inside lists included) gives a list.
extension(Name) when is_binary(Name) ->
    case scan(Name, 0, 0, none) of
        none -> <<>>;
        Pos ->
            <<_:Pos/binary, Rest/binary>> = Name,
            Rest
    end;
extension(Name) ->
    case list_component(flatten(Name), []) of
        [] -> [];
        %% Skipping the first character keeps a leading dot from counting.
        [_ | Rest] -> last_dot_list(Rest, [])
    end.

%% Position of the last dot in the final component, ignoring a dot that
%% starts the component; a slash starts a new component.
scan(<<>>, _, _, Dot) -> Dot;
scan(<<$/, Rest/binary>>, Pos, _, _) -> scan(Rest, Pos+1, Pos+1, none);
scan(<<$., Rest/binary>>, Pos, Start, Dot) ->
    case Pos =:= Start of
        true -> scan(Rest, Pos+1, Start, Dot);
        false -> scan(Rest, Pos+1, Start, Pos)
    end;
scan(<<_, Rest/binary>>, Pos, Start, Dot) -> scan(Rest, Pos+1, Start, Dot).

%% The characters after the last slash; non-integers are a function_clause.
list_component([$/ | Rest], _) -> list_component(Rest, []);
list_component([C | Rest], Acc) when is_integer(C) -> list_component(Rest, [C | Acc]);
list_component([], Acc) -> lists:reverse(Acc).

last_dot_list([], Found) -> Found;
last_dot_list([$. | Tail] = Here, _) -> last_dot_list(Tail, Here);
last_dot_list([_ | Rest], Found) -> last_dot_list(Rest, Found).

%% Atoms and nested lists become one flat character list; binaries are kept.
%% OTP's EUnit server calls it for watched paths.
flatten(Bin) when is_binary(Bin) -> Bin;
flatten(List) -> do_flatten(List, []).

do_flatten([H|T], Tail) when is_list(H) -> do_flatten(H, do_flatten(T, Tail));
do_flatten([H|T], Tail) when is_atom(H) -> atom_to_list(H) ++ do_flatten(T, Tail);
do_flatten([H|T], Tail) -> [H | do_flatten(T, Tail)];
do_flatten([], Tail) -> Tail;
do_flatten(Atom, Tail) when is_atom(Atom) -> atom_to_list(Atom) ++ flatten(Tail).

%% ---- Path splitting and joining ----------------------------------------

%% Every function takes a string, a binary or an atom and answers in the
%% same kind (a binary for a binary, otherwise a string). They work on the
%% bytes of the name.
as_list(Name) when is_binary(Name) -> binary_to_list(Name);
as_list(Name) -> flatten(Name).

as_kind(Orig, L) when is_binary(Orig) -> list_to_binary(L);
as_kind(_, L) -> L.

pathtype(Name) ->
    Path = as_list(Name),
    case os:type() of
        {win32, _} ->
            case windows_parts(Path) of
                {[], _} -> relative;
                {"/", _} -> volumerelative;
                {[_, $:], _} -> volumerelative;
                _ -> absolute
            end;
        _ -> unix_pathtype(Path)
    end.

unix_pathtype([$/ | _]) -> absolute;
unix_pathtype(_) -> relative.

windows_parts(Path) ->
    windows_root([case C of $\\ -> $/; _ -> C end || C <- Path]).

windows_root([$/, $/ | Rest]) -> {"//", Rest};
windows_root([$/ | Rest]) -> {"/", Rest};
windows_root([Drive, $:, $/ | Rest]) -> {[lower_drive(Drive), $:, $/], Rest};
windows_root([Drive, $: | Rest]) -> {[lower_drive(Drive), $:], Rest};
windows_root(Path) -> {[], Path}.

lower_drive(D) when D >= $A, D =< $Z -> D + $a - $A;
lower_drive(D) -> D.

%% split("/a//b/") -> ["/", "a", "b"]; the root is its own component.
split(Name) ->
    {Root, Rest} = case as_list(Name) of
                       [$/ | R] -> {["/"], R};
                       R -> {[], R}
                   end,
    [as_kind(Name, C) || C <- Root ++ components(Rest)].

components(L) -> [C || C <- split_slash(L, [], []), C =/= []].

split_slash([], Cur, Acc) -> lists:reverse([lists:reverse(Cur) | Acc]);
split_slash([$/ | T], Cur, Acc) -> split_slash(T, [], [lists:reverse(Cur) | Acc]);
split_slash([C | T], Cur, Acc) -> split_slash(T, [C | Cur], Acc).

%% join/1 and join/2: repeated slashes collapse, a trailing slash goes, and a
%% later absolute component discards what came before it.
join([Name]) -> as_kind(Name, normalize(as_list(Name)));
join([Name1, Name2 | Rest]) -> join([join(Name1, Name2) | Rest]).

join(Name1, Name2) ->
    Binary = is_binary(Name1) orelse is_binary(Name2),
    L1 = as_list(Name1),
    L2 = as_list(Name2),
    %% An empty first name acts as the root, as in OTP: join("", "a") is "/a".
    Out = case {L1, L2} of
              {_, [$/ | _]} -> normalize(L2);
              {[], []} -> [];
              {[], _} -> normalize([$/ | L2]);
              _ -> normalize(L1 ++ [$/ | L2])
          end,
    case Binary of
        true -> list_to_binary(Out);
        false -> Out
    end.

normalize(L) ->
    {Root, Rest} = case L of
                       [$/ | R] -> {"/", R};
                       _ -> {"", L}
                   end,
    Root ++ join_components(components(Rest)).

join_components([]) -> [];
join_components([C]) -> C;
join_components([C | T]) -> C ++ [$/ | join_components(T)].

%% Everything before the last slash, without trailing slashes:
%% dirname("/a/b/c") -> "/a/b", dirname("a/b/") -> "a/b", dirname("a") -> ".".
dirname(Name) ->
    L = as_list(Name),
    Out = case lists:splitwith(fun(C) -> C =/= $/ end, lists:reverse(L)) of
              {_, []} -> ".";
              {_, [$/ | RevBefore]} ->
                  case normalize(lists:reverse(RevBefore)) of
                      [] -> "/";
                      Dir -> Dir
                  end
          end,
    as_kind(Name, Out).

%% A trailing slash makes the last component empty, so Ext is not removed.
basename(Name, Ext) ->
    Base = basename(Name),
    B = as_list(Base),
    E = as_list(Ext),
    L = as_list(Name),
    case E =/= [] andalso L =/= [] andalso lists:last(L) =/= $/ andalso lists:suffix(E, B) of
        true -> as_kind(Name, lists:sublist(B, length(B) - length(E)));
        false -> Base
    end.

%% Drops everything from the last dot of the last component, even a leading dot.
rootname(Name) ->
    L = as_list(Name),
    {Last, Dir} = lists:splitwith(fun(C) -> C =/= $/ end, lists:reverse(L)),
    Stem = case lists:dropwhile(fun(C) -> C =/= $. end, Last) of
               [$. | Rest] -> Rest;
               [] -> Last
           end,
    as_kind(Name, lists:reverse(Stem ++ Dir)).

absname(Name) ->
    Path = as_list(Name),
    case os:type() of
        {win32, _} -> as_kind(Name, windows_absname(windows_parts(Path), Name));
        _ ->
            case unix_pathtype(Path) of
                absolute -> join([Name]);
                relative ->
                    {ok, Cwd} = file:get_cwd(),
                    join(Cwd, Name)
            end
    end.

windows_absname({[], Path}, Name) ->
    windows_join(windows_cwd(Name), Path);
windows_absname({"/", Path}, Name) ->
    {Volume, _} = windows_parts(windows_cwd(Name)),
    windows_path(Volume, join_components(components(Path)));
windows_absname({[Drive, $:], Path}, Name) ->
    Cwd = windows_cwd(Name),
    Base = case Cwd of
        [Drive, $: | _] -> Cwd;
        _ ->
            case nera_internal:drive_cwd(Drive) of
                false -> [Drive, $:, $/];
                Dir -> cwd_kind(Name, Dir)
            end
    end,
    windows_join(Base, join_components(components(Path)));
windows_absname({Root, Path}, _) ->
    windows_path(Root, Path).

windows_cwd(Name) ->
    {ok, Cwd} = file:get_cwd(),
    cwd_kind(Name, Cwd).

%% Keep the path bytes intact; the current directory arrives as Unicode text.
cwd_kind(Name, Cwd) when is_binary(Name) -> binary_to_list(unicode:characters_to_binary(Cwd));
cwd_kind(_, Cwd) -> Cwd.

windows_join(Base, Path) ->
    {Root, Rest} = windows_parts(Base ++ [$/ | Path]),
    windows_path(Root, Rest).

windows_path(Root, Path) ->
    Root ++ join_components(windows_components(split_slash(Path, [], []))).

%% OTP keeps a final dot, but a dot followed by a separator is redundant.
windows_components(["." | [_ | _] = Rest]) -> windows_components(Rest);
windows_components([[] | Rest]) -> windows_components(Rest);
windows_components([C | Rest]) -> [C | windows_components(Rest)];
windows_components([]) -> [].
