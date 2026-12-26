%% One-shot compression over the streaming calls zlib already provides.
-module(zlib).
-export([compress/1, gzip/1]).

compress(Data) ->
    Z = zlib:open(),
    try
        ok = zlib:deflateInit(Z, default),
        Out = zlib:deflate(Z, Data, finish),
        ok = zlib:deflateEnd(Z),
        iolist_to_binary(Out)
    after
        zlib:close(Z)
    end.

%% A window of 16 + 15 bits selects the gzip wrapper.
gzip(Data) ->
    Z = zlib:open(),
    try
        ok = zlib:deflateInit(Z, default, deflated, 16 + 15, 8, default),
        Out = zlib:deflate(Z, Data, finish),
        ok = zlib:deflateEnd(Z),
        iolist_to_binary(Out)
    after
        zlib:close(Z)
    end.
