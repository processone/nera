%% Project-owned io_lib functions (no OTP source is vendored) around the
%% native io_lib:format/2 and fwrite/2, which format everything else.
%% printable_list/1 uses the latin1 printable range, OTP's default.
-module(io_lib).
-export([format/3, nl/0, write/1, write/2, print/1, print/4,
         deep_char_list/1, printable_list/1, printable_latin1_list/1,
         printable_unicode_list/1, fread/2, scan_format/2, build_text/1,
         build_text/2]).

%% chars_limit is accepted and ignored: the text is not truncated.
format(Format, Args, Options) when is_list(Options) -> io_lib:format(Format, Args).

nl() -> "\n".

write(Term) -> io_lib:format("~w", [Term]).

write(Term, -1) -> write(Term);
write(Term, Depth) when is_integer(Depth), Depth >= 0 -> io_lib:format("~W", [Term, Depth]).

print(Term) -> io_lib:format("~p", [Term]).

%% Column and line length do not change the layout here.
print(Term, _Column, _LineLength, -1) -> print(Term);
print(Term, _Column, _LineLength, Depth) when is_integer(Depth), Depth >= 0 ->
    io_lib:format("~P", [Term, Depth]).

deep_char_list(Term) -> deep_chars(Term, []).

deep_chars(C, Stack) when is_integer(C), C >= 0, C =< 16#10FFFF -> deep_next(Stack);
deep_chars([H | T], Stack) -> deep_chars(H, [T | Stack]);
deep_chars([], Stack) -> deep_next(Stack);
deep_chars(_, _) -> false.

deep_next([]) -> true;
deep_next([T | Stack]) -> deep_chars(T, Stack).

printable_list(L) -> printable_latin1_list(L).

printable_latin1_list([C | T]) when C >= 32, C =< 126 -> printable_latin1_list(T);
printable_latin1_list([C | T]) when C >= 160, C =< 255 -> printable_latin1_list(T);
printable_latin1_list([C | T]) when C =:= $\n; C =:= $\r; C =:= $\t; C =:= $\v;
                                    C =:= $\b; C =:= $\f; C =:= $\e ->
    printable_latin1_list(T);
printable_latin1_list([]) -> true;
printable_latin1_list(_) -> false.

printable_unicode_list([C | T]) when C >= 32, C =< 126 -> printable_unicode_list(T);
printable_unicode_list([C | T]) when C >= 160, C < 16#D800 -> printable_unicode_list(T);
printable_unicode_list([C | T]) when C > 16#DFFF, C < 16#FFFE -> printable_unicode_list(T);
printable_unicode_list([C | T]) when C > 16#FFFF, C =< 16#10FFFF -> printable_unicode_list(T);
printable_unicode_list([C | T]) when C =:= $\n; C =:= $\r; C =:= $\t; C =:= $\v;
                                     C =:= $\b; C =:= $\f; C =:= $\e ->
    printable_unicode_list(T);
printable_unicode_list([]) -> true;
printable_unicode_list(_) -> false.

%% ---- scan_format / build_text -------------------------------------------

%% Literal text stays as characters; each directive becomes a map holding
%% its control character, width, precision, pad character, adjustment,
%% encoding and the arguments it consumes.
scan_format(Format, Args) -> scan(lists:flatten(Format), Args, []).

scan([], _, Acc) -> lists:reverse(Acc);
scan([$~ | T], Args, Acc) ->
    {Width, Adjust, T1, Args1} = field(T, Args),
    {Prec, T2, Args2} = precision(T1, Args1),
    {Pad, T3, Args3} = padding(T2, Args2),
    {Mods, [Ctl | T4]} = modifiers(T3, []),
    {Taken, Rest} = take_args(Ctl, Args3),
    Spec = #{control_char => Ctl, args => Taken, width => Width, adjust => Adjust,
             precision => Prec, pad_char => Pad,
             encoding => case lists:member($t, Mods) of true -> unicode; false -> latin1 end,
             strings => not lists:member($l, Mods),
             maps_order => case {lists:member($k, Mods), lists:member($K, Mods)} of
                               {true, _} -> ordered;
                               {_, true} -> reversed;
                               _ -> undefined
                           end},
    scan(T4, Rest, [Spec | Acc]);
scan([C | T], Args, Acc) -> scan(T, Args, [C | Acc]).

field([$* | T], [W | Args]) -> signed(W, T, Args);
field([$- | T], Args) ->
    {W, T1} = number(T),
    {W, left, T1, Args};
field(T, Args) ->
    case number(T) of
        {none, T1} -> {none, right, T1, Args};
        {W, T1} -> {W, right, T1, Args}
    end.

signed(W, T, Args) when W < 0 -> {-W, left, T, Args};
signed(W, T, Args) -> {W, right, T, Args}.

precision([$., $* | T], [P | Args]) -> {P, T, Args};
precision([$. | T], Args) ->
    case number(T) of
        {none, _} -> {none, [$. | T], Args};
        {P, T1} -> {P, T1, Args}
    end;
