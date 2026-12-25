%% logger's default formatter, as OTP's logger_formatter prints single-line
%% events: a template over the event's level, message and metadata.
%%
%% Supported config: template, single_line, depth, max_size, report_cb,
%% time_offset and time_designator. Not supported: legacy_header (the
%% multi-line "=ERROR REPORT====" form) and chars_limit.
-module(logger_formatter).
-export([format/2, check_config/1]).

format(#{level := Level, msg := Msg, meta := Meta}, Config0) when is_map(Config0) ->
    Config = add_default_config(Config0),
    Template = maps:get(template, Config),
    Linear = linearize_template(Meta, Template),
    {Before, AtMsg} = lists:splitwith(fun(msg) -> false; (_) -> true end, Linear),
    {DoMsg, After} = case AtMsg of
                         [msg | Rest] -> {true, Rest};
                         _ -> {false, AtMsg}
                     end,
    B = do_format(Level, Meta, Before, Config),
    A = do_format(Level, Meta, After, Config),
    MsgStr = case DoMsg of
                 true ->
                     Str = format_msg(Msg, Meta, Config),
                     case maps:get(single_line, Config) of
                         true -> single_line(lists:flatten(Str));
                         false -> Str
                     end;
                 false ->
                     ""
             end,
    truncate(B, MsgStr, A, maps:get(max_size, Config)).

check_config(Config) when is_map(Config) ->
    ok;
check_config(Config) ->
    {error, {invalid_formatter_config, Config}}.

%% ---------------------------------------------------------------------
%% Template

add_default_config(Config0) ->
    Config = maps:merge(#{single_line => true, time_designator => $T,
                          time_offset => "", depth => unlimited,
                          max_size => unlimited}, Config0),
    case Config of
        #{template := _} -> Config;
        #{single_line := true} ->
            Config#{template => [time, " ", level, ": ", msg, "\n"]};
        _ ->
            Config#{template => [time, " ", level, ":", "\n", msg, "\n"]}
    end.

linearize_template(Data, [{Key, IfExist, Else} | Format]) ->
    Branch = case value(Key, Data) of
                 {ok, _} -> linearize_template(Data, IfExist);
                 error -> linearize_template(Data, Else)
             end,
    Branch ++ linearize_template(Data, Format);
linearize_template(Data, [StrOrKey | Format]) ->
    [StrOrKey | linearize_template(Data, Format)];
linearize_template(_Data, []) ->
    [].

do_format(Level, Data, [level | Format], Config) ->
    [atom_to_list(Level) | do_format(Level, Data, Format, Config)];
do_format(Level, Data, [Key | Format], Config)
  when is_atom(Key); (is_list(Key) andalso is_atom(hd(Key))) ->
    String = case value(Key, Data) of
                 {ok, Value} -> to_string(Key, Value, Config);
                 error -> ""
             end,
    [String | do_format(Level, Data, Format, Config)];
do_format(Level, Data, [Str | Format], Config) ->
    [Str | do_format(Level, Data, Format, Config)];
do_format(_Level, _Data, [], _Config) ->
    [].

value(Key, Meta) when is_atom(Key), is_map(Meta) ->
    case Meta of
        #{Key := Value} -> {ok, Value};
        _ -> error
    end;
value([Key | Keys], Meta) when is_map(Meta) ->
    case Meta of
        #{Key := Value} -> value(Keys, Value);
        _ -> error
    end;
value([], Value) ->
    {ok, Value};
value(_, _) ->
    error.

to_string(time, Time, Config) when is_integer(Time) -> format_time(Time, Config);
to_string(mfa, {M, F, A}, _) when is_atom(M), is_atom(F), is_integer(A) ->
    io_lib:format("~tw:~tw/~w", [M, F, A]);
to_string(mfa, {M, F, A}, _) when is_atom(M), is_atom(F), is_list(A) ->
    io_lib:format("~tw:~tw/~w", [M, F, length(A)]);
to_string(_, Value, Config) -> to_string(Value, Config).

to_string(X, _) when is_atom(X) -> atom_to_list(X);
to_string(X, _) when is_integer(X) -> integer_to_list(X);
to_string(X, Config) when is_list(X) ->
    case X =/= [] andalso string_p(lists:flatten(X)) of
        true -> X;
        false -> io_lib:format(p(Config), [X])
    end;
to_string(X, Config) ->
    io_lib:format(p(Config), [X]).

