%% A small backtracking regular-expression matcher for the stdlib's own needs
%% (filelib:fold_files/5). It is not the re module: it reads literals, ".",
%% "^", "$", classes, "\d \w \s" and their negations, groups, "|" and the
%% quantifiers "* + ? {n,m}", and raises badarg on anything else, so that an
%% unsupported pattern fails instead of matching the wrong files.
-module(nera_regex).
-export([compile/1, matches/2]).

compile(RegExp) when is_binary(RegExp) -> compile(binary_to_list(RegExp));
compile(RegExp) when is_list(RegExp) ->
    case alt(RegExp) of
        {Node, []} -> Node;
        _ -> erlang:error(badarg)
    end;
compile(_) ->
    erlang:error(badarg).

%% matches(Compiled, Name) -> boolean(): found anywhere in the name.
matches(Node, Name) when is_binary(Name) -> matches(Node, binary_to_list(Name));
matches(Node, Name) -> search(Node, Name, true).

search(Node, S, AtStart) ->
    case m(Node, S, AtStart, fun(_, _) -> true end) of
        true -> true;
        false when S =:= [] -> false;
        false -> search(Node, tl(S), false)
    end.

%% ---------------------------------------------------------------------------
%% Parser: Node = {alt, [Node]} | {seq, [Node]} | {char, C} | any | bol | eol
%%               | {class, Negated, [Item]} | {repeat, Node, Min, Max}
%% ---------------------------------------------------------------------------

alt(Cs) ->
    {First, Rest} = seq(Cs, []),
    alt_more(Rest, [First]).

alt_more([$| | Cs], Acc) ->
    {Next, Rest} = seq(Cs, []),
    alt_more(Rest, [Next | Acc]);
alt_more(Rest, [One]) -> {One, Rest};
alt_more(Rest, Acc) -> {{alt, lists:reverse(Acc)}, Rest}.

seq([], Acc) -> {{seq, lists:reverse(Acc)}, []};
seq([C | _] = Cs, Acc) when C =:= $|; C =:= $) -> {{seq, lists:reverse(Acc)}, Cs};
seq(Cs, Acc) ->
    {Atom, Rest} = atom(Cs),
    {Node, Rest2} = quantifier(Atom, Rest),
    seq(Rest2, [Node | Acc]).

atom([$. | T]) -> {any, T};
atom([$^ | T]) -> {bol, T};
atom([$$ | T]) -> {eol, T};
atom([$( , $?, $: | T]) -> group(T);
atom([$( , $? | _]) -> erlang:error(badarg);
atom([$( | T]) -> group(T);
atom([$[ | T]) -> class(T);
atom([$\\, C | T]) -> {escape(C), T};
atom([$\\]) -> erlang:error(badarg);
atom([C | _]) when C =:= $*; C =:= $+; C =:= $?; C =:= ${ -> erlang:error(badarg);
atom([C | T]) -> {{char, C}, T}.

group(T) ->
    case alt(T) of
        {Node, [$) | Rest]} -> {Node, Rest};
        _ -> erlang:error(badarg)
    end.

escape($d) -> {class, false, [{$0, $9}]};
escape($D) -> {class, true, [{$0, $9}]};
escape($w) -> {class, false, [{$a, $z}, {$A, $Z}, {$0, $9}, {$_, $_}]};
escape($W) -> {class, true, [{$a, $z}, {$A, $Z}, {$0, $9}, {$_, $_}]};
escape($s) -> {class, false, [{$\s, $\s}, {$\t, $\t}, {$\n, $\n}, {$\r, $\r}]};
escape($S) -> {class, true, [{$\s, $\s}, {$\t, $\t}, {$\n, $\n}, {$\r, $\r}]};
escape($n) -> {char, $\n};
escape($t) -> {char, $\t};
escape(C) when C >= $a, C =< $z; C >= $A, C =< $Z; C >= $0, C =< $9 -> erlang:error(badarg);
escape(C) -> {char, C}.

class([$^ | T]) -> class_items(T, true, []);
class(T) -> class_items(T, false, []).

class_items([$] | T], Neg, Acc) when Acc =/= [] -> {{class, Neg, lists:reverse(Acc)}, T};
class_items([$\\, C | T], Neg, Acc) ->
    case escape(C) of
        {char, Ch} -> class_items(T, Neg, [{Ch, Ch} | Acc]);
        {class, false, Items} -> class_items(T, Neg, lists:reverse(Items, Acc));
        _ -> erlang:error(badarg)
    end;
class_items([A, $-, B | T], Neg, Acc) when B =/= $], A =< B ->
    class_items(T, Neg, [{A, B} | Acc]);
class_items([C | T], Neg, Acc) -> class_items(T, Neg, [{C, C} | Acc]);
class_items([], _, _) -> erlang:error(badarg).

quantifier(Atom, [$* | T]) -> lazy(Atom, 0, infinity, T);
quantifier(Atom, [$+ | T]) -> lazy(Atom, 1, infinity, T);
quantifier(Atom, [$? | T]) -> lazy(Atom, 0, 1, T);
quantifier(Atom, [${ | T]) ->
    {Min, Rest} = number(T, 0, none),
    case Rest of
        [$} | After] when Min =/= none -> lazy(Atom, Min, Min, After);
        [$,, $} | After] when Min =/= none -> lazy(Atom, Min, infinity, After);
        [$, | More] ->
            {Max, [$} | After]} = number(More, 0, none),
            case Min =/= none andalso Max =/= none andalso Min =< Max of
                true -> lazy(Atom, Min, Max, After);
                false -> erlang:error(badarg)
            end;
        _ -> erlang:error(badarg)
    end;
