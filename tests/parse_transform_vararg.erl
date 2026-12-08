%% EXPECT: parse_transform_vararg_ok
%% PropEr's proper_gen builds generated functions with 'MAKE_FUN'/3, which
%% PropEr's vararg parse transform expands. Nera applies that transform
%% itself, so the module needs no transform module or BEAM at build time.
-module(parse_transform_vararg).
-compile({parse_transform, vararg}).
-export([test/0]).

test() ->
    Handler = fun(Args) -> {args, Args} end,
    Err = fun() -> arity_limit end,
    F0 = make(0, Handler, Err),
    true = is_function(F0, 0),
    {args, []} = F0(),
    F2 = make(2, Handler, Err),
    true = is_function(F2, 2),
    {args, [a, b]} = F2(a, b),
    Twenty = lists:seq(1, 20),
    F20 = make(20, Handler, Err),
    true = is_function(F20, 20),
    {args, Twenty} = apply(F20, Twenty),
    arity_limit = make(21, Handler, Err),
    Named = 'MAKE_FUN'(1, named_handler, Err),
    {named, [x]} = Named(x),
    io:format("parse_transform_vararg_ok~n").

make(Arity, Handler, Err) ->
    'MAKE_FUN'(Arity, Handler, Err).

named_handler(Args) -> {named, Args}.
