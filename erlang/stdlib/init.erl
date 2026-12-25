%% Command-line access for a native program, which has no emulator flags.
-module(init).
-export([get_plain_arguments/0, get_argument/1, get_arguments/0, get_status/0, stop/0, stop/1]).

get_plain_arguments() -> [binary_to_list(A) || A <- nera_internal:program_args()].

get_argument(_Flag) -> error.

get_arguments() -> [].

get_status() -> {started, started}.

stop() -> erlang:halt(0).

stop(Status) -> erlang:halt(Status).
