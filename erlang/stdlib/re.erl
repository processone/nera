%% Regular expressions over the runtime's matching engine. The engine's
%% syntax is close to PCRE's but not identical: it has lookaround and
%% backreferences, but not recursion, possessive quantifiers' full range,
%% or PCRE's newline and bsr options, which are accepted and ignored. Unlike
%% PCRE, `$` without the multiline option matches only at the very end.
-module(re).
-export([compile/1, compile/2, run/2, run/3, split/2, split/3, replace/3, replace/4, inspect/2]).

-define(CASELESS, 1).
-define(MULTILINE, 2).
-define(DOTALL, 4).
-define(EXTENDED, 8).
-define(UNGREEDY, 16).
-define(UNICODE, 32).
-define(ANCHORED, 64).

%%% Compiling

compile(Regex) -> compile(Regex, []).

compile(Regex, Options) when is_list(Options) ->
    Source = iolist_to_binary_checked(Regex),
    Flags = flags(Options, 0),
    case nera_internal:re_info(Source, Flags band bnot ?ANCHORED) of
        {Groups, _Names} ->
            Unicode = case Flags band ?UNICODE of 0 -> 0; _ -> 1 end,
            {ok, {re_pattern, Groups, Unicode, 0, <<Flags:16, Source/binary>>}};
        Message when is_binary(Message) ->
            {error, {binary_to_list(Message), 0}}
    end;
compile(_, _) -> erlang:error(badarg).

flags([], Acc) -> Acc;
flags([caseless | T], Acc) -> flags(T, Acc bor ?CASELESS);
flags([multiline | T], Acc) -> flags(T, Acc bor ?MULTILINE);
flags([dotall | T], Acc) -> flags(T, Acc bor ?DOTALL);
flags([extended | T], Acc) -> flags(T, Acc bor ?EXTENDED);
flags([ungreedy | T], Acc) -> flags(T, Acc bor ?UNGREEDY);
flags([unicode | T], Acc) -> flags(T, Acc bor ?UNICODE);
flags([ucp | T], Acc) -> flags(T, Acc bor ?UNICODE);
flags([anchored | T], Acc) -> flags(T, Acc bor ?ANCHORED);
flags([_ | T], Acc) -> flags(T, Acc).

iolist_to_binary_checked(Data) ->
    try iolist_to_binary(Data)
    catch error:_ -> erlang:error(badarg)
    end.

%% A compiled pattern, or a source that is compiled with the run's options.
prepare({re_pattern, _, _, _, <<Flags:16, Source/binary>>}, Options) ->
    {Source, Flags bor flags(Options, 0)};
prepare(Regex, Options) ->
    Source = iolist_to_binary_checked(Regex),
    Flags = flags(Options, 0),
    case nera_internal:re_info(Source, Flags band bnot ?ANCHORED) of
        Message when is_binary(Message) -> erlang:error(badarg);
        _ -> {Source, Flags}
    end.

inspect({re_pattern, Groups, _, _, <<Flags:16, Source/binary>>}, namelist) ->
    {Groups, Names} = nera_internal:re_info(Source, Flags band bnot ?ANCHORED),
    [Name || {Name, _} <- lists:keysort(2, Names)];
inspect(_, _) -> erlang:error(badarg).

%%% Running

run(Subject, Regex) -> run(Subject, Regex, []).

run(Subject, Regex, Options) when is_list(Options) ->
    SubjectBin = iolist_to_binary_checked(Subject),
    {Source, Flags} = prepare(Regex, Options),
    Global = lists:member(global, Options),
    Offset = case lists:keyfind(offset, 1, Options) of
                 {offset, N} when is_integer(N), N >= 0 -> N;
                 false -> 0;
                 _ -> erlang:error(badarg)
             end,
    Capture = capture_option(Options),
    {_, Names} = nera_internal:re_info(Source, Flags band bnot ?ANCHORED),
    Unicode = Flags band ?UNICODE =/= 0,
    case Global of
        false ->
            case exec(Source, Flags, SubjectBin, Offset) of
                false -> nomatch;
                Ranges -> shape(Capture, Ranges, Names, SubjectBin, Unicode)
            end;
        true ->
            case all_matches(Source, Flags, SubjectBin, Offset, Unicode, []) of
                [] -> nomatch;
                Matches ->
                    case Capture of
                        {none, _} -> match;
                        _ -> {match, [shape_list(Capture, R, Names, SubjectBin, Unicode) || R <- Matches]}
                    end
            end
    end;
run(_, _, _) -> erlang:error(badarg).

exec(Source, Flags, Subject, Offset) ->
    nera_internal:re_exec(Source, Flags, Subject, Offset).

