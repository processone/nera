%% EXPECT: inet_resolver_native_ok
%% Nera answers address lookups through the system resolver, which BEAM's
%% inet_res does not (it queries DNS only), so this test does not run on BEAM.
%% It pins the resolver calls the HTTP clients make and the two that Nera
%% reports as unsupported: a query to a chosen nameserver and a socket's fd.
-module(inet_resolver_native).
-export([test/0]).

test() ->
    ok = unrecv_counts(),
    {ok, Host} = inet_res:getbyname("localhost", a),
    hostent = element(1, Host),
    "localhost" = element(2, Host),
    inet = element(4, Host),
    true = lists:member({127, 0, 0, 1}, element(6, Host)),
    %% The second argument is an absolute deadline: one already passed
    %% answers timeout without starting the lookup, one ahead resolves. A
    %% deadline that passes while a request is queued is a Rust unit test.
    Now = erlang:monotonic_time(millisecond),
    {error, timeout} = nera_inet:resolve("localhost", Now),
    {ok, [_ | _]} = nera_inet:resolve("localhost", Now + 5000),
    {ok, Host} = inet_res:getbyname("localhost", a, infinity),
    {error, nxdomain} = inet_res:getbyname("localhost", mx, 100),
    ok = try inet_res:getbyname("localhost", mx, -1) catch error:badarg -> ok end,
    ok = try inet_res:getbyname("localhost", a, forever) catch error:badarg -> ok end,
    ok = try inet_res:getbyname("localhost", mx, forever) catch error:badarg -> ok end,
    {error, timeout} = inet:gethostbyname("localhost", inet, 0),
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

%% Data pushed back with unrecv came from the system once; BEAM counts it a
%% second time, Nera does not, so this expectation is native only.
unrecv_counts() ->
    {ok, L} = gen_tcp:listen(0, [{ip, {127, 0, 0, 1}}, {active, false}, binary]),
    {ok, Port} = inet:port(L),
    {ok, C} = gen_tcp:connect({127, 0, 0, 1}, Port, [{active, false}, binary]),
    {ok, S} = gen_tcp:accept(L, 2000),
    ok = gen_tcp:send(C, <<"abcdef">>),
    {ok, <<"abc">>} = gen_tcp:recv(S, 3, 2000),
    ok = gen_tcp:unrecv(S, <<"abc">>),
    {ok, <<"abcdef">>} = gen_tcp:recv(S, 6, 2000),
    {ok, [{recv_oct, 6}]} = inet:getstat(S, [recv_oct]),
    ok = gen_tcp:close(C),
    ok = gen_tcp:close(S),
    ok = gen_tcp:close(L),
    ok.
