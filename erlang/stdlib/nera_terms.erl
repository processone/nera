%% Reader for text files of Erlang terms, each ended by a dot: what
%% file:consult/1 and file:script/1 need. It is not erl_scan or erl_parse: it
%% reads literals, tuples, lists, maps and binaries, and answers errors in
%% their {Line, Module, Description} shape.
-module(nera_terms).
-export([parse/1]).

%% parse(Binary) -> {ok, [Term]} | {error, {Line, erl_scan | erl_parse, Description}}
parse(Binary) when is_binary(Binary) ->
    case unicode:characters_to_list(Binary) of
        Text when is_list(Text) ->
            case scan(Text, 1, []) of
                {ok, Tokens} -> terms(Tokens, []);
                {error, _} = Error -> Error
            end;
        _ -> {error, {1, erl_scan, {illegal, character}}}
    end.

%% ---------------------------------------------------------------------------
%% Scanner
%% ---------------------------------------------------------------------------

scan([], _, Acc) -> {ok, lists:reverse(Acc)};
scan([$\n | T], L, Acc) -> scan(T, L + 1, Acc);
scan([C | T], L, Acc) when C =:= $\s; C =:= $\t; C =:= $\r -> scan(T, L, Acc);
scan([$% | T], L, Acc) -> scan(skip_comment(T), L, Acc);
scan([$. | T], L, Acc) ->
    case T of
        [] -> scan(T, L, [{dot, L} | Acc]);
        [C | _] when C =:= $\s; C =:= $\n; C =:= $\t; C =:= $\r; C =:= $% -> scan(T, L, [{dot, L} | Acc]);
        _ -> {error, {L, erl_scan, {illegal, character}}}
    end;
scan([$<, $< | T], L, Acc) -> scan(T, L, [{'<<', L} | Acc]);
scan([$>, $> | T], L, Acc) -> scan(T, L, [{'>>', L} | Acc]);
scan([$=, $> | T], L, Acc) -> scan(T, L, [{'=>', L} | Acc]);
scan([$:, $= | T], L, Acc) -> scan(T, L, [{':=', L} | Acc]);
scan([C | T], L, Acc) when C =:= ${; C =:= $}; C =:= $[; C =:= $]; C =:= $(; C =:= $);
                           C =:= $,; C =:= $|; C =:= $#; C =:= $:; C =:= $/ ->
    scan(T, L, [{list_to_atom([C]), L} | Acc]);
