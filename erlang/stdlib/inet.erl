%% Project-owned subset of inet. setopts/2 and port/1 are native; the rest is
%% shared Erlang over a few native primitives, the same on every backend.
-module(inet).
-export([parse_address/1, parse_ipv4_address/1, parse_ipv4strict_address/1,
         parse_ipv6_address/1, parse_ipv6strict_address/1, parse_strict_address/1,
         ntoa/1, is_ipv4_address/1, is_ipv6_address/1]).

parse_address(Address) -> inet_parse:address(Address).
parse_ipv4_address(Address) -> inet_parse:ipv4_address(Address).
parse_ipv4strict_address(Address) -> inet_parse:ipv4strict_address(Address).
parse_ipv6_address(Address) -> inet_parse:ipv6_address(Address).
parse_ipv6strict_address(Address) -> inet_parse:ipv6strict_address(Address).

parse_strict_address(Address) ->
    case inet_parse:ipv4strict_address(Address) of
        {ok, _} = Ok -> Ok;
        _ -> inet_parse:ipv6strict_address(Address)
    end.

ntoa(Address) ->
    case inet_parse:ntoa(Address) of
        {error, _} = Error -> Error;
        Text -> Text
    end.

is_ipv4_address({A, B, C, D}) ->
    is_octet(A) andalso is_octet(B) andalso is_octet(C) andalso is_octet(D);
is_ipv4_address(_) -> false.

is_ipv6_address({A, B, C, D, E, F, G, H}) ->
    lists:all(fun is_word/1, [A, B, C, D, E, F, G, H]);
is_ipv6_address(_) -> false.

is_octet(N) -> is_integer(N) andalso N >= 0 andalso N =< 255.
is_word(N) -> is_integer(N) andalso N >= 0 andalso N =< 65535.
