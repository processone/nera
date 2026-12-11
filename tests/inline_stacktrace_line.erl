%% EXPECT: inline_stacktrace_line_ok
%% Inline runtime errors name the operation, not an earlier call, operand,
%% or function that used the frame slot. Run this same fixture on BEAM.
-module(inline_stacktrace_line).
-export([test/0, add/1]).
-include("include/inline_stacktrace_ops.hrl").
-define(VALUE(Value), id(Value)).
-define(NESTED_ADD(Value), ?STACK_ADD(Value)).
-define(ADD_BAD_OPERAND, ?STACK_ADD(id(bad_operand))).
-define(ADD_AFTER(Value), begin id(Value), ?ADD_BAD_OPERAND end).

test() ->
    ok = check_add(),
    ok = check_divide(),
    ok = check_negate(),
    ok = check_short_circuit(),
    ok = check_association(),
    ok = check_exact_update(),
    ok = check_send(),
    ok = check_binary(),
    ok = check_match(),
    ok = check_strict_boolean(),
    ok = check_shift(),
    ok = check_macro_add(),
    ok = check_macro_binary(),
    ok = check_nested_macro(),
    ok = check_macro_match(),
    ok = check_multiline_macro(),
    ok = check_multiline_nested_macro(),
    ok = check_macro_pattern(),
    ok = check_macro_pattern_argument(),
    ok = check_reordered_prefix(),
    ok = check_reordered_alias(),
    ok = check_reordered_nested_alias(),
    io:format("inline_stacktrace_line_ok~n"),
    ok.

check_add() ->
    %% Exercise the same stack depth first with a frame that records a call line.
    bad_operand = caught_value(fun warm_frame/1, bad_operand),
    Line = ?LINE + 5,
    ok = caught(fun add/1, bad_operand, add, badarith, Line).

add(X) ->
    X
    + 1.

check_divide() ->
    caught(fun divide/1, 0, divide, badarith, ?LINE + 4).

divide(X) ->
    1
    div id(X).

check_negate() ->
    caught(fun negate/1, bad_operand, negate, badarith, ?LINE + 3).

negate(X) ->
    -
        ?VALUE(X).

check_short_circuit() ->
    caught(fun short_circuit/1, bad_operand, short_circuit, {badarg, bad_operand}, ?LINE + 4).

short_circuit(X) ->
    X
    andalso true.

check_association() ->
    caught(fun associate/1, bad_operand, associate, {badmap, bad_operand}, ?LINE + 4).

associate(X) ->
    X
    #{key =>
        id(1)}.

check_exact_update() ->
    caught(fun exact_update/1, #{}, exact_update, {badkey, key}, ?LINE + 3).

exact_update(X) ->
    X#{key :=
        id(1)}.

check_send() ->
    caught(fun send_message/1, 42, send_message, badarg, ?LINE + 4).

send_message(X) ->
    X
    ! {message,
       id(1)}.

check_binary() ->
    caught(fun construct/1, bad_operand, construct, badarg, ?LINE + 3).

construct(X) ->
    <<1,
      (id(X)):8>>.

check_match() ->
    caught(fun match_pair/1, bad_operand, match_pair, {badmatch, bad_operand}, ?LINE + 3).

match_pair(X) ->
    {ok, Result}
    =
        id(X),
    Result.

check_strict_boolean() ->
    caught(fun strict_boolean/1, bad_operand, strict_boolean, badarg, ?LINE + 4).

strict_boolean(X) ->
    X
    xor id(true).

check_shift() ->
    caught(fun shift/1, bad_operand, shift, badarith, ?LINE + 4).

shift(X) ->
    1
    bsl id(X).

check_macro_add() ->
    caught(fun macro_add/1, bad_operand, macro_add, badarith, ?LINE + 3).

macro_add(X) ->
    ?STACK_ADD(X).

check_macro_binary() ->
    caught(fun macro_binary/1, bad_operand, macro_binary, badarg, ?LINE + 3).

macro_binary(X) ->
    ?STACK_BINARY(X).

check_nested_macro() ->
    caught(fun nested_macro/1, bad_operand, nested_macro, badarith, ?LINE + 3).

nested_macro(X) ->
    ?NESTED_ADD(X).

check_macro_match() ->
    caught(fun macro_match/1, bad_operand, macro_match, {badmatch, bad_operand}, ?LINE + 3).

macro_match(X) ->
    ?STACK_MATCH(X).

check_multiline_macro() ->
    caught(fun multiline_macro/1, bad_operand, multiline_macro, badarith, ?LINE + 4).

multiline_macro(X) ->
    ?STACK_ADD(
        X).

check_multiline_nested_macro() ->
    caught(fun multiline_nested_macro/1, ok, multiline_nested_macro, badarith, ?LINE + 4).

multiline_nested_macro(X) ->
    ?ADD_AFTER(
        X).

check_macro_pattern() ->
    caught(fun macro_pattern/1, bad_operand, macro_pattern, {badmatch, bad_operand}, ?LINE + 3).

macro_pattern(X) ->
    ?STACK_TAG
    = id(X).

check_macro_pattern_argument() ->
    caught(fun macro_pattern_argument/1, bad_operand, macro_pattern_argument, {badmatch, bad_operand}, ?LINE + 4).

macro_pattern_argument(X) ->
    ?STACK_CHECK(
        {ok, Result},
        id(X)),
    Result.

check_reordered_prefix() ->
    caught(fun reordered_prefix/1, bad_operand, reordered_prefix, {badmatch, bad_operand}, ?LINE + 4).

reordered_prefix(X) ->
    ?STACK_PREFIX(
        Rest,
        "a") = X,
    Rest.

check_reordered_alias() ->
    caught(fun reordered_alias/1, bad_operand, reordered_alias, {badmatch, bad_operand}, ?LINE + 4).

reordered_alias(X) ->
    ?STACK_ALIAS(
        {ok, Value},
        Alias) = X,
    {Alias, Value}.

check_reordered_nested_alias() ->
    caught(fun reordered_nested_alias/1, bad_operand, reordered_nested_alias, {badmatch, bad_operand}, ?LINE + 5).

reordered_nested_alias(X) ->
    ?STACK_ALIAS(
        Alias,
        {ok,
         Value}) = X,
    {Alias, Value}.

caught(F, Arg, Name, Reason, Line) ->
    try F(Arg) of
        Value -> error({expected_error, Name, Reason, Value})
    catch error:Reason:Stack ->
        %% BEAM can include an erlang operator frame before the function.
        {?MODULE, Name, 1, Info} = lists:keyfind(?MODULE, 1, Stack),
        case lists:keyfind(line, 1, Info) of
            {line, Line} -> ok;
            Actual -> error({wrong_operation_line, Name, Line, Actual})
        end
    end.

caught_value(F, Arg) ->
    try F(Arg)
    catch error:Reason -> error({unexpected_error, Reason})
    end.

warm_frame(X) ->
    id(X),
    X.

id(X) -> X.
