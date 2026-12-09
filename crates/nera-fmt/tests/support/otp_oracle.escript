#!/usr/bin/env escript
%% Long-running helper: each stdin line is "<hex input> <hex output>" and the
%% answer line is same | input_bad | output_bad | differs. Both texts are
%% scanned and parsed form by form with erl_parse; annotations are cleared
%% before comparing, so only the shape of the tree counts.
main(_) ->
    ok = io:setopts(standard_io, [binary, {encoding, latin1}]),
    loop().

loop() ->
    case io:get_line(standard_io, "") of
        eof -> ok;
        Line ->
            [HI, HO] = binary:split(string:trim(Line), <<" ">>),
            I = binary_to_list(binary:decode_hex(HI)),
            O = binary_to_list(binary:decode_hex(HO)),
            io:format("~s~n", [classify(I, O)]),
            loop()
    end.

classify(I, O) ->
    case forms(I) of
        error -> input_bad;
        FI ->
            case forms(O) of
                error -> output_bad;
                FI -> same;
                _ -> differs
            end
    end.

forms(Src) ->
    case erl_scan:string(Src, 1, []) of
        {ok, Toks, _} ->
            try [strip(F) || F <- split(macros(Toks), [], [])]
            catch _:_ -> error end;
        _ -> error
    end.

%% A macro use is not OTP's business here: stand in an atom for ?NAME.
macros([{'?', A}, {Kind, _, Name} | T]) when Kind =:= atom; Kind =:= var ->
    [{atom, A, list_to_atom("?" ++ atom_to_list(Name))} | macros(T)];
macros([H | T]) -> [H | macros(T)];
macros([]) -> [].

split([], [], Acc) -> lists:reverse(Acc);
split([], _Cur, _Acc) -> throw(trailing);
split([{dot, _} = D | T], Cur, Acc) ->
    {ok, F} = erl_parse:parse_form(lists:reverse([D | Cur])),
    split(T, [], [F | Acc]);
split([Tok | T], Cur, Acc) -> split(T, [Tok | Cur], Acc).

strip(F) -> deep(erl_parse:map_anno(fun(_) -> 0 end, F)).

%% map_anno misses some annotations (record field names); clear any left.
deep(T) when is_tuple(T), tuple_size(T) >= 2, is_atom(element(1, T)), is_integer(element(2, T)) ->
    list_to_tuple([element(1, T), 0 | [deep(X) || X <- tl(tl(tuple_to_list(T)))]]);
deep(T) when is_tuple(T) -> list_to_tuple([deep(X) || X <- tuple_to_list(T)]);
deep(L) when is_list(L) -> [deep(X) || X <- L];
deep(X) -> X.
