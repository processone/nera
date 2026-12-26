%% Project-owned string functions. No OTP source is vendored.
%%
%% lowercase/1, uppercase/1, slice/3 and trim/3 are native (grapheme aware
%% where OTP is); the functions below work on codepoints, so a combining
%% sequence counts as several characters in length/1, find/3, split/3 and
%% friends. Binary input gives binary results and any other chardata gives a
%% flat list, which is valid chardata where OTP returns a nested list.
-module(string).
-export([length/1, len/1, casefold/1, titlecase/1, equal/3, equal/4,
         find/2, find/3, join/2, lexemes/2, prefix/2, replace/3, replace/4,
         slice/2, split/2, split/3, trim/1, trim/2,
         concat/2, copies/2,
         centre/2, centre/3, chars/2, chars/3, chr/2, rchr/2, str/2, rstr/2,
         cspan/2, span/2, left/2, left/3, right/2, right/3,
         strip/1, strip/2, strip/3, sub_string/2, sub_string/3,
         sub_word/2, sub_word/3, substr/2, substr/3,
         to_float/1, to_integer/1, to_lower/1, to_upper/1,
         tokens/2, words/1, words/2]).

%% Unicode White_Space; "\r\n" is one grapheme and counts as whitespace too.
whitespace() ->
    [[$\r, $\n], 9, 10, 11, 12, 13, 32, 16#85, 16#A0, 16#1680,
     16#2000, 16#2001, 16#2002, 16#2003, 16#2004, 16#2005, 16#2006,
     16#2007, 16#2008, 16#2009, 16#200A, 16#2028, 16#2029, 16#202F,
     16#205F, 16#3000].

cps(S) ->
    case unicode:characters_to_list(S) of
        L when is_list(L) -> L;
        _ -> erlang:error(badarg, [S])
    end.

back(Orig, L) when is_binary(Orig) -> unicode:characters_to_binary(L);
back(_, L) -> L.

length(S) -> erlang:length(cps(S)).

%% Old API: only flat lists of characters.
len(S) -> erlang:length(S).

casefold(S) -> string:lowercase(S).

titlecase(S) ->
    case cps(S) of
        [] -> back(S, []);
        [C | Rest] -> back(S, string:uppercase([C]) ++ Rest)
    end.

equal(A, B, IgnoreCase) -> equal(A, B, IgnoreCase, none).

%% Normalization forms are not applied: every form compares codepoints.
equal(A, B, IgnoreCase, Norm) when is_boolean(IgnoreCase),
                                   (Norm =:= none orelse Norm =:= nfc orelse
                                    Norm =:= nfd orelse Norm =:= nfkc orelse
                                    Norm =:= nfkd) ->
    case IgnoreCase of
        true -> cps(string:lowercase(cps(A))) =:= cps(string:lowercase(cps(B)));
        false -> cps(A) =:= cps(B)
    end.

%% First position where Pat occurs in S: {Before, FromMatch} or nomatch.
locate(S, Pat) -> locate(S, Pat, []).
locate([], _, _) -> nomatch;
locate([_ | T] = S, Pat, Acc) ->
    case lists:prefix(Pat, S) of
        true -> {lists:reverse(Acc), S};
        false -> locate(T, Pat, [hd(S) | Acc])
    end.

find(S, Pat) -> find(S, Pat, leading).

find(S, Pat, Where) when Where =:= leading; Where =:= trailing ->
    P = cps(Pat),
    case P of
        [] -> S;
        _ -> find_in(S, cps(S), P, Where)
    end.

find_in(S, L, P, leading) ->
    case locate(L, P) of
        nomatch -> nomatch;
        {_, From} -> back(S, From)
    end;
find_in(S, L, P, trailing) ->
    case locate(lists:reverse(L), lists:reverse(P)) of
        nomatch -> nomatch;
        {RevAfter, _} ->
            %% RevAfter holds what follows the last match, reversed.
            back(S, lists:nthtail(erlang:length(L) - erlang:length(RevAfter) - erlang:length(P), L))
    end.

join([], Sep) when is_list(Sep) -> [];
join([H | T], Sep) -> H ++ lists:append([Sep ++ X || X <- T]).

lexemes(S, Seps) when is_list(Seps) ->
    SepCps = [C || C <- cps(Seps)],
    [back(S, W) || W <- lex(cps(S), SepCps, [], []), W =/= []].

lex([], _, Cur, Acc) -> lists:reverse([lists:reverse(Cur) | Acc]);
lex([C | T], Seps, Cur, Acc) ->
    case lists:member(C, Seps) of
        true -> lex(T, Seps, [], [lists:reverse(Cur) | Acc]);
        false -> lex(T, Seps, [C | Cur], Acc)
    end.

prefix(S, Pre) ->
    case lists:prefix(cps(Pre), cps(S)) of
        true -> back(S, lists:nthtail(erlang:length(cps(Pre)), cps(S)));
        false -> nomatch
    end.

replace(S, Search, Rep) -> replace(S, Search, Rep, leading).

replace(S, Search, Rep, Where) when Where =:= leading; Where =:= trailing;
                                    Where =:= all ->
    P = cps(Search),
    P =/= [] orelse erlang:error(badarg, [S, Search, Rep, Where]),
    R = cps(Rep),
    L = cps(S),
    back(S, case Where of
                leading -> replace_first(L, P, R);
                trailing ->
                    lists:reverse(replace_first(lists:reverse(L),
                                                lists:reverse(P),
                                                lists:reverse(R)));
                all -> replace_all(L, P, R)
            end).

replace_first(L, P, R) ->
    case locate(L, P) of
        nomatch -> L;
        {Before, From} -> Before ++ R ++ lists:nthtail(erlang:length(P), From)
    end.

replace_all(L, P, R) ->
    case locate(L, P) of
        nomatch -> L;
        {Before, From} ->
            Before ++ R ++ replace_all(lists:nthtail(erlang:length(P), From), P, R)
    end.

slice(S, Start) -> string:slice(S, Start, infinity).

split(S, Pat) -> split(S, Pat, leading).

split(S, Pat, Where) when Where =:= leading; Where =:= trailing;
                          Where =:= all ->
    P = cps(Pat),
    P =/= [] orelse erlang:error(badarg, [S, Pat, Where]),
    L = cps(S),
    [back(S, X) || X <- case Where of
                            leading -> split_first(L, P);
                            trailing ->
                                [lists:reverse(X) ||
                                    X <- lists:reverse(
                                           split_first(lists:reverse(L),
                                                       lists:reverse(P)))];
                            all -> split_all(L, P)
                        end].

split_first(L, P) ->
    case locate(L, P) of
        nomatch -> [L];
        {Before, From} -> [Before, lists:nthtail(erlang:length(P), From)]
    end.

split_all(L, P) ->
    case locate(L, P) of
        nomatch -> [L];
        {Before, From} -> [Before | split_all(lists:nthtail(erlang:length(P), From), P)]
    end.

trim(S) -> string:trim(S, both, whitespace()).

trim(S, Dir) -> string:trim(S, Dir, whitespace()).

concat(A, B) when is_list(A), is_list(B) -> A ++ B.

copies(S, N) when is_list(S), is_integer(N), N >= 0 ->
    lists:append(lists:duplicate(N, S)).

%% ---- Old list-only API -------------------------------------------------

chars(C, N) -> chars(C, N, []).
chars(C, N, Tail) when is_integer(C), is_integer(N), N >= 0 ->
    lists:duplicate(N, C) ++ Tail.

chr(S, C) when is_list(S), is_integer(C) -> chr(S, C, 1).
chr([C | _], C, I) -> I;
chr([_ | T], C, I) -> chr(T, C, I + 1);
chr([], _, _) -> 0.

rchr(S, C) when is_list(S), is_integer(C) -> rchr(S, C, 1, 0).
rchr([C | T], C, I, _) -> rchr(T, C, I + 1, I);
rchr([_ | T], C, I, R) -> rchr(T, C, I + 1, R);
rchr([], _, _, R) -> R.

str(S, Sub) when is_list(S), is_list(Sub) -> str(S, Sub, 1).
str(_, [], _) -> 0;
str([], _, _) -> 0;
str([_ | T] = S, Sub, I) ->
    case lists:prefix(Sub, S) of
        true -> I;
        false -> str(T, Sub, I + 1)
    end.

rstr(S, Sub) when is_list(S), is_list(Sub) -> rstr(S, Sub, 1, 0).
rstr(_, [], _, _) -> 0;
rstr([], _, _, R) -> R;
rstr([_ | T] = S, Sub, I, R) ->
    case lists:prefix(Sub, S) of
        true -> rstr(T, Sub, I + 1, I);
        false -> rstr(T, Sub, I + 1, R)
    end.

cspan(S, Chars) when is_list(S), is_list(Chars) ->
    cspan(S, Chars, 0).
cspan([C | T], Chars, N) ->
    case lists:member(C, Chars) of
        true -> N;
        false -> cspan(T, Chars, N + 1)
    end;
cspan([], _, N) -> N.

span(S, Chars) when is_list(S), is_list(Chars) ->
    span(S, Chars, 0).
span([C | T], Chars, N) ->
    case lists:member(C, Chars) of
        true -> span(T, Chars, N + 1);
        false -> N
    end;
span([], _, N) -> N.

left(S, N) -> left(S, N, $\s).
left(S, N, C) when is_list(S), is_integer(N), N >= 0, is_integer(C) ->
    Len = erlang:length(S),
    if Len > N -> lists:sublist(S, N);
       Len < N -> S ++ chars(C, N - Len);
       true -> S
    end.

right(S, N) -> right(S, N, $\s).
right(S, N, C) when is_list(S), is_integer(N), N >= 0, is_integer(C) ->
    Len = erlang:length(S),
    if Len > N -> lists:nthtail(Len - N, S);
       Len < N -> chars(C, N - Len, S);
       true -> S
    end.

centre(S, N) -> centre(S, N, $\s).
centre(S, N, C) when is_list(S), is_integer(N), N >= 0, is_integer(C) ->
    Len = erlang:length(S),
    if Len > N -> lists:sublist(S, (Len - N) div 2 + 1, N);
       Len < N ->
           Left = (N - Len) div 2,
           chars(C, Left, S ++ chars(C, N - Len - Left));
       true -> S
    end.

strip(S) -> strip(S, both).
strip(S, Dir) -> strip(S, Dir, $\s).
strip(S, left, C) when is_list(S), is_integer(C) -> strip_left(S, C);
strip(S, right, C) when is_list(S), is_integer(C) ->
    lists:reverse(strip_left(lists:reverse(S), C));
strip(S, both, C) when is_list(S), is_integer(C) ->
    strip(strip_left(S, C), right, C).

strip_left([C | T], C) -> strip_left(T, C);
strip_left(S, _) -> S.

substr(S, Start) when is_list(S), is_integer(Start), Start >= 1 ->
    lists:nthtail(Start - 1, S).
substr(S, Start, Len) when is_list(S), is_integer(Start), Start >= 1,
                           is_integer(Len), Len >= 0 ->
    lists:sublist(S, Start, Len).

sub_string(S, Start) -> substr(S, Start).
sub_string(S, Start, Stop) when is_integer(Stop), Stop >= Start - 1 ->
    substr(S, Start, Stop - Start + 1).

words(S) -> words(S, $\s).
words(S, C) when is_list(S), is_integer(C) ->
    w_count(strip(S, both, C), C, 0).

w_count([], _, N) -> N + 1;
w_count([C | T], C, N) -> w_count(strip(T, left, C), C, N + 1);
w_count([_ | T], C, N) -> w_count(T, C, N).

sub_word(S, N) -> sub_word(S, N, $\s).
sub_word(S, N, C) when is_list(S), is_integer(N), is_integer(C) ->
    case tokens(S, [C]) of
        Ws when N >= 1, N =< erlang:length(Ws) -> lists:nth(N, Ws);
        _ -> []
    end.

tokens(S, Seps) when is_list(S), is_list(Seps) ->
    [W || W <- lex(S, Seps, [], []), W =/= []].

to_lower(S) when is_list(S) -> string:lowercase(S);
to_lower(C) when is_integer(C) -> hd(string:lowercase([C])).

to_upper(S) when is_list(S) -> string:uppercase(S);
to_upper(C) when is_integer(C) -> hd(string:uppercase([C])).

to_integer(S) when is_list(S) ->
    {Sign, Rest} = sign(S),
    case digits(Rest) of
        {[], _} -> {error, no_integer};
        {Ds, Tail} -> {Sign * list_to_integer(Ds), Tail}
    end;
to_integer(_) -> {error, badarg}.

to_float(S) when is_list(S) ->
    {Sign, Rest} = sign(S),
    case digits(Rest) of
        {[_ | _] = Int, [$. | Rest2]} ->
            case digits(Rest2) of
                {[_ | _] = Frac, Tail} ->
                    {Exp, Tail2} = exponent(Tail),
                    {Sign * list_to_float(Int ++ "." ++ Frac ++ Exp), Tail2};
                _ -> {error, no_float}
            end;
        _ -> {error, no_float}
    end;
to_float(_) -> {error, badarg}.

sign([$- | T]) -> {-1, T};
sign([$+ | T]) -> {1, T};
sign(S) -> {1, S}.

digits(S) -> digits(S, []).
digits([C | T], Acc) when C >= $0, C =< $9 -> digits(T, [C | Acc]);
digits(S, Acc) -> {lists:reverse(Acc), S}.

exponent([E | T]) when E =:= $e; E =:= $E ->
    {Sign, Rest} = case T of
                       [$- | R] -> {"-", R};
                       [$+ | R] -> {"", R};
                       _ -> {"", T}
                   end,
    case digits(Rest) of
        {[], _} -> {"", [E | T]};
        {Ds, Tail} -> {"e" ++ Sign ++ Ds, Tail}
    end;
exponent(S) -> {"", S}.
