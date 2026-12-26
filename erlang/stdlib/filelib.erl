%% Project-owned subset of filelib for Unix paths. No OTP implementation is
%% vendored.
-module(filelib).
-export([wildcard/1, wildcard/2, is_file/1, is_dir/1, is_regular/1, file_size/1,
         find_file/2, ensure_dir/1, fold_files/5]).

%% Only `*` and `?` are supported. The rest of OTP's pattern syntax raises
%% instead of being read as ordinary characters, which would silently match
%% other files.
wildcard(Pattern) when is_list(Pattern) ->
    wildcard(Pattern, ".").

%% Relative patterns are read from Cwd and their results stay relative to it.
wildcard(Pattern, Cwd) when is_list(Pattern) ->
    Flat = filename:flatten(Pattern),
    case supported(Flat) of
        true -> ok;
        false -> error({unsupported_wildcard, Flat})
    end,
    [First | Rest] = split(Flat),
    Found = case First of
        "/" when Rest =:= [] -> ["/"];
        "/" -> expand(Cwd, "/", Rest);
        _ -> expand(Cwd, "", [First | Rest])
    end,
    lists:sort(Found).

supported([$*, $* | _]) -> false;
supported([C | _]) when C =:= $[; C =:= ${; C =:= $\\ -> false;
supported([_ | Rest]) -> supported(Rest);
supported([]) -> true.

%% As filename:split/1: repeated slashes and "." components disappear, and an
%% absolute path starts with "/".
split([]) -> [];
split(Path) ->
    Parts = [Part || Part <- components(Path, [], []), Part =/= [], Part =/= "."],
    case Path of
        [$/ | _] -> ["/" | Parts];
        _ when Parts =:= [] -> ["."];
        _ -> Parts
    end.

components([$/ | Rest], Part, Parts) ->
    components(Rest, [], [lists:reverse(Part) | Parts]);
components([C | Rest], Part, Parts) ->
    components(Rest, [C | Part], Parts);
components([], Part, Parts) ->
    lists:reverse([lists:reverse(Part) | Parts]).

expand(Cwd, Base, [Part | Rest]) ->
    case lists:member($*, Part) orelse lists:member($?, Part) of
        true ->
            Matches = [join(Base, Name) || Name <- names(Cwd, Base), matches(Part, Name)],
            case Rest of
                [] -> Matches;
                _ -> lists:append([expand(Cwd, Match, Rest) || Match <- Matches])
            end;
        false when Rest =:= [] ->
            Path = join(Base, Part),
            case exists(Cwd, Base, Part, Path) of
                true -> [Path];
                false -> []
            end;
        false ->
            expand(Cwd, join(Base, Part), Rest)
    end.

join("", Name) -> Name;
join("/", Name) -> [$/ | Name];
join(Base, Name) -> Base ++ [$/ | Name].

%% A path as the file system sees it: relative ones are read from Cwd.
real(_Cwd, [$/ | _] = Path) -> Path;
real(Cwd, "") -> Cwd;
real(".", Path) -> Path;
real(Cwd, Path) -> join(Cwd, Path).

names(Cwd, Base) ->
    case file:list_dir(real(Cwd, Base)) of
        {ok, Names} -> Names;
        {error, _} -> []
    end.

%% Asking about the path itself follows the file system's own case rules. A
%% dangling symbolic link reads as enoent yet still counts, so its parent's
%% listing decides then.
exists(Cwd, Base, Name, Path) ->
    case file:list_dir(real(Cwd, Path)) of
        {ok, _} -> true;
        {error, enoent} -> lists:member(Name, names(Cwd, Base));
        {error, enotdir} ->
            case file:list_dir(real(Cwd, Base)) of
                {error, Reason} when Reason =:= enotdir; Reason =:= enoent -> false;
                _ -> true
            end;
        {error, eacces} -> true;
        {error, _} -> false
    end.

matches([$* | Pattern], Name) ->
    matches(Pattern, Name) orelse
        (Name =/= [] andalso matches([$* | Pattern], tl(Name)));
matches([$? | Pattern], [_ | Name]) -> matches(Pattern, Name);
matches([C | Pattern], [C | Name]) -> matches(Pattern, Name);
matches([], []) -> true;
matches(_, _) -> false.

%% ---------------------------------------------------------------------------
%% Queries
%% ---------------------------------------------------------------------------

is_file(Name) ->
    case file:read_file_info(Name, [{time, posix}]) of
        {ok, _} -> true;
        {error, _} -> false
    end.

is_dir(Name) ->
    case file:read_file_info(Name, [{time, posix}]) of
        {ok, Info} -> element(3, Info) =:= directory;
        {error, _} -> false
    end.

is_regular(Name) ->
    case file:read_file_info(Name, [{time, posix}]) of
        {ok, Info} -> element(3, Info) =:= regular;
        {error, _} -> false
    end.

%% The size in bytes; 0 for a name that cannot be read.
file_size(Name) ->
    case file:read_file_info(Name, [{time, posix}]) of
        {ok, Info} -> element(2, Info);
        {error, _} -> 0
    end.

%% find_file(Name, Dir) -> {ok, Path} | {error, not_found}
%% An absolute Name is looked up as it is; otherwise Dir is searched with the
%% name's ".." components applied to it.
find_file(Name, Dir) ->
    Path = case Name of
        [$/ | _] -> Name;
        _ -> join(Dir, Name)
    end,
    case is_file(Path) of
        true -> {ok, Path};
        false -> {error, not_found}
    end.

%% ensure_dir(Name) -> ok | {error, Reason}
%% Creates the directories above Name; a name ending in "/" is a directory too.
ensure_dir(Name) ->
    Flat = filename:flatten(Name),
    case parent(Flat) of
        "" -> ok;
        "/" -> ok;
        Dir ->
            case is_dir(Dir) of
                true -> ok;
                false ->
                    %% OTP ignores the parent's result and lets make_dir report the
                    %% real cause, such as enotdir for a file in the path.
                    _ = ensure_dir(Dir),
                    case file:make_dir(Dir) of
                        {error, eexist} = Exists ->
                            %% Another process may have made it, but a file is no directory.
                            case is_dir(Dir) of
                                true -> ok;
                                false -> Exists
                            end;
                        Other -> Other
                    end
            end
    end.

%% The path without its last component, as filename:dirname/1 gives for
%% relative names ("" where it has none).
parent(Path) ->
    Trimmed = trim_slashes(Path),
    case lists:reverse(Trimmed) of
        [] -> case Path of [$/ | _] -> "/"; _ -> "" end;
        Rev ->
            case lists:dropwhile(fun(C) -> C =/= $/ end, Rev) of
                [] -> "";
                Dir -> trim_slashes(lists:reverse(Dir), absolute(Path))
            end
    end.

absolute([$/ | _]) -> true;
absolute(_) -> false.

trim_slashes(Path) -> trim_slashes(Path, false).

trim_slashes(Path, KeepRoot) ->
    case lists:reverse(Path) of
        [$/ | Rest] when Rest =/= [] -> trim_slashes(lists:reverse(Rest), KeepRoot);
        [$/] when KeepRoot -> "/";
        _ -> Path
    end.

%% ---------------------------------------------------------------------------
%% fold_files
%% ---------------------------------------------------------------------------

%% fold_files(Dir, RegExp, Recursive, Fun, Acc) calls Fun(Path, Acc) for each
%% file in Dir whose own name matches RegExp, descending when Recursive is true.
fold_files(Dir, RegExp, Recursive, Fun, Acc) when is_function(Fun, 2) ->
    %% re takes UTF-8 binaries; a character list holds code points.
    {ok, Pattern} = re:compile(unicode:characters_to_binary(RegExp), [unicode]),
    fold_dir(filename:flatten(Dir), Pattern, Recursive, Fun, Acc).

fold_dir(Dir, Pattern, Recursive, Fun, Acc) ->
    case file:list_dir(Dir) of
        {ok, Names} -> fold_names(Names, Dir, Pattern, Recursive, Fun, Acc);
        {error, _} -> Acc
    end.

fold_names([], _, _, _, _, Acc) -> Acc;
fold_names([Name | Rest], Dir, Pattern, Recursive, Fun, Acc) ->
    Path = join(Dir, Name),
    %% element(3) of a #file_info{} is its type; links are followed.
    Type = case file:read_file_info(Path) of
        {ok, Info} -> element(3, Info);
        {error, _} -> other
    end,
    Acc1 = case Type of
        directory when Recursive -> fold_dir(Path, Pattern, Recursive, Fun, Acc);
        regular ->
            case re:run(unicode:characters_to_binary(Name), Pattern, [{capture, none}]) of
                match -> Fun(Path, Acc);
                nomatch -> Acc
            end;
        _ -> Acc
    end,
    fold_names(Rest, Dir, Pattern, Recursive, Fun, Acc1).
