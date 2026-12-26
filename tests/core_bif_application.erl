%% EXPECT: core_bif_application_ok
%% Regression for the application env and start calls added in NERA-719
%% (get_env/1, get_all_env/0,1, set_env/3,4, get_key/2, ensure_started/1,
%% ensure_all_started/1,2); expected values were checked against BEAM.
-module(core_bif_application).
-export([test/0]).

test() ->
    ok = application:load({application, demo, [{description, "d"}, {vsn, "1.0"},
                                               {modules, []}, {registered, []},
                                               {applications, [kernel, stdlib]},
                                               {env, [{a, 1}, {b, 2}]}]}),
    {ok, 1} = application:get_env(demo, a),
    undefined = application:get_env(demo, zz),
    dflt = application:get_env(demo, zz, dflt),
    {ok, "1.0"} = application:get_key(demo, vsn),
    undefined = application:get_key(demo, nokey),
    [{a, 1}, {b, 2}] = lists:sort(application:get_all_env(demo)),
    ok = application:set_env(demo, c, 3),
    {ok, 3} = application:get_env(demo, c),
    ok = application:set_env(demo, d, 4, [{persistent, true}]),
    {ok, 4} = application:get_env(demo, d),
    ok = application:set_env(demo, e, 5),
    ok = application:unset_env(demo, e),
    undefined = application:get_env(demo, e),
    true = is_list(application:get_all_env(demo)),
    ok = application:ensure_started(kernel),
    {ok, []} = application:ensure_all_started(stdlib),
    {ok, []} = application:ensure_all_started(stdlib, temporary),
    io:format("core_bif_application_ok~n").
