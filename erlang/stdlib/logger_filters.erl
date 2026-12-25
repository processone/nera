%% The filters OTP ships with logger: they match events on domain, level,
%% progress reports and remote group leaders, and answer log, stop or ignore.
-module(logger_filters).
-export([domain/2, level/2, progress/2, remote_gl/2]).

domain(#{meta := Meta} = Event, {Action, Compare, MatchDomain})
  when (Action =:= log orelse Action =:= stop),
       (Compare =:= super orelse Compare =:= sub orelse Compare =:= equal orelse
        Compare =:= not_equal orelse Compare =:= undefined),
       is_list(MatchDomain) ->
    filter_domain(Compare, Meta, MatchDomain, on_match(Action, Event));
domain(Event, Extra) ->
    erlang:error(badarg, [Event, Extra]).

filter_domain(super, #{domain := Domain}, Match, OnMatch) ->
    is_prefix(Domain, Match, OnMatch);
filter_domain(sub, #{domain := Domain}, Match, OnMatch) ->
    is_prefix(Match, Domain, OnMatch);
filter_domain(equal, #{domain := Domain}, Domain, OnMatch) ->
    OnMatch;
filter_domain(not_equal, #{domain := Domain}, Match, OnMatch)
  when Domain =/= Match ->
    OnMatch;
filter_domain(Compare, Meta, _, OnMatch) ->
    case maps:is_key(domain, Meta) of
        false when Compare =:= undefined; Compare =:= not_equal -> OnMatch;
        _ -> ignore
    end.

is_prefix(D1, D2, OnMatch) when is_list(D1), is_list(D2) ->
    case lists:prefix(D1, D2) of
        true -> OnMatch;
        false -> ignore
    end;
is_prefix(_, _, _) ->
    ignore.

level(#{level := L1} = Event, {Action, Op, L2})
  when (Action =:= log orelse Action =:= stop) ->
    OnMatch = on_match(Action, Event),
    case {logger:compare_levels(L1, L2), Op} of
        {eq, _} when Op =:= eq; Op =:= lteq; Op =:= gteq -> OnMatch;
        {lt, _} when Op =:= lt; Op =:= lteq; Op =:= neq -> OnMatch;
        {gt, _} when Op =:= gt; Op =:= gteq; Op =:= neq -> OnMatch;
        _ -> ignore
    end;
level(Event, Extra) ->
    erlang:error(badarg, [Event, Extra]).

progress(Event, Action) when Action =:= log; Action =:= stop ->
    case Event of
        #{msg := {report, #{label := {_, progress}}}} -> on_match(Action, Event);
        _ -> ignore
    end;
progress(Event, Action) ->
    erlang:error(badarg, [Event, Action]).

%% Nera has no distribution, so no group leader is ever remote.
remote_gl(_Event, Action) when Action =:= log; Action =:= stop ->
    ignore;
remote_gl(Event, Action) ->
    erlang:error(badarg, [Event, Action]).

on_match(log, Event) -> Event;
on_match(stop, _Event) -> stop.
