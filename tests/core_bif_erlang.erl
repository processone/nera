%% EXPECT: core_bif_erlang_ok
%% NERA-716 part 3: erlang module calls that Cowboy, Ranch and 33 other
%% libraries make. The same file runs on BEAM with erlc and core_bif_erlang:test/0.
-module(core_bif_erlang).
-export([test/0, exported_fun/1]).

exported_fun(X) -> X.

test() ->
    function_exported(),
    ports_and_nif(),
    system_info(),
    unique_integers(),
    time_units(),
    local_time(),
    identifiers(),
    process_list(),
    tuples(),
    funs(),
    md5(),
    binary_slices(),
    timers(),
    misc(),
    io:format("core_bif_erlang_ok~n").

function_exported() ->
    true = erlang:function_exported(?MODULE, exported_fun, 1),
    false = erlang:function_exported(?MODULE, exported_fun, 2),
    false = erlang:function_exported(?MODULE, no_such_function, 1),
    false = erlang:function_exported(no_such_module_for_nera, test, 0),
    true = erlang:function_exported(lists, foldl, 3),
    true = apply(erlang, function_exported, [?MODULE, test, 0]),
    ok = expect_badarg(fun() -> erlang:function_exported("core_bif_erlang", test, 0) end),
    false = erlang:function_exported(?MODULE, test, -1),
    true = erlang:module_loaded(?MODULE),
    false = erlang:module_loaded(no_such_module_for_nera).

ports_and_nif() ->
    false = erlang:is_port(self()),
    false = erlang:is_port(make_ref()),
    false = erlang:is_port(ok),
    {nif_error_caught, my_reason} =
        try erlang:nif_error(my_reason) catch error:R1 -> {nif_error_caught, R1} end,
    {nif_error_caught, other, [1, 2]} =
        try erlang:nif_error(other, [1, 2])
        catch error:R2 -> {nif_error_caught, R2, [1, 2]} end.

system_info() ->
    true = erlang:system_info(schedulers) >= 1,
    true = erlang:system_info(schedulers_online) >= 1,
    true = erlang:system_info(process_count) >= 1,
    true = erlang:system_info(atom_count) > 100,
    "29" = erlang:system_info(otp_release),
    8 = erlang:system_info(wordsize),
    %% OTP documents os:type/0 as this value, so the two agree on every host.
    OsType = os:type(),
    OsType = erlang:system_info(os_type),
    little = erlang:system_info(endian),
    true = erlang:system_info(smp_support),
    true = is_list(erlang:system_info(system_version)),
    ok = expect_badarg(fun() -> erlang:system_info(no_such_key_for_nera) end),
    Mem = erlang:memory(),
    true = proplists:get_value(total, Mem) > 0,
    true = proplists:get_value(processes, Mem) > 0,
    Old = erlang:system_flag(backtrace_depth, 8),
    true = is_integer(Old),
    Old = erlang:system_flag(backtrace_depth, Old).

unique_integers() ->
    A = erlang:unique_integer([positive]),
    B = erlang:unique_integer([positive, monotonic]),
    C = erlang:unique_integer([monotonic]),
    true = A > 0 andalso B > 0,
    true = A =/= B andalso B =/= C,
    D = erlang:unique_integer([monotonic]),
    true = D > C,
    ok = expect_badarg(fun() -> erlang:unique_integer([bogus]) end),
    ok = expect_badarg(fun() -> erlang:unique_integer(positive) end).

