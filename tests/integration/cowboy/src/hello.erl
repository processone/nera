-module(hello).
-export([start/0, init/2]).

start() ->
    {ok, _} = application:ensure_all_started(cowboy),
    Dispatch = cowboy_router:compile([{'_', [{"/", ?MODULE, []}]}]),
    {ok, _} = cowboy:start_clear(hello_http, [{port, 0}], #{env => #{dispatch => Dispatch}}),
    Port = ranch:get_port(hello_http),
    {ok, Control} =
        gen_tcp:listen(0, [binary, {active, false}, {reuseaddr, true}, {ip, {127, 0, 0, 1}}]),
    {ok, {_, ControlPort}} = inet:sockname(Control),
    io:format("ready ~p ~p~n", [Port, ControlPort]),
    {ok, Client} = gen_tcp:accept(Control),
    {ok, <<"stop">>} = gen_tcp:recv(Client, 4),
    ok = cowboy:stop_listener(hello_http),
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
