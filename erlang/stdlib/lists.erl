%% Erlang stdlib: lists module
%%
%% This module provides the standard Erlang lists API. It is split into
%% two layers:
%%
%% BIF functions (implemented in Rust FFI — nera-runtime/src/ffi.rs):
%%   reverse/1, reverse/2, member/2, keyfind/3, keymember/3,
%%   keysearch/3, append/1, last/1, nth/2
%%   These are dispatched directly by the compiler via the BIF table
%%   and do NOT need Erlang definitions here.
%%
%% Erlang functions (implemented below):
%%   Higher-order functions (map, filter, foldl, etc.) and recursive
%%   algorithms (sort, flatten, zip, etc.) are written in Erlang so
%%   they can call user-supplied funs with proper TCO and yield semantics.
-module(lists).
-export([map/2, filter/2, filtermap/2, foldl/3, foldr/3, foreach/2,
         all/2, any/2, flatmap/2, partition/2,
         takewhile/2, dropwhile/2,
         sort/1, sort/2, keysort/2,
         merge/2, merge/3, keymerge/3,
         flatten/1, flatten/2,
         zip/2, zipwith/3, zipwith3/4, unzip/1,
         seq/2, seq/3,
         duplicate/2,
         append/2, subtract/2, delete/2, join/2, suffix/2,
         keytake/3, keydelete/3, keyreplace/4, keystore/4,
         ukeymerge/3, ukeysort/2,
         usort/1, usort/2,
         max/1, min/1,
         sum/1,
         split/2, sublist/2,
         splitwith/2,
         mapfoldl/3]).
-export([prefix/2]).
-export([concat/1, droplast/1, flatlength/1, keymap/3, mapfoldr/3, nthtail/2,
         search/2, sublist/3, umerge/1, umerge/2, umerge/3, uniq/1,
         zip3/4, zipwith3/5]).

%% map(Fun, List) -> [Fun(Elem) || Elem <- List]
%% Tail-recursive with accumulator to avoid stack overflow on large lists.
map(F, L) -> map(F, L, []).
map(_F, [], Acc) -> lists:reverse(Acc);
map(F, [H|T], Acc) -> map(F, T, [F(H)|Acc]).

%% filter(Pred, List) -> [Elem || Elem <- List, Pred(Elem)]
%% Tail-recursive with accumulator.
filter(Pred, L) -> filter(Pred, L, []).
filter(_Pred, [], Acc) -> lists:reverse(Acc);
filter(Pred, [H|T], Acc) ->
    case Pred(H) of
        true -> filter(Pred, T, [H|Acc]);
        false -> filter(Pred, T, Acc)
    end.

%% foldl(Fun, Acc, List) -> Fun(Elem, Acc) applied left-to-right
foldl(_F, Acc, []) -> Acc;
foldl(F, Acc, [H|T]) -> foldl(F, F(H, Acc), T).

%% foldr(Fun, Acc, List) -> Fun(Elem, Acc) applied right-to-left
foldr(_F, Acc, []) -> Acc;
foldr(F, Acc, [H|T]) -> F(H, foldr(F, Acc, T)).

%% foreach(Fun, List) -> ok. Apply Fun to each element for side effects.
foreach(_F, []) -> ok;
foreach(F, [H|T]) -> F(H), foreach(F, T).

%% all(Pred, List) -> true if Pred(Elem) is true for all elements.
all(_Pred, []) -> true;
all(Pred, [H|T]) ->
    case Pred(H) of
        true -> all(Pred, T);
        false -> false
    end.

%% any(Pred, List) -> true if Pred(Elem) is true for any element.
any(_Pred, []) -> false;
any(Pred, [H|T]) ->
    case Pred(H) of
        true -> true;
        false -> any(Pred, T)
    end.

%% flatmap(Fun, List) -> append([Fun(Elem) || Elem <- List])
%% Tail-recursive with accumulator.
flatmap(F, L) -> flatmap(F, L, []).
flatmap(_F, [], Acc) -> lists:reverse(Acc);
flatmap(F, [H|T], Acc) ->
    flatmap(F, T, rev_prepend(F(H), Acc)).

