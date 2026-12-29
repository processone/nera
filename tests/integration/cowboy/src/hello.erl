-module(hello).
-export([start/0, init/2]).

start() ->
    {ok, _} = application:ensure_all_started(ssl),
    {ok, _} = application:ensure_all_started(cowboy),
    Dispatch = cowboy_router:compile([{'_', [{"/", ?MODULE, []}]}]),
    %% Cowboy closes an idle keep-alive connection after request_timeout (5 s by
    %% default). The longer value leaves the listener stop as the only thing that
    %% can close the connections compare.py checks after it.
    ProtoOpts = #{env => #{dispatch => Dispatch}, request_timeout => 60000},
    {ok, _} = cowboy:start_clear(hello_http, [{port, 0}], ProtoOpts),
    %% verify.sh copies the test certificates into the folder both engines run in.
    {ok, _} = cowboy:start_tls(hello_https,
        [{port, 0}, {certfile, "server.pem"}, {keyfile, "server_key.pem"}], ProtoOpts),
    Port = ranch:get_port(hello_http),
    TlsPort = ranch:get_port(hello_https),
    {ok, Control} =
        gen_tcp:listen(0, [binary, {active, false}, {reuseaddr, true}, {ip, {127, 0, 0, 1}}]),
    {ok, {_, ControlPort}} = inet:sockname(Control),
    io:format("ready ~p ~p ~p~n", [Port, TlsPort, ControlPort]),
    {ok, Client} = gen_tcp:accept(Control),
    {ok, <<"stop">>} = gen_tcp:recv(Client, 4),
    ok = cowboy:stop_listener(hello_http),
    ok = cowboy:stop_listener(hello_https),
    ok = gen_tcp:send(Client, <<"stopped">>),
    {ok, <<"exit">>} = gen_tcp:recv(Client, 4),
    ok = gen_tcp:close(Client),
    ok = gen_tcp:close(Control),
    erlang:halt(0).

init(Req0, State) ->
    Req =
        cowboy_req:reply(200, #{<<"content-type">> => <<"text/plain">>}, <<"Hello from Nera\n">>,
            Req0),
    {ok, Req, State}.
