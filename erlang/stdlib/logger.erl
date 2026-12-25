%% Nera's logger: the API behind the ?LOG_* macros, with the same event shape,
%% metadata priorities, filters and handler callbacks as OTP's logger.
%%
%% The configuration lives in one persistent term, read on every log call and
%% rewritten by the configuration functions. Handlers run in the logging
%% process, as in OTP. Not covered: handlers on other nodes, the kernel
%% application's logger environment, application levels and handler overload
%% control.
-module(logger).
-export([emergency/1, emergency/2, emergency/3,
         alert/1, alert/2, alert/3,
         critical/1, critical/2, critical/3,
         error/1, error/2, error/3,
         warning/1, warning/2, warning/3,
         notice/1, notice/2, notice/3,
         info/1, info/2, info/3,
         debug/1, debug/2, debug/3,
         log/2, log/3, log/4,
         allow/2, macro_log/3, macro_log/4, macro_log/5,
         set_process_metadata/1, update_process_metadata/1,
         get_process_metadata/0, unset_process_metadata/0,
         add_handler/3, remove_handler/1,
         add_primary_filter/2, remove_primary_filter/1,
         add_handler_filter/3, remove_handler_filter/2,
         set_module_level/2, unset_module_level/0, unset_module_level/1,
         get_module_level/0, get_module_level/1,
         set_primary_config/1, set_primary_config/2,
         update_primary_config/1,
         set_handler_config/2, set_handler_config/3,
         update_handler_config/2, update_handler_config/3,
         update_formatter_config/2, update_formatter_config/3,
         get_primary_config/0, get_handler_config/0, get_handler_config/1,
         get_handler_ids/0, get_config/0,
         compare_levels/2, timestamp/0,
         format_report/1, format_otp_report/1,
         filter_stacktrace/2, internal_log/2]).

-define(STATE_KEY, '$nera_logger_state').
-define(META_KEY, '$logger_metadata$').

%% ---------------------------------------------------------------------
%% Levels

level_int(emergency) -> 0;
level_int(alert) -> 1;
level_int(critical) -> 2;
level_int(error) -> 3;
level_int(warning) -> 4;
level_int(notice) -> 5;
level_int(info) -> 6;
level_int(debug) -> 7;
level_int(all) -> 8;
level_int(none) -> -1.

is_level(L) ->
    lists:member(L, [emergency, alert, critical, error, warning, notice,
                     info, debug]).

is_config_level(L) -> is_level(L) orelse L =:= all orelse L =:= none.

compare_levels(L1, L2) ->
    I1 = level_int(L1),
    I2 = level_int(L2),
    if
        I1 =:= I2 -> eq;
        I1 < I2 -> gt;
        true -> lt
    end.

%% ---------------------------------------------------------------------
%% Log API

emergency(A) -> log(emergency, A).
emergency(A, B) -> log(emergency, A, B).
emergency(A, B, C) -> log(emergency, A, B, C).
alert(A) -> log(alert, A).
alert(A, B) -> log(alert, A, B).
alert(A, B, C) -> log(alert, A, B, C).
critical(A) -> log(critical, A).
critical(A, B) -> log(critical, A, B).
critical(A, B, C) -> log(critical, A, B, C).
error(A) -> log(error, A).
error(A, B) -> log(error, A, B).
error(A, B, C) -> log(error, A, B, C).
warning(A) -> log(warning, A).
warning(A, B) -> log(warning, A, B).
warning(A, B, C) -> log(warning, A, B, C).
notice(A) -> log(notice, A).
notice(A, B) -> log(notice, A, B).
notice(A, B, C) -> log(notice, A, B, C).
info(A) -> log(info, A).
info(A, B) -> log(info, A, B).
info(A, B, C) -> log(info, A, B, C).
debug(A) -> log(debug, A).
debug(A, B) -> log(debug, A, B).
debug(A, B, C) -> log(debug, A, B, C).