rev_prepend([], Acc) -> Acc;
rev_prepend([H|T], Acc) -> rev_prepend(T, [H|Acc]).

%% partition(Pred, List) -> {Satisfying, NotSatisfying}
partition(Pred, L) -> partition(Pred, L, [], []).

partition(_Pred, [], Yes, No) ->
    {lists:reverse(Yes), lists:reverse(No)};
partition(Pred, [H|T], Yes, No) ->
    case Pred(H) of
        true -> partition(Pred, T, [H|Yes], No);
        false -> partition(Pred, T, Yes, [H|No])
    end.

%% takewhile(Pred, List) -> longest prefix where Pred is true
%% Tail-recursive with accumulator.
takewhile(Pred, L) -> takewhile(Pred, L, []).
takewhile(_Pred, [], Acc) -> lists:reverse(Acc);
takewhile(Pred, [H|T], Acc) ->
    case Pred(H) of
        true -> takewhile(Pred, T, [H|Acc]);
        false -> lists:reverse(Acc)
    end.

%% dropwhile(Pred, List) -> remainder after longest prefix where Pred is true
dropwhile(_Pred, []) -> [];
dropwhile(Pred, [H|T] = L) ->
    case Pred(H) of
        true -> dropwhile(Pred, T);
        false -> L
    end.

%% sort/1 and sort/2 — stable merge sorts: elements that compare equal keep
%% their input order, as on OTP. Each level sorts the first and the second
%% half of the list, and the merge takes from the first half unless its head
%% sorts after the other's. Splitting by alternate elements instead would let
%% equal elements swap places.
sort(L) -> sort_n(sort_length(L, 0), L).

sort_n(N, L) when N < 2 -> L;
sort_n(N, L) ->
    Half = N div 2,
    {A, B} = split(Half, L),
    merge_loop(sort_n(Half, A), sort_n(N - Half, B), []).

sort(Fun, L) -> sort_n(Fun, sort_length(L, 0), L).

%% Calls the merge loop rather than merge/3, so a non-fun still fails at its
%% first call (badfun), as on OTP, not at merge/3's is_function guard.
sort_n(_Fun, N, L) when N < 2 -> L;
sort_n(Fun, N, L) ->
    Half = N div 2,
    {A, B} = split(Half, L),
    merge_fun(Fun, sort_n(Fun, Half, A), sort_n(Fun, N - Half, B), []).

%% length/1 would raise badarg; OTP's sort raises function_clause for a
%% non-list or improper list, and so does this count.
sort_length([], N) -> N;
sort_length([_|T], N) -> sort_length(T, N + 1).

%% keysort/2 — stable ascending order by the Nth tuple element.
keysort(N, L) when is_integer(N), N > 0 ->
    sort(fun(A, B) -> element(N, A) =< element(N, B) end, L).

%% ukeysort/2 — keysort/2, then keep only the first of the tuples whose Nth
%% elements compare equal (==). The case mirrors OTP's, so a non-list raises
%% {case_clause, L} there as it does on OTP.
ukeysort(N, L) when is_integer(N), N > 0 ->
    case L of
        [] -> L;
        [_] -> L;
        [_, _ | _] -> ukeysort_dedup(N, keysort(N, L))
    end.

ukeysort_dedup(N, [X | T]) -> ukeysort_dedup(N, element(N, X), T, [X]).

ukeysort_dedup(_N, _EX, [], Acc) -> lists:reverse(Acc);
ukeysort_dedup(N, EX, [Y | T], Acc) ->
    case element(N, Y) of
        EY when EY == EX -> ukeysort_dedup(N, EX, T, Acc);
        EY -> ukeysort_dedup(N, EY, T, [Y | Acc])
    end.

%% merge/2, merge/3 and keymerge/3 — merge two lists sorted in the same
%% order; of two equal elements the one from the first list comes first.
%% As on OTP, a list merged with [] comes back unchanged, any other argument
%% that is not a list raises function_clause, and the part of one list left
%% when the other runs out is walked, so an improper tail raises badarg.
merge([_|_] = A, [_|_] = B) -> merge_loop(A, B, []);
merge([_|_] = A, []) -> A;
merge([], [_|_] = B) -> B;
merge([], []) -> [].

