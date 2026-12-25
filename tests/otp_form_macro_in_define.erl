%% EXPECT: otp_form_macro_in_define_ok
%% Macro references inside -define bodies: an object macro used with and
%% without arguments (fast_xml include/fxml_gen.hrl) and as an operand
%% (OTP's array.erl `(1 bsl ?SHIFT)`).
-module(otp_form_macro_in_define).
-export([test/0]).

-define(SHIFT, 5).
-define(NODESIZE, (1 bsl ?SHIFT)).
-define(MASK, (?NODESIZE - 1)).

-define(AST_MARK, ast_mark_).
-define(AST(Code), ?AST_MARK(Code)).

ast_mark_(X) -> {marked, X}.

%% The expansion `(1 bsl 5)` is a constant expression in a pattern.
is_node(?NODESIZE) -> true;
is_node(?NODESIZE + 1) -> next;
is_node(_) -> false.

test() ->
    32 = ?NODESIZE,
    31 = ?MASK,
    {marked, 7} = ?AST(7),
    {marked, 39} = ?AST(?NODESIZE + 7),
    true = is_node(32),
    next = is_node(33),
    false = is_node(31),
    io:format("otp_form_macro_in_define_ok~n"),
    ok.
