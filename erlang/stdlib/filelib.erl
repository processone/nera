%% Project-owned subset of filelib for Unix paths. No OTP implementation is
%% vendored.
-module(filelib).
-export([wildcard/1]).

%% Only `*` and `?` are supported. The rest of OTP's pattern syntax raises
%% instead of being read as ordinary characters, which would silently match
%% other files.
wildcard(Pattern) when is_list(Pattern) ->
    Flat = filename:flatten(Pattern),
    case supported(Flat) of
        true -> ok;
        false -> error({unsupported_wildcard, Flat})
    end,
    [First | Rest] = split(Flat),
    Found = case First of
        "/" when Rest =:= [] -> ["/"];
        "/" -> expand("/", Rest);
        _ -> expand("", [First | Rest])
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

expand(Base, [Part | Rest]) ->
    case lists:member($*, Part) orelse lists:member($?, Part) of
        true ->
            Matches = [join(Base, Name) || Name <- names(Base), matches(Part, Name)],
            case Rest of
                [] -> Matches;
                _ -> lists:append([expand(Match, Rest) || Match <- Matches])
            end;
        false when Rest =:= [] ->
            Path = join(Base, Part),
            case exists(Base, Part, Path) of
                true -> [Path];
                false -> []
            end;
        false ->
            expand(join(Base, Part), Rest)
    end.

join("", Name) -> Name;
join("/", Name) -> [$/ | Name];
join(Base, Name) -> Base ++ [$/ | Name].

names(Base) ->
    case file:list_dir(directory(Base)) of
        {ok, Names} -> Names;
        {error, _} -> []
    end.

directory("") -> ".";
directory(Base) -> Base.

%% Asking about the path itself follows the file system's own case rules. A
%% dangling symbolic link reads as enoent yet still counts, so its parent's
%% listing decides then.
exists(Base, Name, Path) ->
    case file:list_dir(Path) of
        {ok, _} -> true;
        {error, enoent} -> lists:member(Name, names(Base));
        {error, enotdir} ->
            case file:list_dir(directory(Base)) of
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
