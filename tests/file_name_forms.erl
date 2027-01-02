%% SCRATCH_CWD
%% EXPECT: file_name_forms_ok
%% Every form of filename OTP 29 accepts reaches the same file from each call
%% that takes a name: atoms, lists nesting code points and atoms, and binaries.
%% On Unix a binary is the name's bytes, so it need not be UTF-8. Each
%% expectation is also asserted on BEAM: this module runs unchanged under erlc
%% and erl, started as `erl +fnu` where the locale is not UTF-8.
-module(file_name_forms).
-export([test/0]).

-include_lib("kernel/include/file.hrl").

test() ->
    %% The native runner's scratch folder also holds this test's executable.
    ok = file:make_dir("empty"),
    ok = file:set_cwd("empty"),
    lists:foreach(fun({Name, Flat}) -> names(Name, Flat) end, [
        {plain, "plain"},
        {'caf\x{e9}\x{4e2d}', "caf\x{e9}\x{4e2d}"},
        {["a", [["b"], $c], [], [[]]], "abc"},
        {["a", b, ["c" | d]], "abcd"},
        {[$a | bc], "abc"},
        {lists:foldl(fun(_, Name) -> [Name] end, "deep", lists:seq(1, 100000)), "deep"},
        {binary:part(<<"xslicex">>, 1, 5), "slice"},
        {<<"caf\x{e9}"/utf8>>, "caf\x{e9}"}
    ]),
    lists:foreach(fun(Name) -> refused(Name, enoent) end, ['', [], [[]], <<>>]),
    lists:foreach(fun(Name) -> refused(Name, badarg) end, [
        ["a", <<"b">>],
        [$a | <<"b">>],
        ["a" | 7],
        ["a", [1.0]],
        [[16#D800]],
        [[16#110000]],
        [[-1]],
        ["a", [0], "b"],
        "a\0",
        'a\0b',
        <<"a", 0>>,
        <<1:1>>,
        {a}
    ]),
    case os:type() of
        {unix, Os} -> raw_names(Os);
        {win32, _} -> ok
    end,
    io:format("file_name_forms_ok~n"),
    ok.

names(Name, Flat) ->
    ok = file:write_file(Name, <<"term.">>),
    {ok, [Flat]} = file:list_dir("."),
    ok = apply_file(write_file, [Name, <<"term.">>]),
    Write = fun file:write_file/2,
    ok = Write(Name, <<"term.">>),
    contents(Name, <<"term.">>),
    {ok, [term]} = file:consult(Name),
    {ok, #file_info{size = 5, type = regular}} = file:read_file_info(Name),
    {ok, #file_info{type = regular}} = file:read_link_info(Name),
    ok = file:change_mode(Name, 8#600),
    {ok, 5} = file:copy(Name, "copied"),
    {ok, 5} = file:copy("copied", {Name, [write]}),
    ok = file:delete("copied"),
    ok = file:rename(Name, "renamed"),
    {error, enoent} = file:read_file(Name),
    ok = file:rename("renamed", Name),
    ok = file:delete(Name),
    links(Name, Flat),

    {ok, Start} = file:get_cwd(),
    ok = file:make_dir(Name),
    {ok, []} = file:list_dir(Name),
    {ok, []} = apply_file(list_dir, [Name]),
    List = fun file:list_dir/1,
    {ok, []} = List(Name),
    ok = file:set_cwd(Name),
    {ok, Inside} = file:get_cwd(),
    Flat = filename:basename(Inside),
    ok = file:set_cwd(Start),
    ok = file:del_dir(Name),
    {ok, []} = file:list_dir(".").

%% Windows lets only some accounts make symbolic links.
links(Name, Flat) ->
    case file:make_symlink(Name, "link") of
        ok ->
            {ok, Flat} = file:read_link("link"),
            ok = file:delete("link"),
            ok = file:make_symlink("target", Name),
            {ok, "target"} = file:read_link(Name),
            ok = file:delete(Name);
        {error, eperm} ->
            {win32, _} = os:type()
    end.

contents(Name, Data) ->
    {ok, Data} = file:read_file(Name),
    {ok, Data} = apply_file(read_file, [Name]),
    Read = fun file:read_file/1,
    {ok, Data} = Read(Name),
    {ok, Fd} = file:open(Name, [read, raw, binary]),
    {ok, Data} = file:read(Fd, 100),
    ok = file:close(Fd).

%% A name that is empty or not a filename changes nothing.
refused(Name, Reason) ->
    Calls = [
        {write_file, [Name, <<"x">>]}, {read_file, [Name]}, {list_dir, [Name]},
        {open, [Name, [read, raw]]}, {consult, [Name]}, {read_file_info, [Name]},
        {read_link_info, [Name]}, {change_mode, [Name, 8#600]}, {copy, [Name, "x"]},
        {delete, [Name]}, {make_dir, [Name]}, {del_dir, [Name]}, {set_cwd, [Name]},
        {read_link, [Name]}, {make_symlink, ["x", Name]}, {rename, [Name, "x"]}
    ],
    lists:foreach(fun({Function, Args}) ->
        {Function, {error, Reason}} = {Function, apply_file(Function, Args)}
    end, Calls),
    {ok, []} = file:list_dir(".").

%% macOS file systems store only UTF-8 names and refuse to create others;
%% a link's target is any bytes on every Unix.
raw_names(Os) ->
    Name = <<"caf", 16#E9>>,
    lists:foreach(fun({Function, Args}) ->
        {Function, {error, enoent}} = {Function, apply_file(Function, Args)}
    end, [{read_file, [Name]}, {list_dir, [Name]}, {open, [Name, [read, raw]]},
          {read_file_info, [Name]}, {delete, [Name]}, {del_dir, [Name]},
          {rename, [Name, "x"]}]),
    {error, no_translation} = file:set_cwd(Name),
    ok = file:make_symlink(Name, "link"),
    {error, einval} = file:read_link("link"),
    ok = file:delete("link"),
    case Os of
        darwin ->
            {error, eilseq} = file:write_file(Name, <<"x">>),
            {error, eilseq} = file:open(Name, [write, raw]),
            {error, eilseq} = file:make_dir(Name),
            {error, eilseq} = file:make_symlink("x", Name),
            ok;
        _ ->
            raw_files(Name)
    end.

raw_files(Name) ->
    ok = file:write_file(Name, <<"raw">>),
    contents(Name, <<"raw">>),
    {ok, []} = file:list_dir("."),
    {ok, #file_info{size = 3, type = regular, access = read_write}} = file:read_file_info(Name),
    ok = file:change_mode(Name, 8#600),
    {ok, 3} = file:copy(Name, <<"copy", 16#FF>>),
    ok = file:delete(<<"copy", 16#FF>>),
    ok = file:rename(Name, <<16#FF>>),
    {error, enoent} = file:read_file(Name),
    ok = file:make_symlink(<<16#FF>>, Name),
    contents(Name, <<"raw">>),
    ok = file:delete(Name),
    ok = file:delete(<<16#FF>>),
    ok = file:make_dir(Name),
    {ok, []} = file:list_dir(Name),
    {error, no_translation} = file:set_cwd(Name),
    ok = file:del_dir(Name).

apply_file(Function, Args) -> erlang:apply(file, Function, Args).