quantifier(Atom, Rest) -> {Atom, Rest}.

%% A trailing "?" makes a quantifier lazy; for a yes/no match that changes
%% nothing, so it is read and dropped.
lazy(Atom, Min, Max, [$? | T]) -> {{repeat, Atom, Min, Max}, T};
lazy(Atom, Min, Max, T) -> {{repeat, Atom, Min, Max}, T}.

number([C | T], Acc, _) when C >= $0, C =< $9 -> number(T, Acc * 10 + C - $0, Acc);
number(Rest, Acc, Seen) -> {case Seen of none when Acc =:= 0 -> none; _ -> Acc end, Rest}.

%% ---------------------------------------------------------------------------
%% Matcher in continuation style: K(Rest, AtStart) continues after a node.
%% ---------------------------------------------------------------------------

m({seq, Nodes}, S, B, K) -> m_seq(Nodes, S, B, K);
m({alt, Nodes}, S, B, K) -> lists:any(fun(N) -> m(N, S, B, K) end, Nodes);
m({char, C}, [C | T], _, K) -> K(T, false);
m({char, _}, _, _, _) -> false;
m(any, [C | T], _, K) when C =/= $\n -> K(T, false);
m(any, _, _, _) -> false;
m(bol, S, true, K) -> K(S, true);
m(bol, _, false, _) -> false;
m(eol, [], B, K) -> K([], B);
m(eol, _, _, _) -> false;
m({class, Neg, Items}, [C | T], _, K) ->
    case in_class(C, Items) =/= Neg of
        true -> K(T, false);
        false -> false
    end;
m({class, _, _}, [], _, _) -> false;
m({repeat, Node, Min, Max}, S, B, K) -> m_repeat(Node, Min, Max, 0, S, B, K).

m_seq([], S, B, K) -> K(S, B);
m_seq([N | Rest], S, B, K) -> m(N, S, B, fun(S2, B2) -> m_seq(Rest, S2, B2, K) end).

m_repeat(Node, Min, Max, Count, S, B, K) ->
    More = (Max =:= infinity orelse Count < Max) andalso
        m(Node, S, B, fun(S2, B2) ->
            %% an empty step cannot make progress; stop rather than loop
            S2 =/= S andalso m_repeat(Node, Min, Max, Count + 1, S2, B2, K)
        end),
    More orelse (Count >= Min andalso K(S, B)).

in_class(C, Items) -> lists:any(fun({A, B}) -> C >= A andalso C =< B end, Items).