log(Level, StringOrReport) ->
    do_log(Level, StringOrReport, #{}).

log(Level, StringOrReport, Meta) when is_map(Meta), not is_function(StringOrReport) ->
    do_log(Level, StringOrReport, Meta);
log(Level, FunOrFormat, Args) ->
    do_log(Level, {FunOrFormat, Args}, #{}).

log(Level, FunOrFormat, Args, Meta) ->
    do_log(Level, {FunOrFormat, Args}, Meta).

%% Called by the macros before they build their arguments.
allow(Level, Module) when is_atom(Module) ->
    #{primary := #{level := Primary}, module_levels := ModuleLevels} = state(),
    ConfigLevel = case ModuleLevels of
                      #{Module := ModuleLevel} -> ModuleLevel;
                      _ -> Primary
                  end,
    level_int(Level) =< level_int(ConfigLevel).

macro_log(Location, Level, StringOrReport) ->
    log_allowed(Location, Level, StringOrReport, #{}).

macro_log(Location, Level, StringOrReport, Meta)
  when is_map(Meta), not is_function(StringOrReport) ->
    log_allowed(Location, Level, StringOrReport, Meta);
macro_log(Location, Level, FunOrFormat, Args) ->
    log_allowed(Location, Level, {FunOrFormat, Args}, #{}).

macro_log(Location, Level, FunOrFormat, Args, Meta) ->
    log_allowed(Location, Level, {FunOrFormat, Args}, Meta).

do_log(Level, Msg, #{mfa := {Module, _, _}} = Meta) ->
    case allow(Level, Module) of
        true -> log_allowed(#{}, Level, Msg, Meta);
        false -> ok
    end;
do_log(Level, Msg, Meta) ->
    #{primary := #{level := Primary}} = state(),
    case level_int(Level) =< level_int(Primary) of
        true -> log_allowed(#{}, Level, Msg, Meta);
        false -> ok
    end.

log_allowed(Location, Level, {Fun, FunArgs} = FunCall, Meta) when is_function(Fun, 1) ->
    try Fun(FunArgs) of
        {FunRes, #{} = FunMeta} ->
            log_fun_result(Location, Level, FunRes, maps:merge(Meta, FunMeta), FunCall);
        FunRes ->
            log_fun_result(Location, Level, FunRes, Meta, FunCall)
    catch
        C:R ->
            log_allowed(Location, Level,
                        {"LAZY_FUN CRASH: ~tp; Reason: ~tp",
                         [{Fun, FunArgs}, {C, R}]},
                        Meta)
    end;
log_allowed(Location, Level, Msg, CallMeta) when is_map(CallMeta) ->
    #{primary := Primary} = state(),
    %% Later wins: location, primary metadata, process metadata, the call.
    Meta = add_default_metadata(
             maps:merge(Location,
                        maps:merge(maps:get(metadata, Primary),
                                   maps:merge(proc_meta(), CallMeta)))),
    deliver(Level, normalize_msg(Msg), Meta).

log_fun_result(Location, Level, FunRes, Meta, FunCall) ->
    case FunRes of
        ignore ->
            ok;
        {Format, Args} when (is_list(Format) orelse is_atom(Format) orelse is_binary(Format)),
                            is_list(Args) ->
            log_allowed(Location, Level, FunRes, Meta);
        Report when is_map(Report); (is_list(Report) andalso Report =/= [] andalso is_tuple(hd(Report))) ->
            log_allowed(Location, Level, Report, Meta);
        String when is_list(String); is_binary(String) ->
            log_allowed(Location, Level, String, Meta);
        Other ->
            log_allowed(Location, Level,
                        {"LAZY_FUN ERROR: ~tp; Returned: ~tp", [FunCall, Other]},
                        Meta)
    end.

normalize_msg({Format, Args}) when is_list(Args) ->
    {deatomize(Format), Args};
normalize_msg(Report) when is_map(Report) ->
    {report, Report};
normalize_msg([{_, _} | _] = Report) ->
    {report, Report};
normalize_msg(String) when is_list(String); is_binary(String) ->
    {string, String};
normalize_msg(Other) ->
    erlang:error(function_clause, [Other]).

deatomize(Atom) when is_atom(Atom) -> atom_to_list(Atom);
deatomize(Other) -> Other.

add_default_metadata(Meta) ->
    maps:merge(#{pid => self(), gl => erlang:group_leader(), time => timestamp()},
               Meta).

timestamp() ->
    erlang:system_time(microsecond).

%% ---------------------------------------------------------------------
%% Delivery: primary filters, then each handler's level, filters and callback

deliver(Level, Msg, Meta) ->
    Event = #{level => Level, msg => Msg, meta => Meta},
    #{primary := Primary, handlers := Handlers} = state(),
    case apply_filters(primary, Event, maps:get(filters, Primary),
                       maps:get(filter_default, Primary)) of
        stop -> ok;
        Event1 -> call_handlers(Event1, Handlers)
    end.

call_handlers(Event, [#{id := Id, module := Module} = Config | Rest]) ->
    #{level := Level} = Event,
    case level_int(Level) =< level_int(maps:get(level, Config)) of
        true ->
            case apply_filters(Id, Event, maps:get(filters, Config),
                               maps:get(filter_default, Config)) of
                stop ->
                    ok;
                Event1 ->
                    HandlerConfig = maps:without([level, filters, filter_default], Config),
                    try Module:log(Event1, HandlerConfig)
                    catch
                        _:_ ->
                            _ = remove_handler(Id),
                            internal_log(error, {removed_failing_handler, Id})
                    end
            end;
        false ->
            ok
    end,
    call_handlers(Event, Rest);
call_handlers(_Event, []) ->
    ok.

apply_filters(Owner, Event, Filters, Default) ->
    case run_filters(Owner, Event, Filters, ignore) of
        stop -> stop;
        ignore ->
            case Default of
                log -> Event;
                stop -> stop
            end;
        Event1 -> Event1
    end.

run_filters(Owner, Event, [{FilterId, {Fun, Args}} | Filters], State) ->
    try Fun(Event, Args) of
        stop -> stop;
        ignore -> run_filters(Owner, Event, Filters, State);
        #{level := _, msg := _, meta := _} = Event1 ->
            run_filters(Owner, Event1, Filters, log);
        _Bad ->
            filter_failed(Owner, FilterId),
            run_filters(Owner, Event, Filters, State)
    catch
        _:_ ->
            filter_failed(Owner, FilterId),
            run_filters(Owner, Event, Filters, State)
    end;
run_filters(_Owner, _Event, [], ignore) ->
    ignore;
run_filters(_Owner, Event, [], log) ->
    Event.

filter_failed(Owner, FilterId) ->
    Removed = case Owner of
                  primary -> remove_primary_filter(FilterId);
                  HandlerId -> remove_handler_filter(HandlerId, FilterId)
              end,
    case Removed of
        ok -> internal_log(error, {removed_failing_filter, FilterId});
        _ -> ok
    end.

%% ---------------------------------------------------------------------
%% Process metadata

set_process_metadata(Meta) when is_map(Meta) ->
    _ = erlang:put(?META_KEY, Meta),
    ok;
set_process_metadata(Meta) ->
    erlang:error(badarg, [Meta]).

update_process_metadata(Meta) when is_map(Meta) ->
    case get_process_metadata() of
        Old when is_map(Old) -> set_process_metadata(maps:merge(Old, Meta));
        undefined -> set_process_metadata(Meta)
    end;
update_process_metadata(Meta) ->
    erlang:error(badarg, [Meta]).

get_process_metadata() ->
    erlang:get(?META_KEY).

unset_process_metadata() ->
    _ = erlang:erase(?META_KEY),
    ok.

proc_meta() ->
    case get_process_metadata() of
        Meta when is_map(Meta) -> Meta;
        _ -> #{}
    end.

%% ---------------------------------------------------------------------
%% Configuration state

state() ->
    case persistent_term:get(?STATE_KEY, undefined) of
        undefined ->
            Initial = initial_state(),
            persistent_term:put(?STATE_KEY, Initial),
            Initial;
        State ->
            State
    end.

initial_state() ->
    #{primary => #{level => notice, filters => [], filter_default => log,
                   metadata => #{}},
      handlers => [default_handler()],
      module_levels => #{}}.

default_handler() ->
    #{id => default,
      module => logger_std_h,
      level => all,
      filters => [{remote_gl, {fun logger_filters:remote_gl/2, stop}},
                  {domain, {fun logger_filters:domain/2, {log, super, [otp, sasl]}}},
                  {no_domain, {fun logger_filters:domain/2, {log, undefined, []}}}],
      filter_default => stop,
      formatter => {logger_formatter, #{}},
      config => #{type => standard_io}}.

store(State) ->
    persistent_term:put(?STATE_KEY, State),
    ok.

%% ---------------------------------------------------------------------
%% Primary configuration

get_primary_config() ->
    #{primary := Primary} = state(),
    Primary.

set_primary_config(Config) when is_map(Config) ->
    case check_primary(Config) of
        ok ->
            State = state(),
            Default = #{level => notice, filters => [], filter_default => log,
                        metadata => #{}},
            store(State#{primary => maps:merge(Default, Config)});
        {error, _} = Error ->
            Error
    end;
set_primary_config(Config) ->
    erlang:error(badarg, [Config]).

set_primary_config(Key, Value) when is_atom(Key) ->
    case check_primary(#{Key => Value}) of
        ok ->
            #{primary := Primary} = State = state(),
            store(State#{primary => Primary#{Key => Value}});
        {error, _} = Error ->
            Error
    end;
set_primary_config(Key, Value) ->
    erlang:error(badarg, [Key, Value]).

update_primary_config(Config) when is_map(Config) ->
    case check_primary(Config) of
        ok ->
            #{primary := Primary} = State = state(),
            store(State#{primary => maps:merge(Primary, Config)});
        {error, _} = Error ->
            Error
    end;
update_primary_config(Config) ->
    erlang:error(badarg, [Config]).

check_primary(Config) ->
    check_keys(maps:to_list(Config), primary).

check_keys([], _Owner) ->
    ok;
check_keys([{level, L} | Rest], Owner) ->
    case is_config_level(L) of
        true -> check_keys(Rest, Owner);
        false -> {error, {invalid_level, L}}
    end;
check_keys([{filter_default, D} | Rest], Owner) when D =:= log; D =:= stop ->
    check_keys(Rest, Owner);
check_keys([{filter_default, D} | _], _) ->
    {error, {invalid_filter_default, D}};
check_keys([{filters, Filters} | Rest], Owner) ->
    case check_filters(Filters) of
        ok -> check_keys(Rest, Owner);
        Error -> Error
    end;
check_keys([{metadata, M} | Rest], primary) when is_map(M) ->
    check_keys(Rest, primary);
check_keys([{metadata, M} | _], primary) ->
    {error, {invalid_metadata, M}};
check_keys([{Key, _} | _], primary) when Key =:= handlers ->
    {error, {invalid_primary_config, Key}};
check_keys([{formatter, {Mod, Cfg}} | Rest], Owner) when is_atom(Mod), is_map(Cfg) ->
    check_keys(Rest, Owner);
check_keys([{formatter, F} | _], _) ->
    {error, {invalid_formatter, F}};
check_keys([{config, C} | Rest], Owner) when is_map(C) ->
    check_keys(Rest, Owner);
check_keys([{config, C} | _], _) ->
    {error, {invalid_config, C}};
check_keys([{_Other, _} | Rest], handler) ->
    check_keys(Rest, handler);
check_keys([{Key, _} | _], primary) ->
    {error, {invalid_primary_config, Key}}.

check_filters(Filters) when is_list(Filters) ->
    case lists:all(fun({Id, {F, _}}) when is_atom(Id) -> is_function(F, 2);
                      (_) -> false
                   end, Filters) of
        true -> ok;
        false -> {error, {invalid_filters, Filters}}
    end;
check_filters(Filters) ->
    {error, {invalid_filters, Filters}}.

add_primary_filter(Id, Filter) ->
    #{primary := Primary} = State = state(),
    case check_filters([{Id, Filter}]) of
        ok ->
            Filters = maps:get(filters, Primary),
            case lists:keymember(Id, 1, Filters) of
                true -> {error, {already_exist, Id}};
                false -> store(State#{primary => Primary#{filters => Filters ++ [{Id, Filter}]}})
            end;
        Error ->
            Error
    end.

remove_primary_filter(Id) ->
    #{primary := Primary} = State = state(),
    Filters = maps:get(filters, Primary),
    case lists:keymember(Id, 1, Filters) of
        true -> store(State#{primary => Primary#{filters => lists:keydelete(Id, 1, Filters)}});
        false -> {error, {not_found, Id}}
    end.

%% ---------------------------------------------------------------------
%% Module levels

set_module_level(Module, Level) when is_atom(Module) ->
    set_module_level([Module], Level);
set_module_level(Modules, Level) when is_list(Modules) ->
    case is_config_level(Level) andalso lists:all(fun erlang:is_atom/1, Modules) of
        true ->
            #{module_levels := Levels} = State = state(),
            New = lists:foldl(fun(M, Acc) -> Acc#{M => Level} end, Levels, Modules),
            store(State#{module_levels => New});
        false ->
            {error, {invalid_level, Level}}
    end.

unset_module_level() ->
    State = state(),
    store(State#{module_levels => #{}}).

unset_module_level(Module) when is_atom(Module) ->
    unset_module_level([Module]);
unset_module_level(Modules) when is_list(Modules) ->
    #{module_levels := Levels} = State = state(),
    store(State#{module_levels => maps:without(Modules, Levels)}).

get_module_level() ->
    #{module_levels := Levels} = state(),
    lists:sort(maps:to_list(Levels)).

get_module_level(Modules) when is_list(Modules) ->
    [{M, L} || {M, L} <- get_module_level(), lists:member(M, Modules)];
get_module_level(Module) when is_atom(Module) ->
    get_module_level([Module]).

%% ---------------------------------------------------------------------
%% Handlers

get_handler_ids() ->
    #{handlers := Handlers} = state(),
    [Id || #{id := Id} <- Handlers].

get_handler_config() ->
    #{handlers := Handlers} = state(),
    Handlers.

get_handler_config(Id) ->
    #{handlers := Handlers} = state(),
    case find_handler(Id, Handlers) of
        {ok, Config} -> {ok, Config};
        error -> {error, {not_found, Id}}
    end.

get_config() ->
    #{primary := Primary, handlers := Handlers, module_levels := Levels} = state(),
    #{primary => Primary, handlers => Handlers,
      module_levels => lists:sort(maps:to_list(Levels))}.

%% Handlers are kept in order of id, which is the order OTP lists them in.
sort_handlers(Handlers) ->
    [C || {_, C} <- lists:keysort(1, [{Id, C} || #{id := Id} = C <- Handlers])].

find_handler(Id, Handlers) ->
    case [C || #{id := I} = C <- Handlers, I =:= Id] of
        [Config] -> {ok, Config};
        [] -> error
    end.

add_handler(Id, Module, Config) when is_atom(Id), is_atom(Module), is_map(Config) ->
    Full = maps:merge(#{level => all, filters => [], filter_default => log,
                        formatter => {logger_formatter, #{}}},
                      Config#{id => Id, module => Module}),
    #{handlers := Handlers} = state(),
    case {find_handler(Id, Handlers), check_handler(Full)} of
        {{ok, _}, _} ->
            {error, {already_exist, Id}};
        {error, {error, Reason}} ->
            {error, Reason};
        {error, ok} ->
            case callback(Module, adding_handler, [Full], {ok, Full}) of
                {ok, Full1} ->
                    #{handlers := Current} = State = state(),
                    case find_handler(Id, Current) of
                        {ok, _} -> {error, {already_exist, Id}};
                        error -> store(State#{handlers => sort_handlers([Full1 | Current])})
                    end;
                {error, Reason} ->
                    {error, {handler_not_added, Reason}}
            end
    end;
add_handler(Id, Module, Config) ->
    erlang:error(badarg, [Id, Module, Config]).

remove_handler(Id) ->
    #{handlers := Handlers} = State = state(),
    case find_handler(Id, Handlers) of
        {ok, #{module := Module} = Config} ->
            ok = store(State#{handlers => [C || #{id := I} = C <- Handlers, I =/= Id]}),
            _ = callback(Module, removing_handler, [Config], ok),
            ok;
        error ->
            {error, {not_found, Id}}
    end.

set_handler_config(Id, Key, Value) when is_atom(Key) ->
    change_handler(set, Id, fun(Old) -> set_key(Key, Value, Old) end);
set_handler_config(Id, Key, Value) ->
    erlang:error(badarg, [Id, Key, Value]).

set_handler_config(Id, Config) when is_map(Config) ->
    change_handler(set, Id,
                   fun(#{id := I, module := M}) ->
                           maps:merge(#{level => all, filters => [], filter_default => log,
                                        formatter => {logger_formatter, #{}}},
                                      Config#{id => I, module => M})
                   end);
set_handler_config(Id, Config) ->
    erlang:error(badarg, [Id, Config]).

update_handler_config(Id, Key, Value) when is_atom(Key) ->
    update_handler_config(Id, #{Key => Value});
update_handler_config(Id, Key, Value) ->
    erlang:error(badarg, [Id, Key, Value]).

update_handler_config(Id, Config) when is_map(Config) ->
    change_handler(update, Id, fun(Old) -> maps:merge(Old, Config) end);
update_handler_config(Id, Config) ->
    erlang:error(badarg, [Id, Config]).

set_key(Key, Value, Old) when Key =:= id; Key =:= module ->
    case maps:get(Key, Old) of
        Value -> Old;
        _ -> erlang:error(badarg, [Key, Value])
    end;
set_key(Key, Value, Old) ->
    Old#{Key => Value}.

change_handler(SetOrUpdate, Id, Fun) ->
    #{handlers := Handlers} = State = state(),
    case find_handler(Id, Handlers) of
        error ->
            {error, {not_found, Id}};
        {ok, #{module := Module} = Old} ->
            New = Fun(Old),
            case check_handler(New) of
                {error, _} = Error ->
                    Error;
                ok ->
                    case callback(Module, changing_config, [SetOrUpdate, Old, New],
                                  {ok, New}) of
                        {ok, New1} ->
                            Replaced = [case I of Id -> New1; _ -> C end
                                        || #{id := I} = C <- Handlers],
                            store(State#{handlers => Replaced});
                        {error, Reason} ->
                            {error, Reason}
                    end
            end
    end.

check_handler(Config) ->
    check_keys(maps:to_list(maps:without([id, module], Config)), handler).

add_handler_filter(HandlerId, FilterId, Filter) ->
    change_filters(HandlerId, fun(Filters) ->
        case lists:keymember(FilterId, 1, Filters) of
            true -> {error, {already_exist, FilterId}};
            false ->
                case check_filters([{FilterId, Filter}]) of
                    ok -> {ok, Filters ++ [{FilterId, Filter}]};
                    Error -> Error
                end
        end
    end).

remove_handler_filter(HandlerId, FilterId) ->
    change_filters(HandlerId, fun(Filters) ->
        case lists:keymember(FilterId, 1, Filters) of
            true -> {ok, lists:keydelete(FilterId, 1, Filters)};
            false -> {error, {not_found, FilterId}}
        end
    end).

change_filters(HandlerId, Fun) ->
    #{handlers := Handlers} = State = state(),
    case find_handler(HandlerId, Handlers) of
        error ->
            {error, {not_found, HandlerId}};
        {ok, Config} ->
            case Fun(maps:get(filters, Config)) of
                {ok, Filters} ->
                    New = [case I of HandlerId -> C#{filters => Filters}; _ -> C end
                           || #{id := I} = C <- Handlers],
                    store(State#{handlers => New});
                {error, _} = Error ->
                    Error
            end
    end.

update_formatter_config(HandlerId, NewConfig) when is_map(NewConfig) ->
    case get_handler_config(HandlerId) of
        {ok, #{formatter := {Mod, Old}}} ->
            set_handler_config(HandlerId, formatter, {Mod, maps:merge(Old, NewConfig)});
        {ok, _} ->
            {error, {invalid_formatter, none}};
        Error ->
            Error
    end;
update_formatter_config(HandlerId, NewConfig) ->
    erlang:error(badarg, [HandlerId, NewConfig]).

update_formatter_config(HandlerId, Key, Value) ->
    update_formatter_config(HandlerId, #{Key => Value}).

%% A handler callback is optional: a handler module without it gets Default.
%% A crashing callback turns into an error, as in OTP.
callback(Module, Function, Args, Default) ->
    case lists:member({Function, length(Args)}, Module:module_info(exports)) of
        true ->
            try apply(Module, Function, Args)
            catch
                C:R:S -> {error, {callback_crashed, {C, R, S}}}
            end;
        false ->
            Default
    end.

%% ---------------------------------------------------------------------
%% Reports and helpers

format_otp_report(#{label := _, report := Report}) ->
    format_report(Report);
format_otp_report(Report) ->
    format_report(Report).

format_report(Report) when is_map(Report) ->
    format_report(maps:to_list(Report));
format_report(Report) ->
    try lists:flatten(Report) of
        [] ->
            {"~tp", [[]]};
        Flat ->
            case string_p(Flat) of
                true -> {"~ts", [Flat]};
                false -> format_term_list(Report, [], [])
            end
    catch
        _:_ -> {"~tp", [Report]}
    end.

format_term_list([{Tag, Data} | T], Format, Args) ->
    PorS = case string_p_deep(Data) of
               true -> "s";
               false -> "p"
           end,
    format_term_list(T, ["    ~tp: ~t" ++ PorS | Format], [Data, Tag | Args]);
format_term_list([Data | T], Format, Args) ->
    format_term_list(T, ["    ~tp" | Format], [Data | Args]);
format_term_list([], Format, Args) ->
    {lists:flatten(lists:join($\n, lists:reverse(Format))), lists:reverse(Args)}.

string_p_deep(List) ->
    try lists:flatten(List) of
        Flat -> string_p(Flat)
    catch
        _:_ -> false
    end.

string_p([]) -> false;
string_p(List) -> printable_unicode(List).

printable_unicode([C | T]) when is_integer(C), C >= 32, C =< 126 -> printable_unicode(T);
printable_unicode([C | T]) when is_integer(C), C >= 160, C =< 16#10FFFF,
                                not (C >= 16#D800 andalso C =< 16#DFFF) ->
    printable_unicode(T);
printable_unicode([C | T]) when C =:= $\n; C =:= $\r; C =:= $\t; C =:= $\v;
                                C =:= $\b; C =:= $\f; C =:= $\e ->
    printable_unicode(T);
printable_unicode([]) -> true;
printable_unicode(_) -> false.

%% Drops the frames from the first call into Module on, as OTP does for the
%% stacktraces of handler and filter failures.
filter_stacktrace(Module, [{Module, _, _, _} | _]) -> [];
filter_stacktrace(Module, [H | T]) -> [H | filter_stacktrace(Module, T)];
filter_stacktrace(_, []) -> [].

%% Logger's own failures cannot go through logger. As in OTP, the prefix goes
%% to standard error and the term to standard output.
internal_log(Level, Term) when is_atom(Level) ->
    nera_internal:write_stderr("Logger - " ++ atom_to_list(Level) ++ ": "),
    io:format("~w~n", [Term]).
