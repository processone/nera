-module(os).
-export([timestamp/0, type/0, version/0, getpid/0,
         getenv/0, getenv/2, putenv/2, unsetenv/1,
         find_executable/1, cmd/1,
         system_time/0, system_time/1]).

%% Wall-clock microseconds split into the traditional timestamp representation.
timestamp() ->
    Microseconds = erlang:system_time(microsecond),
    {Microseconds div 1000000000000,
     (Microseconds div 1000000) rem 1000000,
     Microseconds rem 1000000}.

type() -> nera_internal:os_type().
version() -> nera_internal:os_version().
getpid() -> nera_internal:os_getpid().

getenv() -> nera_internal:os_getenv_all().

getenv(Name, Default) ->
    case os:getenv(Name) of
        false -> Default;
        Value -> Value
    end.

putenv(Name, Value) -> nera_internal:os_putenv(Name, Value).
unsetenv(Name) -> nera_internal:os_unsetenv(Name).

find_executable(Name) ->
    case nera_internal:os_find_executable(Name) of
        false -> false;
        Path -> chars(Path)
    end.

%% The command runs through the shell with standard error merged into the
%% output and standard input closed; the reply is the output as a string.
cmd(Command) ->
    case nera_internal:os_cmd(Command) of
        {ok, Output} -> chars(Output);
        {error, Reason} -> erlang:error(Reason, [Command])
    end.

system_time() -> erlang:system_time().
system_time(Unit) -> erlang:system_time(Unit).

chars(Binary) ->
    case unicode:characters_to_list(Binary, utf8) of
        List when is_list(List) -> List;
        _ -> binary_to_list(Binary)
    end.
