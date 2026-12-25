%% The default logger handler: formats each event with the configured
%% formatter and writes it to standard output or standard error. Nera
%% supports no file output and no overload control.
-module(logger_std_h).
-export([adding_handler/1, changing_config/3, log/2, filesync/1]).

adding_handler(#{config := #{type := Type}} = Config)
  when Type =:= standard_io; Type =:= standard_error ->
    {ok, Config};
adding_handler(#{config := #{type := Type}}) ->
    {error, {unsupported_type, Type}};
adding_handler(Config) ->
    {ok, Config#{config => #{type => standard_io}}}.

changing_config(_SetOrUpdate, _Old, #{config := #{type := Type}} = New)
  when Type =:= standard_io; Type =:= standard_error ->
    {ok, New};
changing_config(_SetOrUpdate, _Old, #{config := #{type := Type}}) ->
    {error, {unsupported_type, Type}};
changing_config(_SetOrUpdate, _Old, New) ->
    {ok, New}.

log(Event, #{formatter := {FormatterModule, FormatterConfig}, config := #{type := Type}}) ->
    Chars = FormatterModule:format(Event, FormatterConfig),
    case Type of
        standard_io -> io:put_chars(Chars);
        standard_error -> nera_internal:write_stderr(Chars)
    end.

%% Standard output is written as the events arrive, so there is nothing to sync.
filesync(_HandlerId) ->
    ok.
