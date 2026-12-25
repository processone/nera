%% Nera has no disk_log, so no disk log handler can exist; this module only
%% answers what a program that manages such a handler asks.
-module(logger_disk_log_h).
-export([adding_handler/1, filesync/1]).

adding_handler(_Config) ->
    {error, {unsupported, disk_log}}.

filesync(HandlerId) ->
    {error, {not_found, HandlerId}}.