merge(Fun, [_|_] = A, [_|_] = B) when is_function(Fun, 2) ->
    merge_fun(Fun, A, B, []);
merge(Fun, [_|_] = A, []) when is_function(Fun, 2) -> A;
merge(Fun, [], [_|_] = B) when is_function(Fun, 2) -> B;
merge(Fun, [], []) when is_function(Fun, 2) -> [].

keymerge(N, L1, L2) when is_integer(N), N > 0 -> keymerge_1(N, L1, L2).

keymerge_1(N, [_|_] = A, [_|_] = B) -> keymerge_loop(N, A, B, []);
keymerge_1(_N, [_|_] = A, []) -> A;
keymerge_1(_N, [], [_|_] = B) -> B;
keymerge_1(_N, [], []) -> [].

%% flatten/1 — flatten arbitrarily nested lists
%% Uses explicit continuation stack to avoid stack overflow on long lists.
flatten(L) -> flatten(L, []).

%% flatten/2 — flatten with tail
flatten(L, Tail) -> do_flatten(L, [Tail], []).

do_flatten([], [], Acc) -> lists:reverse(Acc);
do_flatten([], [Cont|Stack], Acc) -> do_flatten(Cont, Stack, Acc);
do_flatten([H|T], Stack, Acc) when is_list(H) ->
    do_flatten(H, [T|Stack], Acc);
do_flatten([H|T], Stack, Acc) ->
    do_flatten(T, Stack, [H|Acc]).

%% zip/2 — combine two lists into a list of pairs
%% Tail-recursive with accumulator.
zip(L1, L2) -> zip(L1, L2, []).
zip([], [], Acc) -> lists:reverse(Acc);
zip([H1|T1], [H2|T2], Acc) -> zip(T1, T2, [{H1, H2}|Acc]).

zipwith(F, L, R) when is_function(F, 2) -> zipwith(F, L, R, []).
zipwith(_, [], [], Acc) -> lists:reverse(Acc);
zipwith(F, [A | L], [B | R], Acc) -> zipwith(F, L, R, [F(A, B) | Acc]).

zipwith3(F, L, M, R) when is_function(F, 3) -> zipwith3_acc(F, L, M, R, []).
zipwith3_acc(_, [], [], [], Acc) -> lists:reverse(Acc);
zipwith3_acc(F, [A | L], [B | M], [C | R], Acc) -> zipwith3_acc(F, L, M, R, [F(A, B, C) | Acc]).

%% unzip/1 — split a list of pairs into two lists
unzip(L) -> unzip(L, [], []).

unzip([], As, Bs) ->
    {lists:reverse(As), lists:reverse(Bs)};
unzip([{A, B}|T], As, Bs) ->
    unzip(T, [A|As], [B|Bs]).

%% seq/2,3 — generate a sequence of integers (tail-recursive)
seq(From, To) -> seq(From, To, 1).

seq(From, To, Step) when Step > 0, From > To -> [];
seq(From, To, Step) when Step < 0, From < To -> [];
seq(From, To, Step) ->
    seq_loop(From, To, Step, []).

seq_loop(From, To, Step, Acc) when Step > 0, From > To -> lists:reverse(Acc);
seq_loop(From, To, Step, Acc) when Step < 0, From < To -> lists:reverse(Acc);
seq_loop(From, To, Step, Acc) ->
    seq_loop(From + Step, To, Step, [From | Acc]).

%% duplicate/2 — make N copies of an element (tail-recursive, matches OTP)
duplicate(N, Elem) when is_integer(N), N >= 0 -> duplicate(N, Elem, []).
duplicate(0, _Elem, Acc) -> Acc;
duplicate(N, Elem, Acc) when N > 0 -> duplicate(N - 1, Elem, [Elem | Acc]).

