%% erlang:decode_packet/3 for the packet types that sockets and HTTP parsers
%% use: raw, 0, 1, 2, 4, tpkt, line, http, httph, http_bin and httph_bin.
%% asn1, cdr, sunrpc, fcgi and ssl_tls are not implemented and raise badarg.
-module(nera_packet).
-export([decode/3]).

-define(KNOWN_HEADERS, [
    "Cache-Control", "Connection", "Date", "Pragma", "Transfer-Encoding", "Upgrade", "Via",
    "Accept", "Accept-Charset", "Accept-Encoding", "Accept-Language", "Authorization", "From",
    "Host", "If-Modified-Since", "If-Match", "If-None-Match", "If-Range", "If-Unmodified-Since",
    "Max-Forwards", "Proxy-Authorization", "Range", "Referer", "User-Agent", "Age", "Location",
    "Proxy-Authenticate", "Public", "Retry-After", "Server", "Vary", "Warning", "Www-Authenticate",
    "Allow", "Content-Base", "Content-Encoding", "Content-Language", "Content-Length",
    "Content-Location", "Content-Md5", "Content-Range", "Content-Type", "Etag", "Expires",
    "Last-Modified", "Accept-Ranges", "Set-Cookie", "Set-Cookie2", "X-Forwarded-For", "Cookie",
    "Keep-Alive", "Proxy-Connection"]).

decode(Type, Bin, Opts) when is_binary(Bin), is_list(Opts) ->
    Max = opt(packet_size, Opts, 0),
    Line = opt(line_length, Opts, 0),
    decode(Type, Bin, Max, Line);
decode(_, _, _) ->
    erlang:error(badarg).

opt(Key, Opts, Default) ->
    case lists:keyfind(Key, 1, Opts) of
        {Key, N} when is_integer(N), N >= 0 -> N;
        false -> Default;
        _ -> erlang:error(badarg)
    end.

decode(raw, Bin, Max, _) -> decode(0, Bin, Max, 0);
decode(0, <<>>, _, _) -> {more, undefined};
decode(0, Bin, _, _) -> {ok, Bin, <<>>};
decode(N, Bin, Max, _) when N =:= 1; N =:= 2; N =:= 4 ->
    Bits = N * 8,
    case Bin of
        <<Len:Bits, Body/binary>> when Max =/= 0, Len > Max -> {error, invalid};
        <<Len:Bits, Body/binary>> when byte_size(Body) >= Len ->
            <<Packet:Len/binary, Rest/binary>> = Body,
            {ok, Packet, Rest};
        <<Len:Bits, _/binary>> -> {more, N + Len};
        _ -> {more, undefined}
    end;
decode(tpkt, Bin, Max, _) ->
    case Bin of
        <<3, _, Len:16, _/binary>> when Len < 4 -> {error, invalid};
        <<3, _, Len:16, _/binary>> when Max =/= 0, Len > Max -> {error, invalid};
        <<3, _, Len:16, _/binary>> when byte_size(Bin) >= Len ->
            <<Packet:Len/binary, Rest/binary>> = Bin,
            {ok, Packet, Rest};
        <<3, _, Len:16, _/binary>> -> {more, Len};
        <<3, _/binary>> -> {more, undefined};
        <<>> -> {more, undefined};
        _ -> {error, invalid}
    end;
decode(line, Bin, Max, LineLen) ->
    Limit = case {Max, LineLen} of {0, 0} -> 0; {0, L} -> L; {M, 0} -> M; {M, L} -> min(M, L) end,
    case binary:match(Bin, <<"\n">>) of
        {Pos, 1} when Limit =/= 0, Pos + 1 > Limit ->
            <<Line:Limit/binary, Rest/binary>> = Bin,
            {ok, Line, Rest};
        {Pos, 1} ->
            <<Line:(Pos + 1)/binary, Rest/binary>> = Bin,
            {ok, Line, Rest};
        nomatch when Limit =/= 0, byte_size(Bin) >= Limit ->
            <<Line:Limit/binary, Rest/binary>> = Bin,
            {ok, Line, Rest};
        nomatch -> {more, undefined}
    end;
