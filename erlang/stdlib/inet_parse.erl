%% Project-owned subset of inet_parse: IP address parsing and printing.
%% No OTP implementation is vendored. Behaviour follows OTP 29, which the
%% inet_parse_* test fixtures compare against on BEAM.
-module(inet_parse).
-define(IS_OCTET(X), (is_integer(X) andalso X >= 0 andalso X =< 255)).
-define(IS_WORD(X), (is_integer(X) andalso X >= 0 andalso X =< 65535)).

-export([address/1, ipv4_address/1, ipv4strict_address/1,
         ipv6_address/1, ipv6strict_address/1, ntoa/1]).

%% address(String) -> {ok, IPAddress} | {error, einval}
address(Cs) ->
    case ipv4_address(Cs) of
        {ok, _} = Ok -> Ok;
        _ -> ipv6_address(Cs)
    end.

%% ipv4_address(String): one to four parts, each decimal, octal (leading 0)
%% or hex (0x); the last part fills the remaining bytes.
ipv4_address(Cs) when is_list(Cs) ->
    case parts(Cs, [], []) of
        {ok, Texts} when length(Texts) >= 1, length(Texts) =< 4 ->
            case numbers(Texts, []) of
                {ok, Nums} -> ipv4_from_parts(Nums);
                error -> {error, einval}
            end;
        _ -> {error, einval}
    end;
ipv4_address(_) ->
    {error, einval}.

%% ipv4strict_address(String): exactly four decimal parts, no leading zeros.
ipv4strict_address(Cs) when is_list(Cs) ->
    case parts(Cs, [], []) of
        {ok, [_, _, _, _] = Texts} ->
            case strict_numbers(Texts, []) of
                {ok, [A, B, C, D]} -> {ok, {A, B, C, D}};
                error -> {error, einval}
            end;
        _ -> {error, einval}
    end;
ipv4strict_address(_) ->
    {error, einval}.

parts([], Cur, Acc) ->
    {ok, lists:reverse([lists:reverse(Cur) | Acc])};
parts([$. | Rest], Cur, Acc) ->
    parts(Rest, [], [lists:reverse(Cur) | Acc]);
parts([C | Rest], Cur, Acc) ->
    parts(Rest, [C | Cur], Acc).

numbers([], Acc) -> {ok, lists:reverse(Acc)};
numbers([Text | Rest], Acc) ->
    case number(Text) of
        {ok, N} -> numbers(Rest, [N | Acc]);
        error -> error
    end.

number([$0, X | Hex]) when (X =:= $x orelse X =:= $X), Hex =/= [] ->
    digits(Hex, 16, 0);
number([$0 | Oct]) when Oct =/= [] ->
    digits(Oct, 8, 0);
number([_ | _] = Dec) ->
    digits(Dec, 10, 0);
number(_) ->
    error.

digits([], _Base, Acc) -> {ok, Acc};
digits([C | Rest], Base, Acc) ->
    case digit(C) of
        D when D < Base -> digits(Rest, Base, Acc * Base + D);
        _ -> error
    end.

digit(C) when C >= $0, C =< $9 -> C - $0;
digit(C) when C >= $a, C =< $f -> C - $a + 10;
digit(C) when C >= $A, C =< $F -> C - $A + 10;
digit(_) -> 255.

strict_numbers([], Acc) -> {ok, lists:reverse(Acc)};
strict_numbers([Text | Rest], Acc) ->
    case strict_octet(Text) of
        {ok, N} -> strict_numbers(Rest, [N | Acc]);
        error -> error
    end.

strict_octet("0") -> {ok, 0};
strict_octet([$0 | _]) -> error;
strict_octet([_, _ | _] = Text) when length(Text) =< 3 -> octet(Text);
strict_octet([_] = Text) -> octet(Text);
strict_octet(_) -> error.

octet(Text) ->
    case digits(Text, 10, 0) of
        {ok, N} when N =< 255 -> {ok, N};
        _ -> error
    end.

ipv4_from_parts([A]) when A < 16#100000000 ->
    {ok, {A bsr 24, (A bsr 16) band 255, (A bsr 8) band 255, A band 255}};
ipv4_from_parts([A, B]) when A < 256, B < 16#1000000 ->
    {ok, {A, B bsr 16, (B bsr 8) band 255, B band 255}};
ipv4_from_parts([A, B, C]) when A < 256, B < 256, C < 16#10000 ->
    {ok, {A, B, C bsr 8, C band 255}};
ipv4_from_parts([A, B, C, D]) when A < 256, B < 256, C < 256, D < 256 ->
    {ok, {A, B, C, D}};
ipv4_from_parts(_) ->
    {error, einval}.

