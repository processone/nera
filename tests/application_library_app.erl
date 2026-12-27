%% EXPECT: application_library_app ok
%% A loaded specification without a mod key is a library application: OTP
%% starts it with no process, and ssl, public_key and asn1 are present.
-module(application_library_app).
-export([test/0]).

test() ->
    ok = application:load({application, libapp, [{description, "lib"}, {vsn, "1.2.3"},
                                                 {applications, [kernel, stdlib, ssl, public_key, asn1]}]}),
    {ok, Started} = application:ensure_all_started(libapp),
    true = lists:member(libapp, Started),
    true = lists:keymember(libapp, 1, application:which_applications()),
    {error, {already_started, libapp}} = application:start(libapp),
    ok = application:stop(libapp),
    false = lists:keymember(libapp, 1, application:which_applications()),
    ok = application:start(libapp),
    ok = application:stop(libapp),
    ok = application:unload(libapp),
    {ok, _} = application:ensure_all_started(ssl),
    io:format("application_library_app ok~n"),
    ok.
