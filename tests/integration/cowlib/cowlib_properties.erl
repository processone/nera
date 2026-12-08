-module(cowlib_properties).
-export([start/0]).

%% Cowlib 2.22.0's modules; native_properties.py checks this list against
%% the checkout before building.
-define(MODULES,
        [cow_base64url, cow_capsule, cow_cookie, cow_date, cow_deflate,
         cow_hpack, cow_http, cow_http1, cow_http2, cow_http2_machine,
         cow_http3, cow_http3_machine, cow_http_hd, cow_http_struct_hd,
         cow_http_te, cow_iolists, cow_link, cow_mimetypes, cow_multipart,
         cow_qpack, cow_qs, cow_sse, cow_uri, cow_uri_template, cow_ws]).

%% Finds and checks properties as erlang.mk's proper target does: every
%% exported zero-arity prop_ function, checked with proper:quickcheck/2.
start() ->
    [check(M, F) || M <- ?MODULES, {F, 0} <- M:module_info(exports),
                    is_prop(atom_to_list(F))],
    io:format("COWLIB_PROPERTIES_DONE~n").

check(M, F) ->
    io:format("Testing ~p:~p/0~n", [M, F]),
    io:format("RESULT:~p:~p:~p~n", [M, F, proper:quickcheck(M:F(), nocolors)]).

is_prop("prop_" ++ _) -> true;
is_prop(_) -> false.