%% join/2 — insert the separator as one element without flattening it.
join(_Separator, []) -> [];
join(Separator, [First|Rest]) -> join(Separator, Rest, [First]).

join(_Separator, [], Acc) -> lists:reverse(Acc);
join(Separator, [Head|Tail], Acc) ->
    join(Separator, Tail, [Head, Separator|Acc]).

%% append/2 — same as ++
append(L1, L2) -> L1 ++ L2.

%% subtract/2 — same as --
subtract(L1, L2) -> L1 -- L2.

delete(Item, [Item|Tail]) -> Tail;
delete(Item, [Head|Tail]) -> delete(Item, Tail, [Head]);
delete(_, []) -> [].

%% Accumulate the prefix to keep the scan within the native stack limit.
delete(Item, [Item|Tail], Prefix) -> lists:reverse(Prefix, Tail);
delete(Item, [Head|Tail], Prefix) -> delete(Item, Tail, [Head|Prefix]);
delete(_, [], Prefix) -> lists:reverse(Prefix);
%% Attribute an improper-tail error to the public entry, as OTP does.
delete(Item, Tail, _Prefix) -> delete(Item, Tail).

%% keytake/3 — remove the first tuple whose Nth element equals Key.
%% A guard skips non-tuples and short tuples; == preserves numeric equality.
keytake(Key, N, List) when is_integer(N), N > 0 ->
    keytake_loop(Key, N, List, []).

keytake_loop(_Key, _N, [], _Prefix) -> false;
keytake_loop(Key, N, [H|T], Prefix) when element(N, H) == Key ->
    {value, H, lists:reverse(Prefix, T)};
keytake_loop(Key, N, [H|T], Prefix) ->
    keytake_loop(Key, N, T, [H|Prefix]).

%% keydelete/3 — delete the first tuple where element N matches Key.
%% A guard skips non-tuples and short tuples; == preserves numeric equality.
%% Tail-recursive with accumulator.
keydelete(Key, N, L) when is_integer(N), N > 0 -> keydelete(Key, N, L, []).
keydelete(_Key, _N, [], Acc) -> lists:reverse(Acc);
keydelete(Key, N, [H|T], Acc) when element(N, H) == Key ->
    lists:reverse(Acc) ++ T;
keydelete(Key, N, [H|T], Acc) ->
    keydelete(Key, N, T, [H|Acc]).

%% keyreplace/4 — replace the first tuple where element N matches Key.
%% As in OTP, the entry takes only a positive integer position and a tuple
%% replacement; anything else raises function_clause.
%% A guard skips non-tuples and short tuples; == preserves numeric equality.
%% Tail-recursive with accumulator.
keyreplace(Key, N, L, NewTuple) when is_integer(N), N > 0, is_tuple(NewTuple) ->
    keyreplace(Key, N, L, NewTuple, []).
keyreplace(_Key, _N, [], _NewTuple, Acc) -> lists:reverse(Acc);
keyreplace(Key, N, [H|T], NewTuple, Acc) when element(N, H) == Key ->
    lists:reverse(Acc) ++ [NewTuple | T];
keyreplace(Key, N, [H|T], NewTuple, Acc) ->
    keyreplace(Key, N, T, NewTuple, [H|Acc]).

%% keystore/4 — like keyreplace but appends if not found.
%% As in OTP, the entry takes only a positive integer position and a tuple
%% replacement; anything else raises function_clause.
%% A guard skips non-tuples and short tuples; == preserves numeric equality.
%% Tail-recursive with accumulator.
keystore(Key, N, L, NewTuple) when is_integer(N), N > 0, is_tuple(NewTuple) ->
    keystore(Key, N, L, NewTuple, []).
keystore(_Key, _N, [], NewTuple, Acc) -> lists:reverse([NewTuple|Acc]);
keystore(Key, N, [H|T], NewTuple, Acc) when element(N, H) == Key ->
    lists:reverse(Acc) ++ [NewTuple | T];
keystore(Key, N, [H|T], NewTuple, Acc) ->
    keystore(Key, N, T, NewTuple, [H|Acc]).

