%% SCRATCH_CWD
%% EXPECT: filelib_ops_ok
%% filelib's file queries, ensure_dir/1, wildcard/2 and fold_files/5, which
%% Ranch, mochiweb, elli and the logger handlers call. Each expectation is also
%% asserted on BEAM: this module runs unchanged under erlc and erl.
-module(filelib_ops).
-export([test/0]).

test() ->
    ok = filelib:ensure_dir("fo_a/b/c/file.txt"),
    true = filelib:is_dir("fo_a/b/c"),
    ok = filelib:ensure_dir("fo_a/b/c/file.txt"),
    ok = filelib:ensure_dir("fo_flat.txt"),
    ok = file:write_file("fo_a/b/c/file.txt", <<"12345">>),
    ok = file:write_file("fo_a/b/one.erl", <<"x">>),
    ok = file:write_file("fo_a/two.erl", <<"yy">>),
    ok = file:write_file("fo_a/three.beam", <<>>),
    true = filelib:is_file("fo_a/two.erl"),
    true = filelib:is_file("fo_a"),
    false = filelib:is_file("fo_none"),
    true = filelib:is_dir("fo_a"),
    false = filelib:is_dir("fo_a/two.erl"),
    true = filelib:is_regular("fo_a/two.erl"),
    false = filelib:is_regular("fo_a"),
    5 = filelib:file_size("fo_a/b/c/file.txt"),
    0 = filelib:file_size("fo_none"),
    {ok, "fo_a/two.erl"} = filelib:find_file("two.erl", "fo_a"),
    {error, not_found} = filelib:find_file("none.erl", "fo_a"),
    ["one.erl"] = filelib:wildcard("*.erl", "fo_a/b"),
    ["b", "three.beam", "two.erl"] = filelib:wildcard("*", "fo_a"),
    ["fo_a/b/one.erl", "fo_a/two.erl"] = lists:sort(
        filelib:fold_files("fo_a", "\\.erl$", true, fun(F, A) -> [F | A] end, [])),
    ["fo_a/two.erl"] = filelib:fold_files("fo_a", "\\.erl$", false, fun(F, A) -> [F | A] end, []),
    3 = filelib:fold_files("fo_a", "^(one|two|three)\\.", true, fun(_, N) -> N + 1 end, 0),
    %% the expression engine is re's: an optional group repeated before a
    %% mandatory literal matches the bare literal
    ok = file:write_file("fo_a/b.txt", <<"x">>),
    ["fo_a/b.txt"] = filelib:fold_files("fo_a", "^(a?)+b\\.txt$", false, fun(F, A) -> [F | A] end, []),
    %% names and patterns hold code points: U+00E9 and a character above 255
    Accent = [$f, 16#E9, $.] ++ "erl",
    Wide = [$w, 16#4E2D, $.] ++ "erl",
    ok = file:write_file(("fo_a/" ++ Accent), <<"x">>),
    ok = file:write_file(("fo_a/" ++ Wide), <<"x">>),
    [Found] = filelib:fold_files("fo_a", [16#E9, "\\.erl$"], false, fun(F, A) -> [F | A] end, []),
    Found = "fo_a/" ++ Accent,
    [FoundWide] = filelib:fold_files("fo_a", "^w.*\\.erl$", false, fun(F, A) -> [F | A] end, []),
    FoundWide = "fo_a/" ++ Wide,
    ok = file:delete(("fo_a/" ++ Accent)),
    ok = file:delete(("fo_a/" ++ Wide)),
    [] = filelib:fold_files("fo_none", ".*", true, fun(F, A) -> [F | A] end, []),
    %% a regular file in the path stops ensure_dir; a missing one is created
    ok = file:write_file("fo_plain", <<"x">>),
    {error, eexist} = filelib:ensure_dir("fo_plain/file"),
    %% Windows reports a missing path, not a file in the way, as OTP does there.
    UnderFile = case os:type() of {win32, _} -> enoent; {unix, _} -> enotdir end,
    {error, UnderFile} = filelib:ensure_dir("fo_plain/sub/file"),
    ok = filelib:ensure_dir("fo_a/new/deeper/file"),
    true = filelib:is_dir("fo_a/new/deeper"),
    %% fold_files visits regular files only: a directory named like a match
    %% and a link to nothing are left out
    ok = file:make_dir("fo_a/dir.erl"),
    ok = dangling_link("fo_nowhere", "fo_a/dangling.erl"),
    ["fo_a/b/one.erl", "fo_a/two.erl"] = lists:sort(
        filelib:fold_files("fo_a", "\\.erl$", true, fun(F, A) -> [F | A] end, [])),
    io:format("filelib_ops_ok~n"),
    ok.

%% Windows lets only administrators and Developer Mode make symbolic links and
%% answers eperm to other accounts; the fold then has no link to leave out.
dangling_link(Target, Link) ->
    case file:make_symlink(Target, Link) of
        ok -> ok;
        {error, eperm} -> {win32, _} = os:type(), ok
    end.