decode(http, Bin, Max, _) -> http(request_line, Bin, Max, false);
decode(http_bin, Bin, Max, _) -> http(request_line, Bin, Max, true);
decode(httph, Bin, Max, _) -> http(header, Bin, Max, false);
decode(httph_bin, Bin, Max, _) -> http(header, Bin, Max, true);
decode(_, _, _, _) -> erlang:error(badarg).

%% A request or response line, or a header with its folded continuation lines.
http(Kind, Bin, Max, AsBin) ->
    case http_end(Kind, Bin, 0) of
        more when Max =/= 0, byte_size(Bin) > Max -> {error, invalid};
        more -> {more, undefined};
        End when Max =/= 0, End > Max -> {error, invalid};
        End ->
            <<Raw:End/binary, Rest/binary>> = Bin,
            Line = strip_cr(strip_lf(Raw)),
            case Kind of
                request_line -> {ok, http_first_line(Line, Raw, AsBin), Rest};
                header -> {ok, http_header(Line, Raw, AsBin), Rest}
            end
    end.

%% The byte count through the line's newline. A header line whose newline is
%% followed by a space or tab goes on, and the next byte must be present to tell.
http_end(Kind, Bin, From) ->
    case binary:match(Bin, <<"\n">>, [{scope, {From, byte_size(Bin) - From}}]) of
        nomatch -> more;
        {Pos, 1} ->
            End = Pos + 1,
            Empty = Pos =:= 0 orelse (Pos =:= 1 andalso binary:first(Bin) =:= $\r),
            case Kind of
                header when not Empty ->
                    case Bin of
                        <<_:End/binary, C, _/binary>> when C =:= $\s; C =:= $\t -> http_end(Kind, Bin, End);
                        <<_:End/binary, _, _/binary>> -> End;
                        _ -> more
                    end;
                _ -> End
            end
    end.

strip_lf(Bin) ->
    Size = byte_size(Bin) - 1,
    <<Head:Size/binary, $\n>> = Bin,
    Head.

strip_cr(Bin) ->
    Size = byte_size(Bin) - 1,
    case Bin of
        <<Head:Size/binary, $\r>> -> Head;
        _ -> Bin
    end.

trim(Bin) -> trim_tail(trim_head(Bin)).

trim_head(<<C, Rest/binary>>) when C =:= $\s; C =:= $\t -> trim_head(Rest);
trim_head(Bin) -> Bin.

trim_tail(Bin) ->
    Size = byte_size(Bin) - 1,
    case Bin of
        <<Head:Size/binary, C>> when C =:= $\s; C =:= $\t -> trim_tail(Head);
        _ -> Bin
    end.

%% Space separated tokens; a run of spaces counts once.
words(Bin) -> [W || W <- binary:split(Bin, <<" ">>, [global]), W =/= <<>>].

http_header(<<>>, _, _) -> http_eoh;
http_header(Line, Raw, AsBin) ->
    case binary:split(Line, <<":">>) of
        [Name, Value] ->
            {Bit, Field} = header_field(Name),
            {http_header, Bit, field(Field, AsBin), str(Name, AsBin), str(trim_head(Value), AsBin)};
        _ -> {http_error, str(Raw, AsBin)}
    end.

field(Atom, _) when is_atom(Atom) -> Atom;
field(Bin, AsBin) -> str(Bin, AsBin).

header_field(Name) ->
    Normal = normalize(Name),
    case index(binary_to_list(Normal), ?KNOWN_HEADERS, 1) of
        0 -> {0, Normal};
        Bit -> {Bit, binary_to_atom(Normal, latin1)}
    end.

index(_, [], _) -> 0;
index(Name, [Name | _], N) -> N;
index(Name, [_ | T], N) -> index(Name, T, N + 1).

