%% EXPECT: record_quoted_name_ok
%% A record named by a quoted atom, such as 'Rec', reads a field with
%% Expr#'Rec'.field and updates one with Expr#'Rec'{...}: after a variable,
%% a parenthesized expression and another field access, in function bodies
%% and guards. Run this same fixture on native Nera and BEAM.
-module(record_quoted_name).
-export([test/0]).

-record('Rec', {fld = 1, other = two}).
-record('my rec', {a, b = 2}).
-record(plain, {x = 10, 'Y' = 20}).
-record('Outer', {inner}).

test() ->
    access(),
    update(),
    guards(),
    io:format("record_quoted_name_ok~n"),
    ok.

access() ->
    1 = fld(#'Rec'{}),
    R = #'Rec'{fld = 4},
    two = R#'Rec'.other,
    7 = (id({'Rec', 7, x}))#'Rec'.fld,
    2 = (#'my rec'{a = 1})#'my rec'.b,
    P = #plain{},
    10 = P#'plain'.x,
    20 = P#'plain'.'Y',
    O = #'Outer'{inner = R},
    4 = O#'Outer'.inner#'Rec'.fld,
    4 = R#'\x52ec'.fld,
    ok.

fld(R) -> R#'Rec'.fld.

update() ->
    R = #'Rec'{},
    {'Rec', 2, two} = R#'Rec'{fld = 2},
    {'Rec', 3, two} = (id(R))#'Rec'{fld = 3},
    M = #'my rec'{a = 1},
    {'my rec', 1, 3} = M#'my rec'{b = 3},
    P = #plain{},
    {plain, 10, 21} = P#'plain'{'Y' = 21},
    O = #'Outer'{inner = R},
    {'Outer', {'Rec', 1, three}} = O#'Outer'{inner = O#'Outer'.inner#'Rec'{other = three}},
    ok.

guards() ->
    one = classify(#'Rec'{}),
    other = classify(#'Rec'{fld = 9}),
    other = classify(not_a_record),
    ok.

classify(R) when R#'Rec'.fld =:= 1 -> one;
classify(_) -> other.

id(X) -> X.
