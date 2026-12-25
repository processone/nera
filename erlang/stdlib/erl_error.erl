%% A short rendering of an exception and its stack trace. The wording of
%% OTP's own report is not reproduced.
-module(erl_error).
-export([format_exception/3, format_exception/6]).

format_exception(Class, Reason, Stacktrace) ->
    format_exception(1, Class, Reason, Stacktrace, none, utf8).

format_exception(_Indent, Class, Reason, Stacktrace, _StackFun, _Encoding) ->
    [io_lib:format("exception ~w: ~tp~n", [Class, Reason]),
     [frame(F) || F <- Stacktrace]].

frame({M, F, A, _Location}) when is_integer(A) -> io_lib:format("  in function  ~w:~w/~w~n", [M, F, A]);
frame({M, F, Args, _Location}) when is_list(Args) -> io_lib:format("  in function  ~w:~w/~w~n", [M, F, length(Args)]);
frame({Fun, Args, _Location}) when is_function(Fun) -> io_lib:format("  in call from ~w/~w~n", [Fun, length(Args)]);
frame(Other) -> io_lib:format("  in ~tp~n", [Other]).
