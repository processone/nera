%% Regression: error_logger's old formatter printed maps in insertion order
%% and added a space after commas, unlike io:format and BEAM OTP 29.
%% EXPECT: map io: #{false => 2,true => 1} #{1 => a,2 => b,3 => c} {a,<<1,2>>}|
%% EXPECT_STDERR: map info: #{false => 2,true => 1} #{1 => a,2 => b,3 => c} {a,<<1,2>>}|
%% EXPECT_STDERR: map warning: #{false => 2,true => 1} #{1 => a,2 => b,3 => c} {a,<<1,2>>}|
%% EXPECT_STDERR: map error: #{false => 2,true => 1} #{1 => a,2 => b,3 => c} {a,<<1,2>>}|
-module(error_logger_map_format).
-export([test/0]).

test() ->
    Format = "map ~s: ~p ~w ~p|~n",
    Terms = [id(#{true => 1, false => 2}), id(#{3 => c, 1 => a, 2 => b}), {a, <<1, 2>>}],
    ok = error_logger:info_msg(Format, ["info" | Terms]),
    ok = error_logger:warning_msg(Format, ["warning" | Terms]),
    ok = error_logger:error_msg(Format, ["error" | Terms]),
    io:format(Format, ["io" | Terms]).

id(X) -> X.
