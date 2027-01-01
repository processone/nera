%% EXPECT: core_bif_os_ok
%% NERA-716 part 3: the os calls Ranch, Cowboy and their neighbours make. The
%% file runs unchanged on BEAM with erlc and core_bif_os:test/0. Windows has no
%% Unix shell, so there the executable and command checks use cmd.exe, with the
%% answers OTP 29 gives on Windows.
-module(core_bif_os).
-export([test/0]).

test() ->
    Family = type_and_version(),
    environment(),
    executables(Family),
    commands(Family),
    system_time(),
    io:format("core_bif_os_ok~n").

type_and_version() ->
    {Family, Name} = os:type(),
    true = lists:member(Family, [unix, win32]),
    true = is_atom(Name),
    true = Family =:= unix orelse Name =:= nt,
    {Major, Minor, Release} = os:version(),
    true = is_integer(Major) andalso Major > 0,
    true = is_integer(Minor) andalso is_integer(Release),
    Pid = os:getpid(),
    true = is_list(Pid) andalso Pid =/= [],
    true = lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Pid),
    Family.

environment() ->
    Name = "NERA_CORE_BIF_OS_TEST_VARIABLE",
    false = os:getenv(Name),
    "fallback" = os:getenv(Name, "fallback"),
    true = os:putenv(Name, "value one"),
    "value one" = os:getenv(Name),
    "value one" = os:getenv(Name, "fallback"),
    true = os:putenv(Name, "value two"),
    "value two" = os:getenv(Name),
    true = lists:member(Name ++ "=value two", os:getenv()),
    true = lists:all(fun(Entry) -> lists:member($=, Entry) end, os:getenv()),
    true = os:unsetenv(Name),
    false = os:getenv(Name),
    false = lists:member(Name ++ "=value two", os:getenv()),
    ok = expect_badarg(fun() -> os:putenv("A=B", "x") end),
    ok = expect_badarg(fun() -> os:putenv(not_a_name, "x") end).

executables(unix) ->
    Sh = os:find_executable("sh"),
    true = is_list(Sh),
    "sh" = filename_base(Sh),
    false = os:find_executable("nera_no_such_program_in_path_7f95");
%% OTP adds Windows' program extensions and answers in its own path form: a
%% lower-case drive letter and forward slashes, as in "c:/windows/system32/cmd.exe".
executables(win32) ->
    [Drive, $:, $/ | _] = Cmd = os:find_executable("cmd"),
    true = Drive >= $a andalso Drive =< $z,
    "cmd.exe" = string:lowercase(filename_base(Cmd)),
    false = os:find_executable("nera_no_such_program_in_path_7f95").

filename_base(Path) -> lists:last(string_split(Path, $/)).

string_split(List, Sep) ->
    case lists:splitwith(fun(C) -> C =/= Sep end, List) of
        {Head, []} -> [Head];
        {Head, [_ | Tail]} -> [Head | string_split(Tail, Sep)]
    end.

commands(unix) ->
    "hello\n" = os:cmd("echo hello"),
    "a b\n" = os:cmd("echo a b"),
    "" = os:cmd("true"),
    "out\nerr\n" = os:cmd("echo out; echo err 1>&2"),
    "" = os:cmd("cat"),
    "ünï\n" = os:cmd("printf '\\303\\274n\\303\\257\\n'"),
    Parent = self(),
    %% A slow command must not stop other processes from running.
    Slow = spawn(fun() -> Parent ! {slow, os:cmd("sleep 1; echo done")} end),
    true = is_pid(Slow),
    ok = tick(20),
    receive {slow, "done\n"} -> ok after 5000 -> erlang:error(slow_command_lost) end;
%% cmd.exe ends lines with CRLF. It writes text in the console code page, so the
%% UTF-8 check stays on Unix.
commands(win32) ->
    "hello\r\n" = os:cmd("echo hello"),
    "a b\r\n" = os:cmd("echo a b"),
    "" = os:cmd("rem"),
    "out\r\nerr\r\n" = os:cmd("echo out& echo err>&2"),
    %% findstr reads standard input, which os:cmd/1 closes.
    "" = os:cmd("findstr x"),
    Parent = self(),
    %% A slow command must not stop other processes from running. Two pings
    %% one second apart are cmd.exe's usual one-second wait.
    Slow = spawn(fun() -> Parent ! {slow, os:cmd("ping -n 2 127.0.0.1 >nul & echo done")} end),
    true = is_pid(Slow),
    ok = tick(20),
    receive {slow, "done\r\n"} -> ok after 5000 -> erlang:error(slow_command_lost) end.

tick(0) -> ok;
tick(N) -> timer:sleep(5), tick(N - 1).

system_time() ->
    Seconds = os:system_time(second),
    true = Seconds > 1700000000,
    Millis = os:system_time(millisecond),
    true = abs(Millis div 1000 - Seconds) =< 1,
    Native = os:system_time(),
    true = is_integer(Native) andalso Native > 0,
    {Mega, Sec, Micro} = os:timestamp(),
    true = abs((Mega * 1000000 + Sec) - Seconds) =< 1 andalso Micro >= 0.

expect_badarg(F) ->
    try F() of
        Result -> erlang:error({expected_badarg, Result})
    catch error:badarg -> ok
    end.