%% Every successive match; after an empty match the search resumes one
%% character on, so it cannot match the same place again.
all_matches(Source, Flags, Subject, Offset, Unicode, Acc) ->
    case Offset =< byte_size(Subject) andalso exec(Source, Flags, Subject, Offset) of
        false -> lists:reverse(Acc);
        [{Start, Len} | _] = Ranges ->
            Next = case Len of
                       0 -> Start + char_size(Subject, Start, Unicode);
                       _ -> Start + Len
                   end,
            all_matches(Source, Flags, Subject, Next, Unicode, [Ranges | Acc])
    end.

char_size(Subject, At, true) when At < byte_size(Subject) ->
    case binary:at(Subject, At) of
        B when B < 16#80 -> 1;
        B when B < 16#E0 -> 2;
        B when B < 16#F0 -> 3;
        _ -> 4
    end;
char_size(_, _, _) -> 1.

capture_option(Options) ->
    case lists:keyfind(capture, 1, Options) of
        false -> {all, index};
        {capture, Spec} -> {Spec, index};
        {capture, Spec, Type} when Type =:= index; Type =:= list; Type =:= binary -> {Spec, Type};
        _ -> erlang:error(badarg)
    end.

shape({none, _}, _, _, _, _) -> match;
shape(Capture, Ranges, Names, Subject, Unicode) ->
    {match, shape_list(Capture, Ranges, Names, Subject, Unicode)}.

shape_list({Spec, Type}, Ranges, Names, Subject, Unicode) ->
    Picked = case Spec of
                 all -> trim_unset(Ranges);
                 all_but_first -> trim_unset(tl(Ranges));
                 first -> [hd(Ranges)];
                 all_names -> [pick(Index, Ranges) || {_, Index} <- lists:keysort(2, Names)];
                 Items when is_list(Items) -> [pick(item_index(Item, Names), Ranges) || Item <- Items];
                 _ -> erlang:error(badarg)
             end,
    [value(Type, Range, Subject, Unicode) || Range <- Picked].

%% PCRE reports no trailing groups that did not take part in the match.
trim_unset(Ranges) ->
    lists:reverse(lists:dropwhile(fun({-1, _}) -> true; (_) -> false end, lists:reverse(Ranges))).

pick(Index, Ranges) when Index < length(Ranges) -> lists:nth(Index + 1, Ranges);
pick(_, _) -> {-1, 0}.

item_index(Index, _) when is_integer(Index), Index >= 0 -> Index;
item_index(Name, Names) when is_atom(Name) -> item_index(atom_to_list(Name), Names);
item_index(Name, Names) when is_list(Name) ->
    case lists:keyfind(list_to_binary(Name), 1, Names) of
        {_, Index} -> Index;
        false -> erlang:error(badarg)
    end;
item_index(Name, Names) when is_binary(Name) ->
    case lists:keyfind(Name, 1, Names) of
        {_, Index} -> Index;
        false -> erlang:error(badarg)
    end;
item_index(_, _) -> erlang:error(badarg).

value(index, Range, _, _) -> Range;
value(Type, {-1, _}, _, _) -> unset(Type);
value(binary, {Start, Len}, Subject, _) -> binary:part(Subject, Start, Len);
value(list, {Start, Len}, Subject, Unicode) ->
    Part = binary:part(Subject, Start, Len),
    case Unicode of
        true -> unicode:characters_to_list(Part);
        false -> binary_to_list(Part)
    end.

unset(list) -> [];
unset(binary) -> <<>>.

%%% Splitting

split(Subject, Regex) -> split(Subject, Regex, []).

split(Subject, Regex, Options) when is_list(Options) ->
    SubjectBin = iolist_to_binary_checked(Subject),
    {Source, Flags} = prepare(Regex, Options),
    Unicode = Flags band ?UNICODE =/= 0,
    Parts = case lists:keyfind(parts, 1, Options) of
                {parts, infinity} -> infinity;
                {parts, N} when is_integer(N), N > 0 -> N;
                {parts, 0} -> infinity;
                false -> infinity;
                _ -> erlang:error(badarg)
            end,
    Matches = [M || M = [{Start, Len} | _] <- all_matches(Source, Flags, SubjectBin, 0, Unicode, []),
                    not (Start =:= 0 andalso Len =:= 0)],
    Group = lists:member(group, Options),
    Pieces = cut(Matches, SubjectBin, 0, Parts, Group, Unicode, []),
    Trimmed = case lists:member(trim, Options) of
                  true -> trim_empty(Pieces);
                  false -> Pieces
              end,
    split_return(Options, Trimmed, Unicode);
split(_, _, _) -> erlang:error(badarg).

cut(Matches, Subject, From, Parts, Group, _, Acc) when Parts =:= 1; Matches =:= [] ->
    Last = binary:part(Subject, From, byte_size(Subject) - From),
    lists:reverse([case Group of true -> [Last]; false -> Last end | Acc]);
