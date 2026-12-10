%% Regression: error_logger must consume the same directives and arguments as io:format/2.
%% EXPECT: error_logger_format_ok
%% EXPECT_STDERR: logger warning: 'λ endpoint' café λ done
%% EXPECT_STDERR: logger info: 00FF 1.25 ~ connected
%% EXPECT_STDERR: logger error: [1,2|...] [65,80,73] resumed
%% EXPECT_STDERR: FORMAT ERROR: "logger invalid count ~b" - [unknown]
-module(error_logger_format).
-export([test/0]).

test() ->
    ok = error_logger:warning_msg("logger warning: ~tp ~ts ~p~n",
                                  ['λ endpoint', ["café ", <<"λ"/utf8>>], done]),
    ok = error_logger:info_msg("logger info: ~*.*.*B ~.2f ~~ ~p~n",
                               [4, 16, $0, 255, 1.25, connected]),
    ok = error_logger:error_msg("logger error: ~P ~tw ~i~p~n",
                                [[1, 2, 3, 4], 3, "API", ignored, resumed]),
    ok = error_logger:error_msg("logger invalid count ~b", [unknown]),
    io:format("error_logger_format_ok~n").