%% ukeymerge/3 — merge two key-sorted lists, removing duplicates by key position
%% Tail-recursive with accumulator.
ukeymerge(N, L1, L2) -> ukeymerge(N, L1, L2, []).
ukeymerge(_N, [], L2, Acc) -> lists:reverse(Acc) ++ L2;
ukeymerge(_N, L1, [], Acc) -> lists:reverse(Acc) ++ L1;
ukeymerge(N, [H1|T1] = L1, [H2|T2] = L2, Acc) ->
    case element(N, H1) < element(N, H2) of
        true -> ukeymerge(N, T1, L2, [H1|Acc]);
        false ->
            case element(N, H1) > element(N, H2) of
                true -> ukeymerge(N, L1, T2, [H2|Acc]);
                false -> ukeymerge(N, T1, T2, [H1|Acc])
            end
    end.

%% usort/1 — sort, then keep only the first of the elements that compare
%% equal (==, so 1 and 1.0 count as one), as OTP does. The stable sort puts
%% equal elements next to each other in input order.
usort([]) -> [];
usort(L) -> usort_dedup(sort(L)).

usort_dedup(L) -> usort_dedup(L, []).
usort_dedup([], Acc) -> lists:reverse(Acc);
usort_dedup([X], Acc) -> lists:reverse([X|Acc]);
usort_dedup([X, Y | T], Acc) when X == Y -> usort_dedup([X | T], Acc);
usort_dedup([X, Y | T], Acc) -> usort_dedup([Y | T], [X|Acc]).

%% usort/2 — sort/2, then keep only the first of the elements that compare
%% equal under Fun: Fun(A, B) and Fun(B, A) both true, as OTP defines it.
usort(Fun, [] = L) when is_function(Fun, 2) -> L;
usort(Fun, [_] = L) when is_function(Fun, 2) -> L;
usort(Fun, [_, _ | _] = L) when is_function(Fun, 2) ->
    [X | T] = sort(Fun, L),
    usort_fun_dedup(Fun, X, T, [X]).

usort_fun_dedup(_Fun, _X, [], Acc) -> lists:reverse(Acc);
usort_fun_dedup(Fun, X, [Y | T], Acc) ->
    case Fun(X, Y) of
        true ->
            case Fun(Y, X) of
                true -> usort_fun_dedup(Fun, X, T, Acc);
                false -> usort_fun_dedup(Fun, Y, T, [Y | Acc])
            end;
        false -> usort_fun_dedup(Fun, Y, T, [Y | Acc])
    end.

%% max/1 — maximum element of a non-empty list
max([H|T]) -> max(T, H).
max([], Max) -> Max;
max([H|T], Max) when H > Max -> max(T, H);
max([_|T], Max) -> max(T, Max).

%% min/1 — minimum element of a non-empty list
min([H|T]) -> min(T, H).
min([], Min) -> Min;
min([H|T], Min) when H < Min -> min(T, H);
min([_|T], Min) -> min(T, Min).

%% sum/1 — sum of a list of numbers
sum(L) -> foldl(fun(X, Acc) -> X + Acc end, 0, L).

%% filtermap/2 — combined filter and map.
%% Fun returns false (drop), true (keep as-is), or {true, NewValue} (replace).
filtermap(F, L) -> filtermap(F, L, []).
filtermap(_F, [], Acc) -> lists:reverse(Acc);
filtermap(F, [H|T], Acc) ->
    case F(H) of
        true -> filtermap(F, T, [H|Acc]);
        {true, V} -> filtermap(F, T, [V|Acc]);
        false -> filtermap(F, T, Acc)
    end.

%% sublist/2 — copy at most Count elements, without inspecting the unused tail.
sublist(List, Count) when is_list(List), is_integer(Count), Count >= 0 ->
    sublist_prefix(Count, List, []).

sublist_prefix(0, _Rest, Acc) -> lists:reverse(Acc);
sublist_prefix(_Count, [], Acc) -> lists:reverse(Acc);
sublist_prefix(Count, [Head|Tail], Acc) ->
    sublist_prefix(Count - 1, Tail, [Head|Acc]).