cut([[{Start, Len} | Groups] | Rest], Subject, From, Parts, Group, Unicode, Acc) ->
    Piece = binary:part(Subject, From, Start - From),
    Extra = [value(binary, G, Subject, Unicode) || G <- trim_unset(Groups)],
    NewParts = case Parts of infinity -> infinity; _ -> Parts - 1 end,
    Added = case Group of
                true -> [[Piece | Extra]];
                false -> [Piece | Extra]
            end,
    cut(Rest, Subject, Start + Len, NewParts, Group, Unicode, lists:reverse(Added) ++ Acc).

trim_empty(Pieces) ->
    lists:reverse(lists:dropwhile(fun(P) -> P =:= <<>> end, lists:reverse(Pieces))).

split_return(Options, Pieces, Unicode) ->
    case lists:keyfind(return, 1, Options) of
        {return, list} -> [to_list(P, Unicode) || P <- Pieces];
        _ -> Pieces
    end.

to_list(Binary, true) -> unicode:characters_to_list(Binary);
to_list(Binary, false) -> binary_to_list(Binary).

%%% Replacing

replace(Subject, Regex, Replacement) -> replace(Subject, Regex, Replacement, []).

replace(Subject, Regex, Replacement, Options) when is_list(Options) ->
    SubjectBin = iolist_to_binary_checked(Subject),
    {Source, Flags} = prepare(Regex, Options),
    Unicode = Flags band ?UNICODE =/= 0,
    Template = iolist_to_binary_checked(Replacement),
    Matches = case lists:member(global, Options) of
                  true -> all_matches(Source, Flags, SubjectBin, 0, Unicode, []);
                  false ->
                      case exec(Source, Flags, SubjectBin, 0) of
                          false -> [];
                          Ranges -> [Ranges]
                      end
              end,
    {Pieces, Tail} = replace_pieces(Matches, SubjectBin, Template, 0, []),
    replace_return(Options, Pieces, Tail, Unicode);
replace(_, _, _, _) -> erlang:error(badarg).

replace_pieces([], Subject, _, From, Acc) ->
    {lists:reverse(Acc), binary:part(Subject, From, byte_size(Subject) - From)};
replace_pieces([[{Start, Len} | _] = Ranges | Rest], Subject, Template, From, Acc) ->
    Before = binary:part(Subject, From, Start - From),
    Text = expand(Template, Ranges, Subject, []),
    replace_pieces(Rest, Subject, Template, Start + Len, [Text, Before | Acc]).

%% `&` is the whole match, `\N` and `\g{N}` a group, and a backslash quotes
%% the next character.
expand(<<>>, _, _, Acc) -> iolist_to_binary(lists:reverse(Acc));
expand(<<$\\, $g, ${, Rest/binary>>, Ranges, Subject, Acc) ->
    {Digits, After} = digits(Rest, []),
    case After of
        <<$}, After1/binary>> -> expand(After1, Ranges, Subject, [group(Digits, Ranges, Subject) | Acc]);
        _ -> expand(Rest, Ranges, Subject, [<<"\\g{">> | Acc])
    end;
expand(<<$\\, C, Rest/binary>>, Ranges, Subject, Acc) when C >= $0, C =< $9 ->
    {Digits, After} = digits(<<C, Rest/binary>>, []),
    expand(After, Ranges, Subject, [group(Digits, Ranges, Subject) | Acc]);
expand(<<$\\, C, Rest/binary>>, Ranges, Subject, Acc) -> expand(Rest, Ranges, Subject, [<<C>> | Acc]);
expand(<<$&, Rest/binary>>, Ranges, Subject, Acc) -> expand(Rest, Ranges, Subject, [group([$0], Ranges, Subject) | Acc]);
expand(<<C, Rest/binary>>, Ranges, Subject, Acc) -> expand(Rest, Ranges, Subject, [<<C>> | Acc]).

digits(<<C, Rest/binary>>, Acc) when C >= $0, C =< $9 -> digits(Rest, [C | Acc]);
digits(Rest, Acc) -> {lists:reverse(Acc), Rest}.

group(Digits, Ranges, Subject) ->
    case pick(list_to_integer(Digits), Ranges) of
        {-1, _} -> <<>>;
        {Start, Len} -> binary:part(Subject, Start, Len)
    end.

replace_return(Options, Pieces, Tail, Unicode) ->
    case lists:keyfind(return, 1, Options) of
        {return, binary} -> iolist_to_binary(Pieces ++ [Tail]);
        {return, list} -> to_list(iolist_to_binary(Pieces ++ [Tail]), Unicode);
        _ -> Pieces ++ Tail
    end.