precision(T, Args) -> {none, T, Args}.

padding([$., $* | T], [C | Args]) -> {C, T, Args};
padding([$., C | T], Args) -> {C, T, Args};
padding(T, Args) -> {$\s, T, Args}.

number(T) ->
    {Ds, Rest} = lists:splitwith(fun(C) -> C >= $0 andalso C =< $9 end, T),
    case Ds of
        [] -> {none, Rest};
        _ -> {list_to_integer(Ds), Rest}
    end.

modifiers([M | T], Acc) when M =:= $t; M =:= $l; M =:= $k; M =:= $K ->
    modifiers(T, [M | Acc]);
modifiers(T, Acc) -> {Acc, T}.

take_args(C, Args) when C =:= $~; C =:= $n -> {[], Args};
take_args(C, [A | Args]) when C =:= $W; C =:= $P ->
    [D | Rest] = Args,
    {[A, D], Rest};
take_args(_, [A | Args]) -> {[A], Args}.

build_text(Cs) -> build_text(Cs, []).

build_text(Cs, _Options) -> [build_one(C) || C <- Cs].

build_one(C) when is_integer(C) -> C;
build_one(#{control_char := Ctl, args := Args, width := Width, adjust := Adjust,
            precision := Prec, pad_char := Pad, encoding := Enc,
            strings := Strings, maps_order := Order}) ->
    W = case Width of
            none -> "";
            _ when Adjust =:= left -> [$- | integer_to_list(Width)];
            _ -> integer_to_list(Width)
        end,
    P2 = case {Prec, Pad} of
             {none, $\s} -> "";
             {none, _} -> [$., $., Pad];
             {_, $\s} -> [$. | integer_to_list(Prec)];
             _ -> [$. | integer_to_list(Prec)] ++ [$., Pad]
         end,
    Mods = (case Enc of unicode -> "t"; _ -> "" end)
        ++ (case Strings of false -> "l"; _ -> "" end)
        ++ (case Order of ordered -> "k"; reversed -> "K"; _ -> "" end),
    io_lib:format([$~ | W ++ P2 ++ Mods ++ [Ctl]], Args).

%% ---- fread ----------------------------------------------------------------

%% Supports ~d, ~u, ~f, ~s, ~a, ~c and literal text over the whole input;
%% there is no continuation: input that runs out gives {error, {fread, input}}.
fread(Format, Input) when is_list(Format), is_list(Input) ->
    try fread_1(Format, Input, []) of
        {Vals, Rest} -> {ok, Vals, Rest}
    catch
        throw:What -> {error, {fread, What}}
    end.

fread_1([], Input, Acc) -> {lists:reverse(Acc), Input};
fread_1([$~, C | F], Input, Acc) when C =:= $d; C =:= $u ->
    {Sign, In1} = fread_sign(skip_ws(Input)),
    case lists:splitwith(fun(X) -> X >= $0 andalso X =< $9 end, In1) of
        {[], _} -> throw(integer);
        {Ds, Rest} -> fread_1(F, Rest, [Sign * list_to_integer(Ds) | Acc])
    end;
fread_1([$~, $f | F], Input, Acc) ->
    case string:to_float(skip_ws(Input)) of
        {Float, Rest} when is_float(Float) -> fread_1(F, Rest, [Float | Acc]);
        _ -> throw(float)
    end;
fread_1([$~, $s | F], Input, Acc) ->
    case lists:splitwith(fun(X) -> not is_ws(X) end, skip_ws(Input)) of
        {[], _} -> throw(input);
        {Word, Rest} -> fread_1(F, Rest, [Word | Acc])
    end;
fread_1([$~, $a | F], Input, Acc) ->
    case lists:splitwith(fun(X) -> not is_ws(X) end, skip_ws(Input)) of
        {[], _} -> throw(input);
        {Word, Rest} -> fread_1(F, Rest, [list_to_atom(Word) | Acc])
    end;
fread_1([$~, $c | F], [Ch | Rest], Acc) -> fread_1(F, Rest, [[Ch] | Acc]);
fread_1([$~, $c | _], [], _) -> throw(input);
fread_1([$~, $~ | F], [$~ | Rest], Acc) -> fread_1(F, Rest, Acc);
fread_1([C | F], Input, Acc) ->
    case is_ws(C) of
        true -> fread_1(F, skip_ws(Input), Acc);
        false ->
            case Input of
                [C | Rest] -> fread_1(F, Rest, Acc);
                _ -> throw(input)
            end
    end.

fread_sign([$- | T]) -> {-1, T};
fread_sign([$+ | T]) -> {1, T};
fread_sign(T) -> {1, T}.

is_ws(C) -> C =:= $\s orelse C =:= $\t orelse C =:= $\n orelse C =:= $\r.
skip_ws(L) -> lists:dropwhile(fun is_ws/1, L).