%% split/2 — split a list into the first N elements and the rest.
%% Errors with badarg if N is negative or larger than length(L).
split(N, L) when is_integer(N), N >= 0 -> split(N, L, []).
split(0, L, Acc) -> {lists:reverse(Acc), L};
split(_N, [], _Acc) -> erlang:error(badarg);
split(N, [H|T], Acc) -> split(N - 1, T, [H|Acc]).

%% splitwith/2 — split list at the point where Pred first returns false
splitwith(Pred, L) -> splitwith(Pred, L, []).

splitwith(_Pred, [], Acc) ->
    {lists:reverse(Acc), []};
splitwith(Pred, [H|T] = L, Acc) ->
    case Pred(H) of
        true -> splitwith(Pred, T, [H|Acc]);
        false -> {lists:reverse(Acc), L}
    end.

%% mapfoldl/3 — combined map and foldl (tail-recursive)
mapfoldl(F, Acc, L) -> mapfoldl(F, Acc, L, []).
mapfoldl(_F, Acc, [], MappedAcc) -> {lists:reverse(MappedAcc), Acc};
mapfoldl(F, Acc, [H|T], MappedAcc) ->
    {MappedH, Acc1} = F(H, Acc),
    mapfoldl(F, Acc1, T, [MappedH|MappedAcc]).

%% --- internal helpers ---

%% Merge loops for sort/1,2, merge/2,3 and keymerge/3 — tail-recursive.
%% The head of the first list goes first unless it sorts after the other's.
merge_loop([], B, Acc) -> merge_rest(B, Acc);
merge_loop(A, [], Acc) -> merge_rest(A, Acc);
merge_loop([HA|TA] = A, [HB|TB] = B, Acc) ->
    case HA =< HB of
        true -> merge_loop(TA, B, [HA|Acc]);
        false -> merge_loop(A, TB, [HB|Acc])
    end.

merge_fun(_Fun, [], B, Acc) -> merge_rest(B, Acc);
merge_fun(_Fun, A, [], Acc) -> merge_rest(A, Acc);
merge_fun(Fun, [HA|TA] = A, [HB|TB] = B, Acc) ->
    case Fun(HA, HB) of
        true -> merge_fun(Fun, TA, B, [HA|Acc]);
        false -> merge_fun(Fun, A, TB, [HB|Acc])
    end.

keymerge_loop(_N, [], B, Acc) -> merge_rest(B, Acc);
keymerge_loop(_N, A, [], Acc) -> merge_rest(A, Acc);
keymerge_loop(N, [HA|TA] = A, [HB|TB] = B, Acc) ->
    case element(N, HA) =< element(N, HB) of
        true -> keymerge_loop(N, TA, B, [HA|Acc]);
        false -> keymerge_loop(N, A, TB, [HB|Acc])
    end.

%% OTP's merges walk the rest of the unfinished list and raise badarg if it
%% is improper; length/1 checks that without copying it.
merge_rest(Rest, Acc) ->
    _ = length(Rest),
    lists:reverse(Acc, Rest).

%% Checking only the current tail preserves OTP's short-circuiting on improper lists.
prefix([Head | Prefix], [Candidate | List]) when Head =:= Candidate ->
    prefix(Prefix, List);
prefix([], List) when is_list(List) -> true;
prefix([_ | _], List) when is_list(List) -> false.

%% Compare a suffix with exact term equality; validate both lists first.
suffix(Suffix, List) ->
    SuffixLength = length(Suffix),
    ListLength = length(List),
    case SuffixLength =< ListLength of
        true -> suffix_drop(ListLength - SuffixLength, List) =:= Suffix;
        false -> false
    end.
suffix_drop(0, List) -> List;
suffix_drop(N, [_ | Rest]) -> suffix_drop(N - 1, Rest).

%% concat(Things) -> string(); atoms, integers, floats and strings.
concat(Things) when is_list(Things) -> lists:append([concat_item(T) || T <- Things]).
concat_item(T) when is_atom(T) -> atom_to_list(T);
concat_item(T) when is_integer(T) -> integer_to_list(T);
concat_item(T) when is_float(T) -> float_to_list(T);
concat_item(T) when is_list(T) -> T.

