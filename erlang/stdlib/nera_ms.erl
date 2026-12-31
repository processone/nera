%% Match specifications and match patterns evaluated in Erlang, for the ets
%% calls the table implementation does not run natively (heads with nested
%% patterns, guards and constructed results).
-module(nera_ms).
-export([run/2, run_one/2, pattern/2, matches/2, is_bound/1, validate/1]).

%% Results of the specification for each term that one of its clauses matches.
run(Spec, Terms) when is_list(Spec) ->
    Clauses = clauses(Spec),
    lists:foldr(fun(Term, Acc) ->
                    case run_clauses(Clauses, Term) of
                        {ok, Result} -> [Result | Acc];
                        nomatch -> Acc
                    end
                end, [], Terms);
run(_, _) -> erlang:error(badarg).

%% Raises badarg for what OTP rejects when it compiles a specification: a
%% malformed clause, an operator outside operators/0 or a variable the head
%% does not bind. Evaluation alone would treat these as a guard that fails.
validate([]) -> ok;
validate([{Head, Guards, Body} | Rest]) when is_list(Guards), is_list(Body), Body =/= [] ->
    Vars = head_vars(Head, #{}),
    lists:foreach(fun(E) -> check_expr(E, Vars) end, Guards ++ Body),
    validate(Rest);
validate(_) -> erlang:error(badarg).

head_vars(Var, Vars) when is_atom(Var) ->
    case variable(Var) of
        true -> Vars#{Var => true};
        false -> Vars
    end;
head_vars(T, Vars) when is_tuple(T) -> head_vars(tuple_to_list(T), Vars);
head_vars([H | T], Vars) -> head_vars(T, head_vars(H, Vars));
head_vars(M, Vars) when is_map(M) -> head_vars(maps:values(M), Vars);
head_vars(_, Vars) -> Vars.

check_expr('$_', _) -> ok;
check_expr('$$', _) -> ok;
check_expr(Atom, Vars) when is_atom(Atom) ->
    case variable(Atom) andalso not maps:is_key(Atom, Vars) of
        true -> erlang:error(badarg);
        false -> ok
    end;
check_expr({const, _}, _) -> ok;
check_expr({{}}, _) -> ok;
check_expr({Tuple}, Vars) when is_tuple(Tuple) -> check_list(tuple_to_list(Tuple), Vars);
check_expr({'andalso', A, B}, Vars) -> check_list([A, B], Vars);
check_expr({'orelse', A, B}, Vars) -> check_list([A, B], Vars);
check_expr({self}, _) -> ok;
check_expr({node}, _) -> ok;
check_expr(Call, Vars) when is_tuple(Call), tuple_size(Call) >= 2 ->
    [Op | Args] = tuple_to_list(Call),
    case lists:member({Op, length(Args)}, operators()) of
        true -> check_list(Args, Vars);
        false -> erlang:error(badarg)
    end;
check_expr([H | T], Vars) -> check_expr(H, Vars), check_expr(T, Vars);
check_expr(Map, Vars) when is_map(Map) ->
    lists:foreach(fun({K, V}) -> check_expr(K, Vars), check_expr(V, Vars) end, maps:to_list(Map));
check_expr(_, _) -> ok.

check_list(Exprs, Vars) -> lists:foreach(fun(E) -> check_expr(E, Vars) end, Exprs).

run_one(Spec, Term) -> run_clauses(clauses(Spec), Term).

clauses(Spec) ->
    lists:map(fun({Head, Guards, Body}) when is_list(Guards), is_list(Body), Body =/= [] -> {Head, Guards, Body};
                 (_) -> erlang:error(badarg)
              end, Spec).

run_clauses([], _) -> nomatch;
run_clauses([{Head, Guards, Body} | Rest], Term) ->
    case pattern(Head, Term) of
        {true, Binds} ->
            case guards(Guards, Binds, Term) of
                true -> {ok, body(Body, Binds, Term)};
                false -> run_clauses(Rest, Term)
            end;
        false -> run_clauses(Rest, Term)
    end.

%% Matches Term against a pattern whose variables are '$N' and '_'.
pattern(Pattern, Term) ->
    try match(Pattern, Term, #{}) of
        Binds -> {true, Binds}
    catch throw:nomatch -> false
    end.

match('_', _, Binds) -> Binds;
match(Var, Term, Binds) when is_atom(Var) ->
    case variable(Var) of
        true ->
            case Binds of
                #{Var := Bound} when Bound =:= Term -> Binds;
                #{Var := _} -> throw(nomatch);
                _ -> Binds#{Var => Term}
            end;
        false when Var =:= Term -> Binds;
        false -> throw(nomatch)
    end;
match(Pattern, Term, Binds) when is_tuple(Pattern) ->
    case is_tuple(Term) andalso tuple_size(Term) =:= tuple_size(Pattern) of
        true -> match_list(tuple_to_list(Pattern), tuple_to_list(Term), Binds);
        false -> throw(nomatch)
    end;
match([PH | PT], [TH | TT], Binds) -> match(PT, TT, match(PH, TH, Binds));
match(Pattern, Term, Binds) when is_map(Pattern) ->
    case is_map(Term) of
        true ->
            maps:fold(fun(K, PV, B) ->
                          case Term of
                              #{K := TV} -> match(PV, TV, B);
                              _ -> throw(nomatch)
                          end
                      end, Binds, Pattern);
        false -> throw(nomatch)
    end;
match(Pattern, Term, Binds) when Pattern =:= Term -> Binds;
match(_, _, _) -> throw(nomatch).

match_list([], [], Binds) -> Binds;
match_list([P | Ps], [T | Ts], Binds) -> match_list(Ps, Ts, match(P, T, Binds)).

%% True when a key pattern holds no variable, so it names one key.
is_bound('_') -> false;
is_bound(T) when is_tuple(T) -> is_bound(tuple_to_list(T));
is_bound([H | T]) -> is_bound(H) andalso is_bound(T);
is_bound(A) when is_atom(A) -> not variable(A);
is_bound(_) -> true.

variable(Atom) ->
    case atom_to_list(Atom) of
        [$$ | Digits = [_ | _]] -> lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Digits);
        _ -> false
    end.

guards(Guards, Binds, Term) ->
    lists:all(fun(G) ->
                  try expr(G, Binds, Term) of
                      true -> true;
                      _ -> false
                  catch error:_ -> false
                  end
              end, Guards).

body(Body, Binds, Term) ->
    lists:last([body_expr(E, Binds, Term) || E <- Body]).

%% OTP keeps a failed body operation as 'EXIT' at that expression's position;
%% guards still treat an error as a failed match.
body_expr({const, _} = Const, Binds, Term) -> expr(Const, Binds, Term);
body_expr({Tuple}, Binds, Term) when is_tuple(Tuple) ->
    list_to_tuple([body_expr(E, Binds, Term) || E <- tuple_to_list(Tuple)]);
body_expr([H | T], Binds, Term) -> [body_expr(H, Binds, Term) | body_expr(T, Binds, Term)];
body_expr(Map, Binds, Term) when is_map(Map) ->
    maps:from_list([{body_expr(K, Binds, Term), body_expr(V, Binds, Term)} || {K, V} <- maps:to_list(Map)]);
body_expr({'andalso', A, B}, Binds, Term) ->
    try body_expr(A, Binds, Term) andalso body_expr(B, Binds, Term) catch error:_ -> 'EXIT' end;
body_expr({'orelse', A, B}, Binds, Term) ->
    try body_expr(A, Binds, Term) orelse body_expr(B, Binds, Term) catch error:_ -> 'EXIT' end;
body_expr(Call, Binds, Term) when is_tuple(Call), tuple_size(Call) >= 2 ->
    [Op | Args] = tuple_to_list(Call),
    try apply_operator(Op, [body_expr(A, Binds, Term) || A <- Args]) catch error:_ -> 'EXIT' end;
body_expr(Value, Binds, Term) ->
    try expr(Value, Binds, Term) catch error:_ -> 'EXIT' end.

expr('$_', _, Term) -> Term;
expr('$$', Binds, _) -> [V || {_, V} <- lists:sort(fun({A, _}, {B, _}) -> var_index(A) =< var_index(B) end,
                                                   maps:to_list(Binds))];
expr(Atom, Binds, _) when is_atom(Atom) ->
    case variable(Atom) of
        true -> maps:get(Atom, Binds);
        false -> Atom
    end;
expr({const, Value}, _, _) -> Value;
expr({{}}, _, _) -> {};
expr({Tuple}, Binds, Term) when is_tuple(Tuple) ->
    list_to_tuple([expr(E, Binds, Term) || E <- tuple_to_list(Tuple)]);
expr([H | T], Binds, Term) -> [expr(H, Binds, Term) | expr(T, Binds, Term)];
expr(Map, Binds, Term) when is_map(Map) ->
    maps:from_list([{expr(K, Binds, Term), expr(V, Binds, Term)} || {K, V} <- maps:to_list(Map)]);
expr({'andalso', A, B}, Binds, Term) -> expr(A, Binds, Term) andalso expr(B, Binds, Term);
expr({'orelse', A, B}, Binds, Term) -> expr(A, Binds, Term) orelse expr(B, Binds, Term);
expr({self}, _, _) -> self();
expr({node}, _, _) -> node();
expr(Call, Binds, Term) when is_tuple(Call), tuple_size(Call) >= 2 ->
    [Op | Args] = tuple_to_list(Call),
    apply_operator(Op, [expr(A, Binds, Term) || A <- Args]);
expr(Other, _, _) -> Other.

var_index(Var) -> list_to_integer(tl(atom_to_list(Var))).

%% The operators OTP allows in guards and bodies of a match specification.
apply_operator(Op, Args) ->
    case lists:member({Op, length(Args)}, operators()) of
        true -> erlang:apply(erlang, Op, Args);
        false -> erlang:error(badarg)
    end.

operators() ->
    [{is_atom, 1}, {is_float, 1}, {is_integer, 1}, {is_list, 1}, {is_number, 1}, {is_pid, 1},
     {is_reference, 1}, {is_tuple, 1}, {is_map, 1}, {is_binary, 1}, {is_function, 1},
     {is_boolean, 1}, {is_map_key, 2},
     {'>', 2}, {'>=', 2}, {'<', 2}, {'=<', 2}, {'=:=', 2}, {'==', 2}, {'=/=', 2}, {'/=', 2},
     {'+', 2}, {'-', 2}, {'*', 2}, {'/', 2}, {'div', 2}, {'rem', 2},
     {'band', 2}, {'bor', 2}, {'bxor', 2}, {'bsl', 2}, {'bsr', 2}, {'bnot', 1},
     {'not', 1}, {'and', 2}, {'or', 2}, {'xor', 2},
     {abs, 1}, {element, 2}, {hd, 1}, {tl, 1}, {length, 1}, {size, 1}, {tuple_size, 1},
     {byte_size, 1}, {map_size, 1}, {map_get, 2}, {float, 1}, {trunc, 1}, {round, 1},
     {ceil, 1}, {floor, 1}, {max, 2}, {min, 2}].

matches(Pattern, Term) ->
    case pattern(Pattern, Term) of
        {true, _} -> true;
        false -> false
    end.
