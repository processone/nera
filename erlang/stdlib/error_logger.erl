%% error_logger as a thin layer over logger: each call becomes a logger event
%% carrying the error_logger metadata OTP's legacy handlers read. Not
%% supported: report handlers (add_report_handler/1,2), which need gen_event.
-module(error_logger).
-export([error_msg/1, error_msg/2, warning_msg/1, warning_msg/2,
         info_msg/1, info_msg/2, format/2,
         error_report/1, error_report/2,
         warning_report/1, warning_report/2,
         info_report/1, info_report/2,
         start/0, report_to_format/1]).

%% OTP starts the error_logger event manager here; Nera has no such process.
start() -> ok.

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