scan([$- | T], L, Acc) -> scan(T, L, [{'-', L} | Acc]);
scan([$+ | T], L, Acc) -> scan(T, L, [{'+', L} | Acc]);
scan([$" | T], L, Acc) ->
    case quoted(T, $", L, []) of
        {ok, Text, Rest, L2} -> scan(Rest, L2, [{string, L, Text} | Acc]);
        error -> {error, {L, erl_scan, {string, $", []}}}
    end;
scan([$' | T], L, Acc) ->
    case quoted(T, $', L, []) of
        {ok, Text, Rest, L2} -> scan(Rest, L2, [{atom, L, list_to_atom(Text)} | Acc]);
        error -> {error, {L, erl_scan, {string, $', []}}}
    end;
scan([$$ | T], L, Acc) ->
    case char(T) of
        {Value, Rest} -> scan(Rest, L, [{integer, L, Value} | Acc]);
        error -> {error, {L, erl_scan, {illegal, character}}}
    end;
scan([C | _] = Text, L, Acc) when C >= $0, C =< $9 ->
    case number(Text) of
        {Token, Rest} -> scan(Rest, L, [setelement(2, Token, L) | Acc]);
        error -> {error, {L, erl_scan, {illegal, integer}}}
    end;
scan([C | _] = Text, L, Acc) when C >= $a, C =< $z ->
    {Name, Rest} = word(Text),
    scan(Rest, L, [{atom, L, list_to_atom(Name)} | Acc]);
scan([C | _] = Text, L, Acc) when C >= $A, C =< $Z; C =:= $_ ->
    {Name, Rest} = word(Text),
    scan(Rest, L, [{var, L, Name} | Acc]);
scan(_, L, _) ->
    {error, {L, erl_scan, {illegal, character}}}.

skip_comment([$\n | _] = T) -> T;
skip_comment([_ | T]) -> skip_comment(T);
skip_comment([]) -> [].

word(Text) -> word(Text, []).

word([C | T], Acc) when C >= $a, C =< $z; C >= $A, C =< $Z; C >= $0, C =< $9;
                        C =:= $_; C =:= $@ ->
    word(T, [C | Acc]);
word(Rest, Acc) -> {lists:reverse(Acc), Rest}.

quoted([Q | T], Q, L, Acc) -> {ok, lists:reverse(Acc), T, L};
quoted([$\\ | T], Q, L, Acc) ->
    case char([$\\ | T]) of
        {Value, Rest} -> quoted(Rest, Q, L, [Value | Acc]);
        error -> error
    end;
quoted([$\n | T], Q, L, Acc) -> quoted(T, Q, L + 1, [$\n | Acc]);
quoted([C | T], Q, L, Acc) -> quoted(T, Q, L, [C | Acc]);
quoted([], _, _, _) -> error.

%% One possibly escaped character: {Code, Rest} | error.
char([$\\, C | T]) ->
    case C of
        $n -> {$\n, T};
        $t -> {$\t, T};
        $r -> {$\r, T};
        $e -> {27, T};
        $s -> {$\s, T};
        $b -> {$\b, T};
        $f -> {$\f, T};
        $v -> {$\v, T};
        $d -> {127, T};
        $x -> hex_escape(T);
        _ when C >= $0, C =< $7 -> octal_escape([C | T]);
        _ -> {C, T}
    end;
char([C | T]) -> {C, T};
char([]) -> error.

hex_escape([${ | T]) -> hex_braced(T, 0);
hex_escape([A, B | T]) ->
    case {hex_digit(A), hex_digit(B)} of
        {X, Y} when X =/= error, Y =/= error -> {X * 16 + Y, T};
        _ -> error
    end;
hex_escape(_) -> error.

hex_braced([$} | T], Acc) -> {Acc, T};
hex_braced([C | T], Acc) ->
    case hex_digit(C) of
        error -> error;
        D -> hex_braced(T, Acc * 16 + D)
    end;
hex_braced([], _) -> error.

octal_escape(Text) -> octal_escape(Text, 0, 0).

octal_escape([C | T], N, Count) when C >= $0, C =< $7, Count < 3 ->
    octal_escape(T, N * 8 + C - $0, Count + 1);
octal_escape(Rest, N, _) -> {N, Rest}.

hex_digit(C) when C >= $0, C =< $9 -> C - $0;
hex_digit(C) when C >= $a, C =< $f -> C - $a + 10;
hex_digit(C) when C >= $A, C =< $F -> C - $A + 10;
hex_digit(_) -> error.

%% Digits of any base up to 36.
digit(C) when C >= $0, C =< $9 -> C - $0;
digit(C) when C >= $a, C =< $z -> C - $a + 10;
digit(C) when C >= $A, C =< $Z -> C - $A + 10;
digit(_) -> error.

%% number(Text) -> {{integer | float, 0, Value}, Rest} | error. The line is
%% filled in by the caller.
number(Text) ->
    {Digits, Rest} = digits(Text, []),
    case Rest of
        [$# | After] when Digits =/= [] ->
            Base = list_to_integer(Digits),
            case Base >= 2 andalso Base =< 36 of
                true -> based(After, Base);
                false -> error
            end;
        [$., D | _] when D >= $0, D =< $9 ->
            {Fraction, Rest2} = digits(tl(Rest), []),
            {Exponent, Rest3} = exponent(Rest2),
            Text2 = Digits ++ "." ++ Fraction ++ Exponent,
            {{float, 0, list_to_float(Text2)}, Rest3};
        _ ->
            {{integer, 0, list_to_integer(Digits)}, Rest}
    end.

exponent([E | T]) when E =:= $e; E =:= $E ->
    case T of
        [S, D | _] when (S =:= $- orelse S =:= $+), D >= $0, D =< $9 ->
            {Ds, Rest} = digits(tl(T), []),
            {[$e, S | Ds], Rest};
        [D | _] when D >= $0, D =< $9 ->
            {Ds, Rest} = digits(T, []),
            {[$e | Ds], Rest};
        _ -> {"", [E | T]}
    end;
exponent(Rest) -> {"", Rest}.

digits([C | T], Acc) when C >= $0, C =< $9 -> digits(T, [C | Acc]);
digits([$_, C | T], Acc) when C >= $0, C =< $9, Acc =/= [] -> digits([C | T], Acc);
digits(Rest, Acc) -> {lists:reverse(Acc), Rest}.

based(Text, Base) -> based(Text, Base, 0, 0).

based([C | T], Base, N, Count) ->
    case digit(C) of
        D when D =/= error, D < Base -> based(T, Base, N * Base + D, Count + 1);
        _ when Count > 0 -> {{integer, 0, N}, [C | T]};
        _ -> error
    end;
based([], _, N, Count) when Count > 0 -> {{integer, 0, N}, []};
based([], _, _, _) -> error.

%% ---------------------------------------------------------------------------
%% Parser
%% ---------------------------------------------------------------------------

terms([], Acc) -> {ok, lists:reverse(Acc)};
terms(Tokens, Acc) ->
    case term(Tokens) of
        {ok, Term, [{dot, _} | Rest]} -> terms(Rest, [Term | Acc]);
        {ok, _, Rest} -> syntax_error(Rest);
        {error, _} = Error -> Error
    end.

syntax_error([]) ->
    {error, {1, erl_parse, ["syntax error before: ", []]}};
syntax_error([Token | _]) ->
    {error, {line(Token), erl_parse, ["syntax error before: ", token_text(Token)]}}.

line(Token) -> element(2, Token).

token_text({atom, _, A}) -> quote_atom(atom_to_list(A));
token_text({integer, _, N}) -> integer_to_list(N);
token_text({float, _, F}) -> float_to_list(F);
token_text({string, _, S}) -> [$" | S] ++ "\"";
token_text({var, _, Name}) -> Name;
token_text({dot, _}) -> "'.'";
token_text({Symbol, _}) -> [$' | atom_to_list(Symbol)] ++ "'".

quote_atom(Name) ->
    case Name =/= [] andalso hd(Name) >= $a andalso hd(Name) =< $z andalso plain(Name) of
        true -> Name;
        false -> [$' | Name] ++ "'"
    end.

plain(Name) ->
    lists:all(fun(C) -> (C >= $a andalso C =< $z) orelse (C >= $A andalso C =< $Z)
                        orelse (C >= $0 andalso C =< $9) orelse C =:= $_ orelse C =:= $@ end, Name).

term([{integer, _, N} | T]) -> {ok, N, T};
term([{float, _, F} | T]) -> {ok, F, T};
term([{atom, _, A} | T]) -> {ok, A, T};
term([{string, _, S} | T]) -> {ok, S, T};
term([{'-', _}, {integer, _, N} | T]) -> {ok, -N, T};
term([{'-', _}, {float, _, F} | T]) -> {ok, -F, T};
term([{'+', _}, {integer, _, N} | T]) -> {ok, N, T};
term([{'+', _}, {float, _, F} | T]) -> {ok, F, T};
term([{var, L, _} | _]) -> {error, {L, erl_parse, "bad term"}};
term([{'{', _} | T]) ->
    case sequence(T, '}') of
        {ok, Items, Rest} -> {ok, list_to_tuple(Items), Rest};
        {error, _} = Error -> Error
    end;
term([{'[', _} | T]) -> list_tail(T);
term([{'<<', _} | T]) -> binary_segments(T, []);
term([{'#', _}, {'{', _} | T]) -> map_pairs(T, []);
term(Tokens) -> syntax_error(Tokens).

sequence([{Close, _} | T], Close) -> {ok, [], T};
sequence(Tokens, Close) -> sequence_items(Tokens, Close, []).

sequence_items(Tokens, Close, Acc) ->
    case term(Tokens) of
        {ok, Item, [{',', _} | Rest]} -> sequence_items(Rest, Close, [Item | Acc]);
        {ok, Item, [{Close, _} | Rest]} -> {ok, lists:reverse([Item | Acc]), Rest};
        {ok, _, Rest} -> syntax_error(Rest);
        {error, _} = Error -> Error
    end.

list_tail([{']', _} | T]) -> {ok, [], T};
list_tail(Tokens) -> list_items(Tokens, []).

list_items(Tokens, Acc) ->
    case term(Tokens) of
        {ok, Item, [{',', _} | Rest]} -> list_items(Rest, [Item | Acc]);
        {ok, Item, [{']', _} | Rest]} -> {ok, lists:reverse([Item | Acc]), Rest};
        {ok, Item, [{'|', _} | Rest]} ->
            case term(Rest) of
                {ok, Tail, [{']', _} | Rest2]} -> {ok, lists:reverse([Item | Acc], Tail), Rest2};
                {ok, _, Rest2} -> syntax_error(Rest2);
                {error, _} = Error -> Error
            end;
        {ok, _, Rest} -> syntax_error(Rest);
        {error, _} = Error -> Error
    end.

map_pairs([{'}', _} | T], Acc) -> {ok, maps:from_list(lists:reverse(Acc)), T};
map_pairs(Tokens, Acc) ->
    case term(Tokens) of
        {ok, Key, [{'=>', _} | Rest]} ->
            case term(Rest) of
                {ok, Value, [{',', _} | Rest2]} -> map_pairs(Rest2, [{Key, Value} | Acc]);
                {ok, Value, [{'}', _} | Rest2]} ->
                    {ok, maps:from_list(lists:reverse([{Key, Value} | Acc])), Rest2};
                {ok, _, Rest2} -> syntax_error(Rest2);
                {error, _} = Error -> Error
            end;
        {ok, _, Rest} -> syntax_error(Rest);
        {error, _} = Error -> Error
    end.

%% Segments are integers or strings, each with an optional :Size.
binary_segments([{'>>', _} | T], Acc) -> {ok, list_to_binary(lists:reverse(Acc)), T};
binary_segments(Tokens, Acc) ->
    case segment(Tokens) of
        {ok, Bytes, [{',', _} | Rest]} -> binary_segments(Rest, [Bytes | Acc]);
        {ok, Bytes, [{'>>', _} | Rest]} -> {ok, list_to_binary(lists:reverse([Bytes | Acc])), Rest};
        {ok, _, Rest} -> syntax_error(Rest);
        {error, _} = Error -> Error
    end.

segment([{string, _, S} | T]) -> {ok, S, T};
segment([{integer, _, N} | [{':', _}, {integer, _, Size} | T]]) when Size =:= 8 ->
    {ok, [N band 255], T};
segment([{integer, _, N} | T]) -> {ok, [N band 255], T};
segment(Tokens) -> syntax_error(Tokens).