time_units() ->
    2000 = erlang:convert_time_unit(2, second, millisecond),
    2 = erlang:convert_time_unit(2000, millisecond, second),
    1 = erlang:convert_time_unit(1999, millisecond, second),
    -2 = erlang:convert_time_unit(-1001, millisecond, second),
    0 = erlang:convert_time_unit(-1, nanosecond, nanosecond) + 1,
    3000000 = erlang:convert_time_unit(3, second, microsecond),
    7500 = erlang:convert_time_unit(15, 2, 1000),
    1000000000 = erlang:convert_time_unit(1, seconds, nanosecond),
    ok = expect_badarg(fun() -> erlang:convert_time_unit(1, bogus, second) end),
    ok = expect_badarg(fun() -> erlang:convert_time_unit(1.5, second, second) end),
    Native = erlang:system_time(),
    true = is_integer(Native) andalso Native > 0,
    Ms = erlang:system_time(millisecond),
    true = abs(erlang:convert_time_unit(Native, native, millisecond) - Ms) < 1000,
    {MegaS, S, Micro} = erlang:timestamp(),
    true = MegaS > 1000 andalso S >= 0 andalso Micro >= 0,
    Offset = erlang:time_offset(second),
    true = abs(Offset - (erlang:system_time(second) - erlang:monotonic_time(second))) =< 1.

local_time() ->
    {{Y, Mo, D}, {H, Mi, S}} = erlang:localtime(),
    true = Y >= 2024 andalso Mo >= 1 andalso Mo =< 12 andalso D >= 1 andalso D =< 31,
    true = H >= 0 andalso H =< 23 andalso Mi >= 0 andalso Mi =< 59 andalso S >= 0 andalso S =< 60,
    {Y2, _, _} = erlang:date(),
    true = Y2 >= 2024,
    {H2, _, _} = erlang:time(),
    true = H2 >= 0 andalso H2 =< 23,
    %% Local and universal time round trip, so the zone offset is applied consistently.
    Local = erlang:universaltime_to_localtime(erlang:universaltime()),
    {{_, _, _}, {_, _, _}} = erlang:localtime_to_universaltime(Local),
    Utc = erlang:universaltime(),
    true = abs(secs(erlang:localtime_to_universaltime(erlang:universaltime_to_localtime(Utc))) - secs(Utc)) =< 3600,
    ok = expect_badarg(fun() -> erlang:localtime_to_universaltime(not_a_time) end).

secs({{Y, M, D}, {H, Mi, S}}) ->
    (Y * 372 + M * 31 + D) * 86400 + H * 3600 + Mi * 60 + S.

identifiers() ->
    Pid = self(),
    PidList = erlang:pid_to_list(Pid),
    true = is_list(PidList),
    $< = hd(PidList),
    $> = lists:last(PidList),
    Pid = erlang:list_to_pid(PidList),
    Ref = make_ref(),
    RefList = erlang:ref_to_list(Ref),
    "#Ref<" ++ _ = RefList,
    ">" = [lists:last(RefList)],
    ok = expect_badarg(fun() -> erlang:pid_to_list(not_a_pid) end),
    ok = expect_badarg(fun() -> erlang:ref_to_list(self()) end),
    ok = expect_badarg(fun() -> erlang:list_to_pid("not a pid") end).

process_list() ->
    Parent = self(),
    Child = spawn(fun() -> receive stop -> ok end end),
    Pids = erlang:processes(),
    true = lists:member(Parent, Pids) andalso lists:member(Child, Pids),
    true = length(Pids) =:= length(lists:usort(Pids)),
    Child ! stop,
    ok = wait_dead(Child, 100),
    false = lists:member(Child, erlang:processes()),
    It = erlang:processes_iterator(),
    {First, Next} = erlang:processes_next(It),
    true = is_pid(First),
    true = Next =/= none.

wait_dead(Pid, 0) -> {still_alive, Pid};
wait_dead(Pid, N) ->
    case is_process_alive(Pid) of
        false -> ok;
        true -> timer:sleep(10), wait_dead(Pid, N - 1)
    end.

