%% EXPECT: core_bif_os_ok
%% NERA-716 part 3: the os calls Ranch, Cowboy and their neighbours make. The
%% file runs unchanged on BEAM with erlc and core_bif_os:test/0.
-module(core_bif_os).
-export([test/0]).

test() ->
    type_and_version(),
    environment(),
    executables(),
    commands(),
    system_time(),
    io:format("core_bif_os_ok~n").

type_and_version() ->
    {Family, Name} = os:type(),
    true = lists:member(Family, [unix, win32]),
    true = is_atom(Name),
    {unix, _} = os:type(),
    {Major, Minor, Release} = os:version(),
    true = is_integer(Major) andalso Major > 0,
    true = is_integer(Minor) andalso is_integer(Release),
    Pid = os:getpid(),
    true = is_list(Pid) andalso Pid =/= [],
    true = lists:all(fun(C) -> C >= $0 andalso C =< $9 end, Pid).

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

executables() ->
    Sh = os:find_executable("sh"),
    true = is_list(Sh),
    "sh" = filename_base(Sh),
    false = os:find_executable("nera_no_such_program_in_path_7f95").

filename_base(Path) -> lists:last(string_split(Path, $/)).

string_split(List, Sep) ->
    case lists:splitwith(fun(C) -> C =/= Sep end, List) of
        {Head, []} -> [Head];
        {Head, [_ | Tail]} -> [Head | string_split(Tail, Sep)]
    end.

commands() ->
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
    receive {slow, "done\n"} -> ok after 5000 -> erlang:error(slow_command_lost) end.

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