%% First letter and each letter after a hyphen upper case, the rest lower case.
normalize(Name) -> normalize(Name, true, <<>>).
normalize(<<>>, _, Acc) -> Acc;
normalize(<<C, Rest/binary>>, Upper, Acc) ->
    Out = if Upper, C >= $a, C =< $z -> C - 32;
             not Upper, C >= $A, C =< $Z -> C + 32;
             true -> C end,
    normalize(Rest, C =:= $-, <<Acc/binary, Out>>).

str(Bin, true) -> Bin;
str(Bin, false) -> binary_to_list(Bin).

http_first_line(<<"HTTP/", _/binary>> = Line, Raw, AsBin) ->
    case words(Line) of
        [Vsn, Status | Reason] ->
            case {version(Vsn), string_to_int(Status)} of
                {{ok, V}, {ok, Code}} ->
                    {http_response, V, Code, str(join(Reason), AsBin)};
                _ -> {http_error, str(Raw, AsBin)}
            end;
        _ -> {http_error, str(Raw, AsBin)}
    end;
http_first_line(Line, Raw, AsBin) ->
    case binary:split(Line, <<" ">>, [global]) of
        [Method, Uri] -> request(Method, Uri, {0, 9}, Raw, AsBin);
        [Method, Uri, Vsn] ->
            case version(Vsn) of
                {ok, V} -> request(Method, Uri, V, Raw, AsBin);
                error -> {http_error, str(Raw, AsBin)}
            end;
        _ -> {http_error, str(Raw, AsBin)}
    end.

join([]) -> <<>>;
join([H]) -> H;
join([H | T]) -> <<H/binary, $\s, (join(T))/binary>>.

request(Method, Uri, Vsn, Raw, AsBin) ->
    case Method =/= <<>> andalso Uri =/= <<>> of
        true -> {http_request, method(Method, AsBin), uri(Uri, AsBin), Vsn};
        false -> {http_error, str(Raw, AsBin)}
    end.

method(M, AsBin) ->
    case lists:member(M, [<<"OPTIONS">>, <<"GET">>, <<"HEAD">>, <<"POST">>, <<"PUT">>,
                          <<"DELETE">>, <<"TRACE">>]) of
        true -> binary_to_atom(M, latin1);
        false -> str(M, AsBin)
    end.

version(<<"HTTP/", Rest/binary>>) ->
    case binary:split(Rest, <<".">>) of
        [Maj, Min] ->
            case {string_to_int(Maj), string_to_int(Min)} of
                {{ok, A}, {ok, B}} -> {ok, {A, B}};
                _ -> error
            end;
        _ -> error
    end;
version(_) -> error.

string_to_int(Bin) when byte_size(Bin) > 0, byte_size(Bin) < 10 ->
    try {ok, binary_to_integer(Bin)} catch error:badarg -> error end;
string_to_int(_) -> error.

uri(<<"*">>, _) -> '*';
uri(<<"/", _/binary>> = Path, AsBin) -> {abs_path, str(Path, AsBin)};
uri(<<"http://", Rest/binary>>, AsBin) -> absolute(http, Rest, AsBin);
uri(<<"https://", Rest/binary>>, AsBin) -> absolute(https, Rest, AsBin);
uri(Uri, AsBin) ->
    case binary:split(Uri, <<":">>) of
        [Scheme, Rest] when Scheme =/= <<>> -> {scheme, str(Scheme, AsBin), str(Rest, AsBin)};
        _ -> str(Uri, AsBin)
    end.

absolute(Scheme, Rest, AsBin) ->
    {Authority, Path} = case binary:match(Rest, <<"/">>) of
        {Pos, 1} -> {binary:part(Rest, 0, Pos), binary:part(Rest, Pos, byte_size(Rest) - Pos)};
        nomatch -> {Rest, <<"/">>}
    end,
    {Host, Port} = case binary:split(Authority, <<":">>) of
        [H, P] -> case string_to_int(P) of {ok, N} -> {H, N}; error -> {Authority, undefined} end;
        _ -> {Authority, undefined}
    end,
    {absoluteURI, Scheme, str(Host, AsBin), Port, str(Path, AsBin)}.