p(#{single_line := true}) -> "~0tp";
p(_) -> "~tp".

string_p(List) ->
    lists:all(fun(C) -> is_integer(C) andalso
                        ((C >= 32 andalso C =< 126) orelse
                         (C >= 160 andalso C =< 16#10FFFF) orelse
                         C =:= $\n orelse C =:= $\r orelse C =:= $\t) end, List).

%% ---------------------------------------------------------------------
%% Message

format_msg({string, Chardata}, Meta, Config) ->
    format_msg({"~ts", [Chardata]}, Meta, Config);
format_msg({report, _} = Msg, Meta, #{report_cb := Fun} = Config)
  when is_function(Fun, 1) ->
    format_msg(Msg, Meta#{report_cb => Fun}, maps:remove(report_cb, Config));
format_msg({report, Report}, #{report_cb := Fun} = Meta, Config) when is_function(Fun, 1) ->
    try Fun(Report) of
        {Format, Args} when is_list(Format), is_list(Args) ->
            format_msg({Format, Args}, maps:remove(report_cb, Meta), Config);
        Other ->
            P = p(Config),
            format_msg({"REPORT_CB/1 ERROR: " ++ P ++ "; Returned: " ++ P,
                        [Report, Other]}, Meta, Config)
    catch
        C:R ->
            P = p(Config),
            format_msg({"REPORT_CB/1 CRASH: " ++ P ++ "; Reason: " ++ P,
                        [Report, {C, R}]}, Meta, Config)
    end;
format_msg({report, Report}, #{report_cb := Fun} = Meta, Config) when is_function(Fun, 2) ->
    try Fun(Report, maps:with([depth, single_line], Config)) of
        Chardata when is_list(Chardata); is_binary(Chardata) ->
            unicode:characters_to_list(Chardata);
        Other ->
            P = p(Config),
            format_msg({"REPORT_CB/2 ERROR: " ++ P ++ "; Returned: " ++ P,
                        [Report, Other]}, Meta, Config)
    catch
        C:R ->
            P = p(Config),
            format_msg({"REPORT_CB/2 CRASH: " ++ P ++ "; Reason: " ++ P,
                        [Report, {C, R}]}, Meta, Config)
    end;
format_msg({report, Report}, Meta, Config) ->
    format_msg({report, Report}, Meta#{report_cb => fun logger:format_report/1}, Config);
format_msg({Format, Args}, _Meta, #{depth := Depth, single_line := Single}) ->
    format_text(Format, Args, Depth, Single).

format_text(Format, Args, Depth, Single) ->
    try
        {Format1, Args1} = reformat(Format, Args, Depth, Single),
        io_lib:format(Format1, Args1)
    catch
        _:_ ->
            P = case Single of true -> "~0tp"; false -> "~tp" end,
            Error = "FORMAT ERROR: " ++ P ++ " - " ++ P,
            case Format of
                Error -> erlang:error(badarg);
                _ -> format_text(Error, [Format, Args], Depth, Single)
            end
    end.

%% Single-line output gives ~p and ~P field width 0; a depth turns ~p and ~w
%% into ~P and ~W with the depth as the extra argument.
reformat(Format, Args, unlimited, false) when is_list(Format) ->
    {Format, Args};
reformat(Format, Args, Depth, Single) when is_list(Format) ->
    {Out, ArgsOut} = reformat_loop(Format, Args, Depth, Single, [], []),
    {lists:flatten(Out), ArgsOut}.

reformat_loop([], Args, _Depth, _Single, Out, ArgsOut) ->
    %% Surplus arguments stay, so the formatting error is raised as before.
    {lists:reverse(Out), lists:reverse(ArgsOut) ++ Args};
reformat_loop([$~ | Rest], Args, Depth, Single, Out, ArgsOut) ->
    {Spec, Ctrl, Rest1} = scan_directive(Rest),
    {Taken, Args1} = take_args(Spec, Ctrl, Args),
    {Text, Extra} = rewrite(Spec, Ctrl, Depth, Single),
    reformat_loop(Rest1, Args1, Depth, Single,
                  [Text | Out], lists:reverse(Taken ++ Extra) ++ ArgsOut);
reformat_loop([C | Rest], Args, Depth, Single, Out, ArgsOut) ->
    reformat_loop(Rest, Args, Depth, Single, [C | Out], ArgsOut).

%% Splits "10.2tp..." into {{Width, Precision, PadAndMods}, Ctrl, Rest}.
scan_directive(S) ->
    {Width, S1} = scan_field(S),
    {Prec, S2} = case S1 of
                     [$. | T] -> {P, T1} = scan_field(T), {{prec, P}, T1};
                     _ -> {none, S1}
                 end,
    {Pad, S3} = case S2 of
                    [$., PadChar | T2] when Prec =/= none -> {[$., PadChar], T2};
                    _ -> {[], S2}
                end,
    {Mods, [Ctrl | Rest]} = lists:splitwith(fun(C) -> C =:= $t orelse C =:= $l orelse C =:= $k end, S3),
    {{Width, Prec, Pad, Mods}, Ctrl, Rest}.

scan_field([$* | T]) -> {star, T};
scan_field([$- | T]) -> {W, T1} = scan_digits(T), {{neg, W}, T1};
scan_field(S) -> scan_digits(S).

scan_digits(S) ->
    {Digits, Rest} = lists:splitwith(fun(C) -> C >= $0 andalso C =< $9 end, S),
    {Digits, Rest}.

take_args({Width, Prec, _Pad, _Mods}, Ctrl, Args) ->
    Stars = length([x || star <- [Width]]) + length([x || {prec, star} <- [Prec]]),
    Needs = Stars + case Ctrl of
                        $n -> 0;
                        $~ -> 0;
                        _ -> 1
                    end,
    split(Needs, Args).

split(N, List) when N > 0, List =/= [] ->
    [H | T] = List,
    {Head, Tail} = split(N - 1, T),
    {[H | Head], Tail};
split(_, List) ->
    {[], List}.

rewrite({Width, Prec, Pad, Mods}, Ctrl, Depth, Single) ->
    W1 = case {Single, Ctrl, Width} of
             {true, C, []} when C =:= $p; C =:= $P -> "0";
             _ -> width_text(Width)
         end,
    {Ctrl1, Extra} = case {Depth, Ctrl} of
                         {D, $p} when is_integer(D) -> {$P, [D]};
                         {D, $w} when is_integer(D) -> {$W, [D]};
                         _ -> {Ctrl, []}
                     end,
    {[$~, W1, prec_text(Prec), Pad, Mods, Ctrl1], Extra}.

width_text(star) -> "*";
width_text({neg, W}) -> [$- | W];
width_text(W) -> W.

prec_text(none) -> "";
prec_text({prec, star}) -> ".*";
prec_text({prec, P}) -> [$. | P].

%% Trims the ends, then replaces each newline with ", " and drops the spaces
%% after it, so the whole message sits on one line.
single_line(Str) ->
    join_lines(lists:reverse(trim_leading(lists:reverse(trim_leading(Str)))), []).

trim_leading([C | T]) when C =:= $\s; C =:= $\r; C =:= $\n -> trim_leading(T);
trim_leading(S) -> S.

join_lines([], Acc) -> lists:reverse(Acc);
join_lines([$,, $\r, $\n | T], Acc) -> join_lines(skip_blanks(T), lists:reverse(", ") ++ Acc);
join_lines([$,, $\n | T], Acc) -> join_lines(skip_blanks(T), lists:reverse(", ") ++ Acc);
join_lines([$\r, $\n | T], Acc) -> join_lines(skip_blanks(T), lists:reverse(", ") ++ Acc);
join_lines([$\n | T], Acc) -> join_lines(skip_blanks(T), lists:reverse(", ") ++ Acc);
join_lines([C | T], Acc) -> join_lines(T, [C | Acc]).

skip_blanks([$\s | T]) -> skip_blanks(T);
skip_blanks(T) -> T.

truncate(B, Msg, A, unlimited) ->
    [B, Msg, A];
truncate(B, Msg, A, Size) ->
    String = lists:flatten([B, Msg, A]),
    case length(String) > Size of
        false ->
            String;
        true ->
            case lists:last(String) of
                $\n -> element(1, split(Size - 4, String)) ++ "...\n";
                _ -> element(1, split(Size - 3, String)) ++ "..."
            end
    end.

%% ---------------------------------------------------------------------
%% Time

format_time(SysTime, #{time_offset := Offset, time_designator := Designator}) ->
    {OffsetMicro, Suffix} = offset(SysTime, Offset),
    Local = SysTime + OffsetMicro,
    {{Y, Mo, D}, {H, Mi, S}} = calendar:system_time_to_universal_time(Local, microsecond),
    Micro = Local - (Local div 1000000) * 1000000,
    [pad(Y, 4), $-, pad(Mo, 2), $-, pad(D, 2), Designator,
     pad(H, 2), $:, pad(Mi, 2), $:, pad(S, 2), $., pad(Micro, 6), Suffix].

pad(N, Width) ->
    Digits = integer_to_list(N),
    lists:duplicate(max(0, Width - length(Digits)), $0) ++ Digits.

%% An empty offset means local time; "Z" and "z" are printed as given.
offset(SysTime, "") ->
    Seconds = nera_internal:local_utc_offset(SysTime div 1000000),
    signed_offset(Seconds * 1000000);
offset(_, "Z") -> {0, "Z"};
offset(_, "z") -> {0, "z"};
offset(_, Micro) when is_integer(Micro) -> signed_offset(Micro);
offset(_, [Sign, H1, H2, $:, M1, M2]) when Sign =:= $+; Sign =:= $- ->
    Hours = list_to_integer([H1, H2]),
    Minutes = list_to_integer([M1, M2]),
    Micro = (Hours * 3600 + Minutes * 60) * 1000000,
    signed_offset(case Sign of $- -> -Micro; _ -> Micro end).

signed_offset(Micro) ->
    Abs = abs(Micro) div 1000000,
    Sign = case Micro < 0 of true -> $-; false -> $+ end,
    {Micro, [Sign, pad(Abs div 3600, 2), $:, pad((Abs rem 3600) div 60, 2)]}.