droplast([_]) -> [];
droplast([H | T]) -> [H | droplast(T)].

flatlength(List) -> length(flatten(List)).

keymap(Fun, Index, TupleList) when is_function(Fun, 1), is_integer(Index), Index >= 1 ->
    [setelement(Index, T, Fun(element(Index, T))) || T <- TupleList].

%% Like mapfoldl/3, but visits the elements from the last one back.
mapfoldr(Fun, Acc0, List) when is_function(Fun, 2) ->
    {Rev, Acc} = mapfoldl(Fun, Acc0, lists:reverse(List)),
    {lists:reverse(Rev), Acc}.

nthtail(0, List) when is_list(List) -> List;
nthtail(N, [_ | T]) when is_integer(N), N > 0 -> nthtail(N - 1, T).

search(Pred, [H | T]) when is_function(Pred, 1) ->
    case Pred(H) of
        true -> {value, H};
        false -> search(Pred, T)
    end;
search(Pred, []) when is_function(Pred, 1) -> false.

sublist(List, Start, Len) when is_integer(Start), Start >= 1,
                               is_integer(Len), Len >= 0 ->
    sublist(nthtail(Start - 1, List), Len).

umerge(Lists) -> umerge_all(Lists).
umerge_all([]) -> [];
umerge_all([L]) -> L;
umerge_all([A, B | Rest]) -> umerge_all([umerge(A, B) | Rest]).

umerge(L1, L2) -> umerge(fun(A, B) -> A =< B end, L1, L2).

%% Both lists are sorted by Fun; of two elements that Fun orders both ways,
%% the one from the first list stays.
umerge(Fun, L1, L2) when is_function(Fun, 2) -> umerge_acc(Fun, L1, L2, []).
umerge_acc(_, [], L2, Acc) -> lists:reverse(Acc, L2);
umerge_acc(_, L1, [], Acc) -> lists:reverse(Acc, L1);
umerge_acc(F, [H1 | T1] = L1, [H2 | T2] = L2, Acc) ->
    case F(H1, H2) of
        true ->
            case F(H2, H1) of
                true -> umerge_acc(F, T1, T2, [H1 | Acc]);
                false -> umerge_acc(F, T1, L2, [H1 | Acc])
            end;
        false -> umerge_acc(F, L1, T2, [H2 | Acc])
    end.

%% Keeps the first of each term, with exact equality (1 and 1.0 differ).
uniq(List) -> uniq(List, #{}, []).
uniq([], _, Acc) -> lists:reverse(Acc);
uniq([H | T], Seen, Acc) ->
    case maps:is_key(H, Seen) of
        true -> uniq(T, Seen, Acc);
        false -> uniq(T, Seen#{H => true}, [H | Acc])
    end.

zip3(L1, L2, L3, How) ->
    zipwith3(fun(A, B, C) -> {A, B, C} end, L1, L2, L3, How).

%% How is fail (lengths must match), trim, or {pad, {D1, D2, D3}}.
zipwith3(F, L1, L2, L3, How) when is_function(F, 3) -> zw3(F, L1, L2, L3, How, []).
zw3(_, [], [], [], _, Acc) -> lists:reverse(Acc);
zw3(F, [A | T1], [B | T2], [C | T3], How, Acc) -> zw3(F, T1, T2, T3, How, [F(A, B, C) | Acc]);
zw3(_, _, _, _, trim, Acc) -> lists:reverse(Acc);
zw3(F, L1, L2, L3, {pad, {D1, D2, D3}} = How, Acc) ->
    {A, T1} = pad_head(L1, D1),
    {B, T2} = pad_head(L2, D2),
    {C, T3} = pad_head(L3, D3),
    zw3(F, T1, T2, T3, How, [F(A, B, C) | Acc]).
pad_head([H | T], _) -> {H, T};
pad_head([], D) -> {D, []}.
