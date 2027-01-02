%% EXPECT: signed_number_patterns_ok
%% A pattern takes any run of signs before a number, and a sign before a
%% number in parentheses. Run the same fixture natively and on BEAM.
-module(signed_number_patterns).
-export([test/0]).
-define(MINUS_ONE, -1).

test() ->
    [minus_one, one, minus_two, two, minus_three, minus_four, arity, other] =
        [head(id(N)) || N <- [-1, 1, -2, 2, -3, -4, -5, 0]],
    [minus_one, minus_char, minus_sum, minus_shift, product] =
        [arithmetic(id(N)) || N <- [3, -$a, -7, -32, -40]],
    [min_small, big, minus_big, one_and_a_half, minus_two_and_a_half] =
        [wide(id(N)) || N <- [-9223372036854775808, 9223372036854775808,
                              -123456789012345678901234567890, 1.5, -2.5]],
    ok = match(),
    ok = clauses(),
    ok = binaries(),
    io:format("signed_number_patterns_ok~n"),
    ok.

head(+(-1)) -> minus_one;
head(- -1) -> one;
head(-(2)) -> minus_two;
head(-(-(2))) -> two;
head(- + -(-3)) -> minus_three;
head((-((4)))) -> minus_four;
head(N) -> arity(N, a, b, c, d).

arity(N, _, _, _, _) ->
    case N of -?FUNCTION_ARITY -> arity; _ -> other end.

arithmetic(2 - ?MINUS_ONE) -> minus_one;
arithmetic(-($a)) -> minus_char;
arithmetic(-(1 + 2 * 3)) -> minus_sum;
arithmetic(-(1) bsl 5) -> minus_shift;
arithmetic(- -10 * -(-(-4))) -> product.

wide(-(9223372036854775808)) -> min_small;
wide(- -9223372036854775808) -> big;
wide(-(123456789012345678901234567890)) -> minus_big;
wide(-(-1.5)) -> one_and_a_half;
wide(-(2.5)) -> minus_two_and_a_half.

match() ->
    - -1 = id(1),
    -(2) = id(-2),
    -(-(3)) = id(3),
    + - -4 = id(4),
    -?MINUS_ONE = id(1),
    - -$a = id($a),
    - -9223372036854775808 = id(9223372036854775808),
    {-(1.5), [- -2 | T], #{k := -(3)}} = id({-1.5, [2, 5], #{k => -3}}),
    [5] = T,
    {badmatch, 2} = try -(2) = id(2) catch error:Reason -> Reason end,
    ok.

clauses() ->
    yes = case id(-2) of - -2 -> no; -(2) -> yes end,
    yes = (fun(- -1) -> yes; (_) -> no end)(id(1)),
    self() ! {-7},
    yes = receive {-(7)} -> yes after 0 -> no end,
    yes = try throw(-1) catch throw:-(1) -> yes end,
    [a, b] = [V || {- -1, V} <- id([{1, a}, {-1, c}, {1, b}])],
    yes = maybe -(1) ?= id(-1), yes end,
    #{-(2) := found} = id(#{-2 => found}),
    ok.

%% A segment takes one sign; a second one needs parentheses.
binaries() ->
    yes = binary(id(<<-2:8>>)),
    sum = binary(id(<<-3:8>>)),
    no = binary(id(<<2:8>>)),
    <<-(2):8/signed, (- -3):8, -(1.5)/float>> = id(<<-2:8, 3:8, -1.5/float>>),
    N = id(5),
    <<251, 251>> = <<-N:8, -(5):8>>,
    [x] = [x || <<-(1):8/signed>> <= id(<<1, 255, 2>>)],
    ok.

binary(<<-(2):8/signed>>) -> yes;
binary(<<-(1 + 2):8/signed>>) -> sum;
binary(_) -> no.

id(X) -> X.
