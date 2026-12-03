%% EXPECT: catch_argument_element_ok
%% A bare `catch Expr` is an expression, so it may be a call argument or a
%% list or tuple element without extra parentheses, as erlc accepts. The catch
%% takes everything up to the next comma, `|`, `||` or closing bracket. An
%% argument evaluated before the caught exception keeps its value, and the
%% call still runs with the caught result. Run this same fixture on native
%% Nera and BEAM.
-module(catch_argument_element).
-export([test/0, id/1, pair/2]).
-compile(nowarn_deprecated_catch).

test() ->
    %% Local call arguments.
    {'EXIT', {badarg, Stack}} = id(catch error(badarg)),
    true = is_list(Stack),
    {a, {'EXIT', b}} = pair(catch throw(a), catch exit(b)),
    {{'EXIT', {badarith, _}}, 4} = pair(catch 1 + id(x), 4),
    {first, {'EXIT', {{badmatch, 2}, _}}} = pair(id(first), catch 1 = id(2)),
    {{1, d}, n} = pair(pair(1, catch throw(d)), catch throw(n)),
    {'EXIT', last} = last_call(last),

    %% Remote and built-in calls.
    r = ?MODULE:id(catch throw(r)),
    e = erlang:element(catch throw(1), {e}),
    3 = abs(catch throw(-3)),

    %% Fun calls.
    F = fun(X) -> {fun_called, X} end,
    {fun_called, f} = F(catch throw(f)),
    {p, q} = (fun pair/2)(catch throw(p), catch throw(q)),

    %% List elements.
    [{'EXIT', {x, ListStack}}] = [catch error(x)],
    true = is_list(ListStack),
    [1, t, 3] = [1, catch throw(t), 3],
    [h | t] = [catch throw(h) | catch throw(t)],
    [1, 2] = [catch throw(X) || X <- [1, 2]],

    %% Tuple elements.
    {a, 2, {'EXIT', c}} = {catch throw(a), catch 2, catch exit(c)},

    io:format("catch_argument_element_ok~n"),
    ok.

last_call(Reason) -> id(catch exit(Reason)).

pair(A, B) -> {A, B}.

id(X) -> X.