%% ipv6_address(String): colon-hex groups with one "::", an optional trailing
%% strict dotted quad and an optional %zone suffix (see scope_id/1).
ipv6_address(Cs) ->
    case ipv6strict_address(Cs) of
        {ok, _} = Ok -> Ok;
        {error, _} = Error ->
            %% IPv4 text maps into ::ffff:0:0/96.
            case ipv4_address(Cs) of
                {ok, {A, B, C, D}} -> {ok, {0, 0, 0, 0, 0, 16#ffff, A * 256 + B, C * 256 + D}};
                {error, _} -> Error
            end
    end.

ipv6strict_address(Cs) when is_list(Cs) ->
    case split_zone(Cs, []) of
        {ok, Addr, none} -> v6(Addr);
        {ok, Addr, Zone} ->
            %% Only link-local unicast and link-local multicast name a zone.
            case {v6(Addr), scope_id(Zone)} of
                {{ok, {W, 0, C, D, E, F, G, H}}, {ok, Scope}} when W =:= 16#fe80; W =:= 16#ff02 ->
                    {ok, {W, Scope, C, D, E, F, G, H}};
                _ -> {error, einval}
            end
    end;
ipv6strict_address(_) ->
    {error, einval}.

%% As OTP reads a zone: one starting with 0 is a decimal scope id that fits
%% 16 bits and replaces the address's second word, which must be 0, as ntoa/1 writes it back;
%% any other zone name is accepted and carries no id.
scope_id([$0 | _] = Digits) ->
    case digits(Digits, 10, 0) of
        {ok, N} when N =< 16#ffff -> {ok, N};
        _ -> error
    end;
scope_id(_) -> {ok, 0}.

split_zone([$% | Zone], Acc) when Acc =/= [] ->
    {ok, lists:reverse(Acc), Zone};
split_zone([$% | _], _) -> {ok, "%", bad};
split_zone([C | Rest], Acc) -> split_zone(Rest, [C | Acc]);
split_zone([], Acc) -> {ok, lists:reverse(Acc), none}.

v6(Addr) ->
    case lists:member($:, Addr) of
        false -> {error, einval};
        true ->
            case v6_groups(Addr) of
                {ok, Groups, Compress} -> v6_assemble(Groups, Compress);
                error -> {error, einval}
            end
    end.

%% Groups come back as a list of 16-bit values with the position of "::"
%% (or none) so that the zero fill can be inserted there.
v6_groups(Addr) ->
    case split_compress(Addr) of
        {Head, none} ->
            case v6_run(Head, true) of
                {ok, Gs} -> {ok, Gs, none};
                error -> error
            end;
        {Head, Tail} ->
            case {v6_run(Head, false), v6_run(Tail, true)} of
                {{ok, H}, {ok, T}} -> {ok, H ++ T, length(H)};
                _ -> error
            end
    end.

split_compress(Addr) ->
    case split_at_double_colon(Addr, []) of
        none -> {Addr, none};
        {Head, Tail} ->
            case has_double_colon(Tail) of
                true -> {Head, bad};
                false -> {Head, Tail}
            end
    end.

split_at_double_colon([$:, $: | Tail], Acc) -> {lists:reverse(Acc), Tail};
split_at_double_colon([C | Rest], Acc) -> split_at_double_colon(Rest, [C | Acc]);
split_at_double_colon([], _) -> none.

has_double_colon([$:, $: | _]) -> true;
has_double_colon([_ | Rest]) -> has_double_colon(Rest);
has_double_colon([]) -> false.

split_all(Text, Sep) -> split_all(Text, Sep, [], []).

split_all([], _, Cur, Acc) -> lists:reverse([lists:reverse(Cur) | Acc]);
split_all([Sep | Rest], Sep, Cur, Acc) -> split_all(Rest, Sep, [], [lists:reverse(Cur) | Acc]);
split_all([C | Rest], Sep, Cur, Acc) -> split_all(Rest, Sep, [C | Cur], Acc).

v6_run(bad, _) -> error;
v6_run([], _) -> {ok, []};
v6_run(Text, AllowV4) ->
    Items = split_all(Text, $:),
    v6_items(Items, AllowV4, []).

v6_items([], _, Acc) -> {ok, lists:reverse(Acc)};
v6_items([Item], true, Acc) ->
    case lists:member($., Item) of
        true ->
            case ipv4strict_address(Item) of
                {ok, {A, B, C, D}} -> {ok, lists:reverse(Acc, [A * 256 + B, C * 256 + D])};
                _ -> error
            end;
        false -> v6_item(Item, [], true, Acc)
    end;
v6_items([Item | Rest], AllowV4, Acc) ->
    v6_item(Item, Rest, AllowV4, Acc).

v6_item(Item, Rest, AllowV4, Acc) when length(Item) >= 1, length(Item) =< 4 ->
    case digits(Item, 16, 0) of
        {ok, N} -> v6_items(Rest, AllowV4, [N | Acc]);
        error -> error
    end;
v6_item(_, _, _, _) ->
    error.

v6_assemble(Groups, none) when length(Groups) =:= 8 ->
    {ok, list_to_tuple(Groups)};
v6_assemble(Groups, Pos) when is_integer(Pos), length(Groups) < 8 ->
    {Head, Tail} = lists:split(Pos, Groups),
    Fill = lists:duplicate(8 - length(Groups), 0),
    {ok, list_to_tuple(Head ++ Fill ++ Tail)};
v6_assemble(_, _) ->
    {error, einval}.

%% ntoa(IPAddress) -> string() | {error, einval}
ntoa({A, B, C, D}) when ?IS_OCTET(A), ?IS_OCTET(B), ?IS_OCTET(C), ?IS_OCTET(D) ->
    integer_to_list(A) ++ "." ++ integer_to_list(B) ++ "." ++
        integer_to_list(C) ++ "." ++ integer_to_list(D);
ntoa({0, 0, 0, 0, 0, 0, 0, 0}) -> "::";
ntoa({0, 0, 0, 0, 0, 0, 0, 1}) -> "::1";
ntoa({0, 0, 0, 0, 0, 0, G, H}) when ?IS_WORD(G), ?IS_WORD(H) ->
    "::" ++ ntoa({G bsr 8, G band 255, H bsr 8, H band 255});
ntoa({0, 0, 0, 0, 0, 16#ffff, G, H}) when ?IS_WORD(G), ?IS_WORD(H) ->
    "::ffff:" ++ ntoa({G bsr 8, G band 255, H bsr 8, H band 255});
ntoa({W, B, C, D, E, F, G, H}) when (W =:= 16#fe80 orelse W =:= 16#ff02), B =/= 0,
        ?IS_WORD(B), ?IS_WORD(C), ?IS_WORD(D), ?IS_WORD(E), ?IS_WORD(F), ?IS_WORD(G), ?IS_WORD(H) ->
    compress([W, 0, C, D, E, F, G, H]) ++ "%0" ++ integer_to_list(B);
ntoa({A, B, C, D, E, F, G, H} = Addr) when ?IS_WORD(A), ?IS_WORD(B), ?IS_WORD(C),
        ?IS_WORD(D), ?IS_WORD(E), ?IS_WORD(F), ?IS_WORD(G), ?IS_WORD(H) ->
    compress(tuple_to_list(Addr));
ntoa(_) ->
    {error, einval}.

%% The longest run of at least two zero groups becomes "::"; on a tie the first
%% run wins.
compress(Groups) ->
    case longest_zero_run(Groups, 0, 0, 0, 0, 0) of
        {0, _} -> join_groups(Groups);
        {Len, Start} ->
            {Head, Rest} = lists:split(Start, Groups),
            {_Zeros, Tail} = lists:split(Len, Rest),
            join_groups(Head) ++ "::" ++ join_groups(Tail)
    end.

longest_zero_run([], Pos, Cur, CurStart, Best, BestStart) ->
    finish_run(Cur, CurStart, Best, BestStart, Pos);
longest_zero_run([0 | Rest], Pos, Cur, CurStart, Best, BestStart) ->
    Start = case Cur of 0 -> Pos; _ -> CurStart end,
    longest_zero_run(Rest, Pos + 1, Cur + 1, Start, Best, BestStart);
longest_zero_run([_ | Rest], Pos, Cur, CurStart, Best, BestStart) ->
    {B, BS} = pick_run(Cur, CurStart, Best, BestStart),
    longest_zero_run(Rest, Pos + 1, 0, 0, B, BS).

finish_run(Cur, CurStart, Best, BestStart, _Pos) ->
    {B, BS} = pick_run(Cur, CurStart, Best, BestStart),
    case B >= 2 of
        true -> {B, BS};
        false -> {0, 0}
    end.

pick_run(Cur, CurStart, Best, _BestStart) when Cur > Best -> {Cur, CurStart};
pick_run(_, _, Best, BestStart) -> {Best, BestStart}.

join_groups(Groups) ->
    lists:flatten(lists:join(":", [hex(G) || G <- Groups])).

hex(N) when N < 16 -> [hex_digit(N)];
hex(N) -> hex(N div 16) ++ [hex_digit(N rem 16)].

hex_digit(D) when D < 10 -> $0 + D;
hex_digit(D) -> $a + D - 10.
