%% EXPECT: inet_resolver_native_ok
%% Nera answers address lookups through the system resolver, which BEAM's
%% inet_res does not (it queries DNS only), so this test does not run on BEAM.
%% It pins the resolver calls the HTTP clients make and the two that Nera
%% reports as unsupported: a query to a chosen nameserver and a socket's fd.
-module(inet_resolver_native).
-export([test/0]).

test() ->
    {ok, Host} = inet_res:getbyname("localhost", a),
    hostent = element(1, Host),
    "localhost" = element(2, Host),
    inet = element(4, Host),
    true = lists:member({127, 0, 0, 1}, element(6, Host)),
    {ok, Same} = inet_res:getbyname("localhost", a, 1000),
    Host = Same,
    {error, nxdomain} = inet_res:getbyname("localhost", mx),
    {error, nxdomain} = inet_res:getbyname("no-such-host.invalid", a),
    ok = inet_db:add_ns({127, 0, 0, 1}),
    true = lists:member({{127, 0, 0, 1}, 53}, inet_db:res_option(nameservers)),
    {error, enotsup} = inet_res:nnslookup("localhost", in, a, [{{127, 0, 0, 1}, 53}], 100),
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}]),
    {error, enotsup} = inet:getfd(L),
    ok = gen_tcp:close(L),
    io:format("inet_resolver_native_ok~n"),
    halt(0).
