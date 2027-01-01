%% EXPECT: ok
%% filename split, join, dirname, basename, rootname, pathtype and absname match OTP 29.
%% Windows distinguishes volume-relative paths from absolute paths and resolves
%% a leading slash against the current volume.
-module(stdlib_filename_more).
-export([test/0]).

test() ->
    {PathType, Volume, Extra} = case os:type() of
        {win32, _} ->
            {ok, [Drive, $: | _] = Cwd} = file:get_cwd(),
            {volumerelative, [Drive, $:], windows_cases(Drive, Cwd)};
        {unix, _} -> {absolute, "", []}
    end,
    Bad = [{N, Actual, Expected} || {N, F, Expected} <- cases(PathType, Volume) ++ Extra,
                                    Actual <- [run(F)], Actual =/= Expected],
    case Bad of
        [] -> io:format("ok~n");
        _ -> io:format("mismatches: ~p~n", [Bad]), erlang:error(mismatch)
    end.

windows_cases(Drive, Cwd) ->
    Upper = Drive - $a + $A,
    [{58, fun() -> filename:pathtype("\\root") end, {ok,volumerelative}},
     {59, fun() -> filename:pathtype([Upper, $: | "relative"]) end, {ok,volumerelative}},
     {60, fun() -> filename:pathtype(<<"D:\\dir">>) end, {ok,absolute}},
     {61, fun() -> filename:pathtype("\\\\host\\share") end, {ok,absolute}},
     {62, fun() -> filename:absname([Upper, $: | "dir\\file"]) end,
          {ok,filename:join(Cwd, "dir/file")}},
     {63, fun() -> filename:absname(<<"D:\\">>) end, {ok,<<"d:/">>}},
     {64, fun() -> filename:absname("\\\\host\\share\\dir\\") end, {ok,"//host/share/dir"}},
     {65, fun() -> filename:absname("\\root") end, {ok,[Drive, $: | "/root"]}}
    ].

%% OTP's Windows form of the current folder is a lower-case drive letter, a colon
%% and a forward slash, as in "c:/Users".
absolute_cwd(Cwd) ->
    case os:type() of
        {win32, _} -> case Cwd of [D, $:, $/ | _] -> D >= $a andalso D =< $z; _ -> false end;
        {unix, _} -> hd(Cwd) =:= $/
    end.

run(F) ->
    try {ok, F()} catch Class:Reason -> {error, tag(Class, Reason)} end.

%% Only the exception class and an atom reason are compared; other reasons collapse to their class.
tag(Class, Reason) when is_atom(Reason) -> {Class, Reason};
tag(Class, {Tag, _}) when is_atom(Tag) -> {Class, Tag};
tag(Class, _) -> Class.

