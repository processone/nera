%% Legacy error_logger events are delivered through logger and gen_event.
-module(error_logger).
-export([error_msg/1, error_msg/2, warning_msg/1, warning_msg/2,
         info_msg/1, info_msg/2, format/2,
         error_report/1, error_report/2,
         warning_report/1, warning_report/2,
         info_report/1, info_report/2,
         start/0, report_to_format/1,
         add_report_handler/1, delete_report_handler/1,
         adding_handler/1, removing_handler/1, log/2]).

start() ->
    case whereis(?MODULE) of
        undefined ->
            case gen_event:start({local, ?MODULE}) of
                {ok, _} -> ok;
                {error, {already_started, _}} -> ok;
                Error -> Error
            end;
        _ -> ok
    end.

add_report_handler(Module) when is_atom(Module) ->
    _ = logger:add_handler(?MODULE, ?MODULE, #{level => info, filter_default => log}),
    gen_event:add_handler(?MODULE, Module, []).

delete_report_handler(Module) when is_atom(Module) ->
    case whereis(?MODULE) of
        undefined -> ok;
        _ ->
            Result = gen_event:delete_handler(?MODULE, Module, []),
            case gen_event:which_handlers(?MODULE) of
                [] -> _ = logger:remove_handler(?MODULE), ok;
                _ -> ok
            end,
            Result
    end.

adding_handler(Config) ->
    case start() of
        ok -> {ok, Config};
        Error -> Error
    end.

removing_handler(_) ->
    case whereis(?MODULE) of
        undefined -> ok;
        _ -> gen_event:stop(?MODULE)
    end.

log(#{msg := {report, Report}, meta := #{pid := Pid, gl := GL,
      ?MODULE := #{tag := Tag, type := Type}}}, _) ->
    Payload = case Report of
        #{label := _, report := Value} -> Value;
        _ -> Report
    end,
    gen_event:notify(?MODULE, {Tag, GL, {Pid, Type, Payload}});
log(#{msg := {report, #{format := Format, args := Args}},
      meta := #{pid := Pid, gl := GL, ?MODULE := #{tag := Tag}}}, _) ->
    gen_event:notify(?MODULE, {event_tag(Tag), GL, {Pid, Format, Args}});
log(#{msg := {Format, Args},
      meta := #{pid := Pid, gl := GL, ?MODULE := #{tag := Tag}}}, _) ->
    gen_event:notify(?MODULE, {event_tag(Tag), GL, {Pid, Format, Args}});
log(_, _) -> ok.

event_tag(error_msg) -> error;
event_tag(Tag) -> Tag.

error_msg(Format) -> error_msg(Format, []).

error_msg(Format, Args) ->
    logger:log(error,
               #{label => {?MODULE, error_msg}, format => Format, args => Args},
               meta(error_msg)).

format(Format, Args) -> error_msg(Format, Args).

warning_msg(Format) -> warning_msg(Format, []).

warning_msg(Format, Args) ->
    logger:log(warning,
               #{label => {?MODULE, warning_msg}, format => Format, args => Args},
               meta(warning_msg)).

%% OTP logs info_msg at notice, which the default primary level lets through.
info_msg(Format) -> info_msg(Format, []).

info_msg(Format, Args) ->
    logger:log(notice,
               #{label => {?MODULE, info_msg}, format => Format, args => Args},
               meta(info_msg)).

error_report(Report) -> error_report(std_error, Report).

error_report(Type, Report) ->
    logger:log(error, #{label => {?MODULE, error_report}, report => Report},
               meta(error_report, Type)).

warning_report(Report) -> warning_report(std_warning, Report).

warning_report(Type, Report) ->
    logger:log(warning, #{label => {?MODULE, warning_report}, report => Report},
               meta(warning_report, Type)).

info_report(Report) -> info_report(std_info, Report).

info_report(Type, Report) ->
    logger:log(notice, #{label => {?MODULE, info_report}, report => Report},
               meta(info_report, Type)).

meta(Tag) ->
    #{report_cb => fun report_to_format/1, ?MODULE => #{tag => Tag}}.

meta(Tag, Type) ->
    Meta = #{report_cb => fun report_to_format/1, ?MODULE => #{tag => Tag, type => Type}},
    case lists:member(Type, [std_error, std_warning, std_info]) of
        true -> Meta;
        false -> Meta#{domain => [Type]}
    end.

%% A map report prints as one term, not as key: value pairs, for compatibility
%% with the old event handlers.
report_to_format(#{label := {?MODULE, _}, report := Report}) when is_map(Report) ->
    {"~tp\n", [Report]};
report_to_format(#{label := {?MODULE, _}, format := Format, args := Args}) ->
    try io_lib:format(Format, Args) of
        _ -> {Format, Args}
    catch
        _:_ -> {"ERROR: ~tp - ~tp", [Format, Args]}
    end;
report_to_format(Report) ->
    logger:format_otp_report(Report).
