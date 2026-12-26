%% SCRATCH_CWD
%% EXPECT: file_paths_ok
%% Path operations behind Ranch's temp files, libraries' cache directories and
%% mochiweb/elli static files. Each expectation is also asserted on BEAM: this
%% module runs unchanged under erlc and erl.
-module(file_paths).
-export([test/0]).

-record(file_info, {size, type, access, atime, mtime, ctime, mode, links,
                    major_device, minor_device, inode, uid, gid}).

test() ->
    dirs(),
    renames(),
    copies(),
    info(),
    links(),
    cwd(),
    messages(),
    io:format("file_paths_ok~n"),
    ok.

dirs() ->
    ok = file:make_dir("fp_d"),
    {error, eexist} = file:make_dir("fp_d"),
    {error, enoent} = file:make_dir("fp_none/sub"),
    ok = file:write_file("fp_d/f", <<"x">>),
    {error, eexist} = file:del_dir("fp_d"),
    {error, enotdir} = file:del_dir("fp_d/f"),
    {error, enoent} = file:del_dir("fp_none"),
    {error, enoent} = file:delete("fp_none"),
    {error, enotdir} = file:delete("fp_d/f/x"),
    ok = file:delete("fp_d/f"),
    {error, enoent} = file:delete("fp_d/f"),
    ok = file:del_dir("fp_d"),
    {error, badarg} = file:delete(1),
    {error, badarg} = file:make_dir(self()).

renames() ->
    ok = file:write_file("fp_a", <<"a">>),
    ok = file:rename("fp_a", "fp_b"),
    {error, enoent} = file:read_file("fp_a"),
    {ok, <<"a">>} = file:read_file("fp_b"),
    {error, enoent} = file:rename("fp_a", "fp_c"),
    ok = file:delete("fp_b").

copies() ->
    ok = file:write_file("fp_src", <<"0123456789">>),
    {ok, 10} = file:copy("fp_src", "fp_dst"),
    {ok, <<"0123456789">>} = file:read_file("fp_dst"),
    {ok, 4} = file:copy("fp_src", "fp_dst4", 4),
    {ok, <<"0123">>} = file:read_file("fp_dst4"),
    {ok, 10} = file:copy("fp_src", "fp_dst10", 100),
    {error, enoent} = file:copy("fp_missing", "fp_dst"),
    %% open files serve as either end, and the copy leaves them open
    {ok, Src} = file:open("fp_src", [read, binary]),
    {ok, Dst} = file:open("fp_dst_fd", [write, binary]),
    {ok, 10} = file:copy(Src, Dst),
    {ok, 0} = file:copy(Src, Dst),
    ok = file:close(Src),
    ok = file:close(Dst),
    {ok, <<"0123456789">>} = file:read_file("fp_dst_fd"),
    {ok, 10} = file:copy({"fp_src", [read]}, {"fp_dst_modes", [write]}),
    {ok, <<"0123456789">>} = file:read_file("fp_dst_modes"),
    lists:foreach(fun file:delete/1, ["fp_src", "fp_dst", "fp_dst4", "fp_dst10", "fp_dst_fd", "fp_dst_modes"]).

info() ->
    ok = file:write_file("fp_info", <<"12345">>),
    {ok, #file_info{size = 5, type = regular, access = read_write, mode = Mode,
                    links = 1, mtime = {{Y, M, D}, {H, Mi, S}}}} = file:read_file_info("fp_info"),
    8#100000 = Mode band 8#170000,
    true = is_integer(Y) andalso Y > 2000,
    true = M >= 1 andalso M =< 12 andalso D >= 1 andalso H >= 0 andalso Mi >= 0 andalso S >= 0,
    {ok, #file_info{mtime = Posix}} = file:read_file_info("fp_info", [{time, posix}]),
    true = is_integer(Posix),
    {ok, #file_info{mtime = {{_, _, _}, {_, _, _}}}} = file:read_file_info("fp_info", [{time, universal}]),
    {error, badarg} = file:read_file_info("fp_info", [{time, sundial}]),
    {error, enoent} = file:read_file_info("fp_none"),
    {error, enoent} = file:read_link_info("fp_none"),
    ok = file:make_dir("fp_idir"),
    {ok, #file_info{type = directory}} = file:read_file_info("fp_idir"),
    ok = file:del_dir("fp_idir"),
    %% write_file_info and change_mode
    ok = file:change_mode("fp_info", 8#640),
    {ok, #file_info{mode = M2}} = file:read_file_info("fp_info"),
    8#640 = M2 band 8#777,
    ok = file:write_file_info("fp_info", #file_info{mtime = 1000000000}, [{time, posix}]),
    {ok, #file_info{mtime = 1000000000}} = file:read_file_info("fp_info", [{time, posix}]),
    ok = file:write_file_info("fp_info", #file_info{atime = {{2001, 9, 9}, {1, 46, 40}},
                                                    mtime = {{2001, 9, 9}, {1, 46, 40}}},
                              [{time, universal}]),
    {ok, #file_info{mtime = {{2001, 9, 9}, {1, 46, 40}}}} =
        file:read_file_info("fp_info", [{time, universal}]),
    %% times of a file the owner cannot read or write are still set
    ok = file:change_mode("fp_info", 0),
    ok = file:write_file_info("fp_info", #file_info{mtime = 1000000001}, [{time, posix}]),
    {ok, #file_info{mtime = 1000000001, mode = M3}} = file:read_file_info("fp_info", [{time, posix}]),
    0 = M3 band 8#777,
    ok = file:change_mode("fp_info", 8#644),
    {error, enoent} = file:write_file_info("fp_none", #file_info{mode = 8#644}),
    {error, enoent} = file:change_mode("fp_none", 8#644),
    ok = file:delete("fp_info").

links() ->
    ok = file:write_file("fp_target", <<"t">>),
    ok = file:make_symlink("fp_target", "fp_link"),
    {error, eexist} = file:make_symlink("fp_target", "fp_link"),
    {ok, "fp_target"} = file:read_link("fp_link"),
    {error, einval} = file:read_link("fp_target"),
    {ok, #file_info{type = symlink}} = file:read_link_info("fp_link"),
    {ok, #file_info{type = regular}} = file:read_file_info("fp_link"),
    ok = file:delete("fp_link"),
    ok = file:delete("fp_target").

cwd() ->
    {ok, Start} = file:get_cwd(),
    true = is_list(Start) andalso hd(Start) =:= $/,
    ok = file:make_dir("fp_cwd"),
    ok = file:set_cwd("fp_cwd"),
    {ok, Inside} = file:get_cwd(),
    "fp_cwd" = filename:basename(Inside),
    ok = file:set_cwd(Start),
    {error, enoent} = file:set_cwd("fp_missing_dir"),
    ok = file:del_dir("fp_cwd").

messages() ->
    "no such file or directory" = file:format_error(enoent),
    "file already exists" = file:format_error(eexist),
    "not a directory" = file:format_error(enotdir),
    "directory not empty" = file:format_error(enotempty),
    "permission denied" = file:format_error(eacces),
    "illegal operation on a directory" = file:format_error(eisdir),
    "bad argument" = file:format_error(badarg),
    "unknown POSIX error: no_such_posix" = file:format_error(no_such_posix),
    "the file server process is terminated" = file:format_error(terminated).