cases(PathType, Volume) ->
    [{1, fun() -> filename:split("/usr/local/bin") end, {ok,["/","usr","local","bin"]}},
     {2, fun() -> filename:split("a/b/c") end, {ok,["a","b","c"]}},
     {3, fun() -> filename:split("a//b/") end, {ok,["a","b"]}},
     {4, fun() -> filename:split("/") end, {ok,["/"]}},
     {5, fun() -> filename:split("") end, {ok,[]}},
     {6, fun() -> filename:split(<<"/a/b">>) end, {ok,[<<"/">>,<<"a">>,<<"b">>]}},
     {7, fun() -> filename:split(<<"a/b">>) end, {ok,[<<"a">>,<<"b">>]}},
     {8, fun() -> filename:join(["/usr", "local", "bin"]) end, {ok,"/usr/local/bin"}},
     {9, fun() -> filename:join(["a", "b"]) end, {ok,"a/b"}},
     {10, fun() -> filename:join(["a"]) end, {ok,"a"}},
     {11, fun() -> filename:join(["a/"]) end, {ok,"a"}},
     {12, fun() -> filename:join(["/"]) end, {ok,"/"}},
     {13, fun() -> filename:join("/usr", "local") end, {ok,"/usr/local"}},
     {14, fun() -> filename:join("usr/", "/local") end, {ok,"/local"}},
     {15, fun() -> filename:join("a", "") end, {ok,"a"}},
     {16, fun() -> filename:join("", "a") end, {ok,"/a"}},
     {17, fun() -> filename:join("a", "b/") end, {ok,"a/b"}},
     {18, fun() -> filename:join("a//", "b") end, {ok,"a/b"}},
     {19, fun() -> filename:join(<<"a">>, <<"b">>) end, {ok,<<"a/b">>}},
     {20, fun() -> filename:join(<<"a">>, "b") end, {ok,<<"a/b">>}},
     {21, fun() -> filename:join(a, b) end, {ok,"a/b"}},
     {22, fun() -> filename:join("a", "/abs") end, {ok,"/abs"}},
     {23, fun() -> filename:join(["x", "/abs", "y"]) end, {ok,"/abs/y"}},
     {24, fun() -> filename:join("/", "a") end, {ok,"/a"}},
     {25, fun() -> filename:join("a", ".") end, {ok,"a/."}},
     {26, fun() -> filename:dirname("/usr/local/bin") end, {ok,"/usr/local"}},
     {27, fun() -> filename:dirname("a/b") end, {ok,"a"}},
     {28, fun() -> filename:dirname("a") end, {ok,"."}},
     {29, fun() -> filename:dirname("/a") end, {ok,"/"}},
     {30, fun() -> filename:dirname("/") end, {ok,"/"}},
     {31, fun() -> filename:dirname("a/b/") end, {ok,"a/b"}},
     {32, fun() -> filename:dirname("a//b") end, {ok,"a"}},
     {33, fun() -> filename:dirname("") end, {ok,"."}},
     {34, fun() -> filename:dirname(<<"/x/y/z">>) end, {ok,<<"/x/y">>}},
     {35, fun() -> filename:dirname("./a") end, {ok,"."}},
     {36, fun() -> filename:basename("/usr/local/bin.txt", ".txt") end, {ok,"bin"}},
     {37, fun() -> filename:basename("a.txt", ".txt") end, {ok,"a"}},
     {38, fun() -> filename:basename(".txt", ".txt") end, {ok,[]}},
     {39, fun() -> filename:basename("a.txt", ".md") end, {ok,"a.txt"}},
     {40, fun() -> filename:basename("a.txt", "") end, {ok,"a.txt"}},
     {41, fun() -> filename:basename(<<"/x/a.erl">>, <<".erl">>) end, {ok,<<"a">>}},
     {42, fun() -> filename:basename("/x/a.erl", ".erl") end, {ok,"a"}},
     {43, fun() -> filename:rootname("/x/a.erl") end, {ok,"/x/a"}},
     {44, fun() -> filename:rootname("a.tar.gz") end, {ok,"a.tar"}},
     {45, fun() -> filename:rootname("noext") end, {ok,"noext"}},
     {46, fun() -> filename:rootname(".hidden") end, {ok,[]}},
     {47, fun() -> filename:rootname(<<"a.b">>) end, {ok,<<"a">>}},
     {48, fun() -> filename:rootname("/dir.d/file") end, {ok,"/dir.d/file"}},
     {49, fun() -> filename:pathtype("/abs") end, {ok,PathType}},
     {50, fun() -> filename:pathtype("rel/x") end, {ok,relative}},
     {51, fun() -> filename:pathtype("") end, {ok,relative}},
     {52, fun() -> filename:pathtype(<<"/x">>) end, {ok,PathType}},
     {53, fun() -> filename:absname("/already/abs") end, {ok,Volume ++ "/already/abs"}},
     {54, fun() -> filename:absname("/a//b/") end, {ok,Volume ++ "/a/b"}},
     {55, fun() -> filename:absname(<<"/a/b">>) end, {ok,list_to_binary(Volume ++ "/a/b")}},
     {56, fun() -> begin {ok, Cwd} = file:get_cwd(), filename:absname("x/y") =:= filename:join(Cwd, "x/y") end end, {ok,true}},
     {57, fun() -> begin {ok, Cwd} = file:get_cwd(), is_list(Cwd) andalso absolute_cwd(Cwd) end end, {ok,true}}
    ].
