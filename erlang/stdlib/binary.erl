%% Project-owned binary functions built on the native binary:match/3 and
%% binary:split/3. A compiled pattern is the normalized list of binaries
%% instead of OTP's opaque reference, and every function accepts it.
-module(binary).
-export([compile_pattern/1, matches/2, matches/3, replace/3, replace/4,
         encode_unsigned/1, encode_hex/2, join/2, list_to_bin/1,
         longest_common_suffix/1, part/2]).

compile_pattern(Pattern) when is_binary(Pattern), Pattern =/= <<>> -> [Pattern];
compile_pattern([_ | _] = Patterns) ->
    [P || P <- Patterns, is_binary(P) andalso P =/= <<>> orelse erlang:error(badarg, [Patterns])];
compile_pattern(Pattern) -> erlang:error(badarg, [Pattern]).

matches(Subject, Pattern) -> matches(Subject, Pattern, []).

%% Non-overlapping {Position, Length} pairs from left to right.
matches(Subject, Pattern, Options) when is_binary(Subject), is_list(Options) ->
    Pat = compile_pattern(Pattern),
    {Start, Len} = scope(Subject, Options),
    matches_from(Subject, Pat, Start, Start + Len, []).

matches_from(Subject, Pat, From, End, Acc) when From =< End ->
    case binary:match(Subject, Pat, [{scope, {From, End - From}}]) of
        nomatch -> lists:reverse(Acc);
        {Pos, Len} -> matches_from(Subject, Pat, Pos + Len, End, [{Pos, Len} | Acc])
    end;
matches_from(_, _, _, _, Acc) -> lists:reverse(Acc).

scope(Subject, Options) ->
    case lists:keyfind(scope, 1, Options) of
        {scope, {Start, Len}} when is_integer(Start), is_integer(Len), Start >= 0,
                                   Start + Len >= Start, Start + Len =< byte_size(Subject) ->
            {Start, Len};
        {scope, {Start, Len}} when is_integer(Start), is_integer(Len), Len < 0,
                                   Start + Len >= 0, Start =< byte_size(Subject) ->
            {Start + Len, -Len};
        false -> {0, byte_size(Subject)};
        _ -> erlang:error(badarg, [Subject, Options])
    end.

replace(Subject, Pattern, Replacement) -> replace(Subject, Pattern, Replacement, []).

%% Options: global, {scope, {Start, Length}}, {insert_replaced, Pos | [Pos]}.
replace(Subject, Pattern, Replacement, Options) when is_binary(Subject), is_list(Options) ->
    Matches = case lists:member(global, Options) of
                  true -> matches(Subject, Pattern, Options);
                  false ->
                      case matches(Subject, Pattern, Options) of
                          [First | _] -> [First];
                          [] -> []
                      end
              end,
    Inserts = case lists:keyfind(insert_replaced, 1, Options) of
                  {insert_replaced, P} when is_integer(P) -> [P];
                  {insert_replaced, Ps} when is_list(Ps) -> Ps;
                  false -> []
              end,
    iolist_to_binary(replace_matches(Subject, Matches, 0, Replacement, Inserts)).

replace_matches(Subject, [], From, _, _) ->
    [binary:part(Subject, From, byte_size(Subject) - From)];
replace_matches(Subject, [{Pos, Len} | Rest], From, Replacement, Inserts) ->
    Matched = binary:part(Subject, Pos, Len),
    Text = case is_function(Replacement, 1) of
               true -> Replacement(Matched);
               false -> Replacement
           end,
    [binary:part(Subject, From, Pos - From), insert_matched(Text, Matched, Inserts)
     | replace_matches(Subject, Rest, Pos + Len, Replacement, Inserts)].

insert_matched(Text, _, []) -> Text;
insert_matched(Text, Matched, Inserts) ->
    Bin = iolist_to_binary(Text),
    Sorted = lists:sort(Inserts),
    cut(Bin, Sorted, 0, Matched).

cut(Bin, [], From, _) -> [binary:part(Bin, From, byte_size(Bin) - From)];
cut(Bin, [P | Ps], From, Matched) when P >= From, P =< byte_size(Bin) ->
    [binary:part(Bin, From, P - From), Matched | cut(Bin, Ps, P, Matched)];
cut(Bin, _, _, _) -> erlang:error(badarg, [Bin]).

encode_unsigned(N) when is_integer(N), N >= 0 -> encode_unsigned(N, []);
encode_unsigned(N) -> erlang:error(badarg, [N]).
encode_unsigned(0, []) -> <<0>>;
encode_unsigned(0, Acc) -> list_to_binary(Acc);
encode_unsigned(N, Acc) -> encode_unsigned(N bsr 8, [N band 255 | Acc]).

encode_hex(Bin, Case) when is_binary(Bin), (Case =:= lowercase orelse Case =:= uppercase) ->
    Base = case Case of lowercase -> $a; uppercase -> $A end,
    << <<(hex_digit(H, Base)), (hex_digit(L, Base))>> || <<H:4, L:4>> <= Bin >>.

hex_digit(N, _) when N < 10 -> $0 + N;
hex_digit(N, Base) -> Base + N - 10.

join([], Sep) when is_binary(Sep) -> <<>>;
join([H | T], Sep) when is_binary(Sep) ->
    iolist_to_binary([H | [[Sep, B] || B <- T]]).

list_to_bin(List) -> iolist_to_binary(List).

longest_common_suffix([_ | _] = Bins) ->
    Reversed = [list_to_binary(lists:reverse(binary_to_list(B))) || B <- Bins],
    binary:longest_common_prefix(Reversed).

part(Subject, {Start, Length}) when is_binary(Subject), is_integer(Start), is_integer(Length) ->
    Size = byte_size(Subject),
    {From, Len} = case Length < 0 of
                      true -> {Start + Length, -Length};
                      false -> {Start, Length}
                  end,
    case From >= 0 andalso From + Len =< Size of
        true -> binary:part(Subject, From, Len);
        false -> erlang:error(badarg, [Subject, {Start, Length}])
    end;
part(Subject, Other) -> erlang:error(badarg, [Subject, Other]).