tuples() ->
    {b, c} = erlang:delete_element(1, {a, b, c}),
    {a, c} = erlang:delete_element(2, {a, b, c}),
    {a, b} = erlang:delete_element(3, {a, b, c}),
    {x, a, b} = erlang:insert_element(1, {a, b}, x),
    {a, x, b} = erlang:insert_element(2, {a, b}, x),
    {a, b, x} = erlang:insert_element(3, {a, b}, x),
    ok = expect_badarg(fun() -> erlang:delete_element(4, {a, b, c}) end),
    ok = expect_badarg(fun() -> erlang:delete_element(0, {a, b, c}) end),
    ok = expect_badarg(fun() -> erlang:insert_element(4, {a, b}, x) end),
    ok = expect_badarg(fun() -> erlang:insert_element(1, [a], x) end).

funs() ->
    Info = erlang:fun_info(fun lists:reverse/1),
    lists = proplists:get_value(module, Info),
    reverse = proplists:get_value(name, Info),
    1 = proplists:get_value(arity, Info),
    external = proplists:get_value(type, Info),
    local = proplists:get_value(type, erlang:fun_info(fun(X) -> X end)),
    "fun lists:reverse/1" = erlang:fun_to_list(fun lists:reverse/1),
    "#Fun<" ++ _ = erlang:fun_to_list(fun(X) -> X end),
    ok = expect_badarg(fun() -> erlang:fun_to_list(not_a_fun) end).

md5() ->
    <<16#d4, 16#1d, 16#8c, 16#d9, 16#8f, 16#00, 16#b2, 16#04,
      16#e9, 16#80, 16#09, 16#98, 16#ec, 16#f8, 16#42, 16#7e>> = erlang:md5(<<>>),
    <<16#90, 16#01, 16#50, 16#98, 16#3c, 16#d2, 16#4f, 16#b0,
      16#d6, 16#96, 16#3f, 16#7d, 16#28, 16#e1, 16#7f, 16#72>> = erlang:md5("abc"),
    <<16#90, 16#01, 16#50, 16#98, 16#3c, 16#d2, 16#4f, 16#b0,
      16#d6, 16#96, 16#3f, 16#7d, 16#28, 16#e1, 16#7f, 16#72>> = erlang:md5([<<"a">>, "bc"]).

binary_slices() ->
    "bcd" = erlang:binary_to_list(<<"abcde">>, 2, 4),
    "a" = erlang:binary_to_list(<<"abcde">>, 1, 1),
    "abcde" = erlang:binary_to_list(<<"abcde">>, 1, 5),
    ok = expect_badarg(fun() -> erlang:binary_to_list(<<"abcde">>, 3, 2) end),
    ok = expect_badarg(fun() -> erlang:binary_to_list(<<"abcde">>, 0, 2) end),
    ok = expect_badarg(fun() -> erlang:binary_to_list(<<"abcde">>, 2, 6) end).

timers() ->
    Ref = erlang:send_after(60000, self(), never, []),
    Left = erlang:read_timer(Ref),
    true = is_integer(Left) andalso Left > 50000 andalso Left =< 60000,
    Left2 = erlang:cancel_timer(Ref),
    true = is_integer(Left2),
    false = erlang:read_timer(Ref),
    Ref2 = erlang:send_after(erlang:monotonic_time(millisecond) + 20, self(), abs_fired, [{abs, true}]),
    receive abs_fired -> ok after 2000 -> erlang:error(abs_timer_not_fired) end,
    false = erlang:read_timer(Ref2),
    ok = expect_badarg(fun() -> erlang:read_timer(not_a_ref) end).

misc() ->
    true = erlang:garbage_collect(self()),
    async = erlang:garbage_collect(self(), [{async, req1}]),
    receive {garbage_collect, req1, true} -> ok after 1000 -> erlang:error(no_gc_reply) end,
    false = erlang:garbage_collect(spawn_dead()),
    true = erlang:yield(),
    ok = expect_badarg(fun() -> erlang:halt(0, [bogus]) end),
    ok.

spawn_dead() ->
    {Pid, Ref} = spawn_monitor(fun() -> ok end),
    receive {'DOWN', Ref, process, Pid, _} -> Pid end.

expect_badarg(F) ->
    try F() of
        Result -> erlang:error({expected_badarg, Result})
    catch error:badarg -> ok
    end.
