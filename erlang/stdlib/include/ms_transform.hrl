%% Nera's stdlib/include/ms_transform.hrl, so that
%% -include_lib("stdlib/include/ms_transform.hrl") resolves without an OTP
%% install. Like OTP's header it only declares the transform: Nera never runs
%% the ms_transform module and rewrites ets:fun2ms/1 calls itself.
-compile({parse_transform,ms_transform}).
